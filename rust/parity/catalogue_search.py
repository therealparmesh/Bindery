"""Record and replay calibre 9.20 library search with a disposable four-book library.

Set CALIBRE_DEBUG, NATIVE_CALIBRE_CLI, and RUST_ANYTHING to the original, native
dispatcher, and comparison tool. Run "record EMPTY_DIR", then "replay DIR".
"routes DIR" exercises the native Content server and remote client. Setting
NATIVE_DESKTOP also drives the Rune window's normal search box.
"""

import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tempfile

QUERIES = {
    "dates": [
        "date:2020",
        "date:2020-02",
        "date:>=2020-02",
        "date:<2020-02",
        "date:!=2020",
        "timestamp:2021-01-02",
        "pubdate:false",
        "pubdate:true",
        "pubdate:<1999",
        "pubdate:!=1995",
        "pubdate:1995-04-18",
        "pubdate:4.1995",
        'pubdate:"April 1995"',
        "last_modified:true",
        "date:>lastyear",
        "date:<thisyear",
        "date:<2monthsago",
        "date:>yesterday",
        "date:>2daysago",
        "date:thismonth",
        "date:>_lastmonth",
    ],
    "numeric": [
        "id:>2",
        "id:!=3",
        "id:<=2",
        "id:false",
        "rating:true",
        "rating:false",
        "rating:0",
        "rating:4",
        "rating:>=3",
        "rating:!=4",
        "rating:4.5",
        "size:>1k",
        "size:<=1024",
        "size:false",
        "size:true",
        "series_index:>=2.5",
        "series_index:true",
        "cover:0",
        "cover:true",
        "cover:false",
        "pages:false",
    ],
    "text": [
        "title:true",
        "title:false",
        'title:"=Blue Boats"',
        "title:~^Blue",
        'title:"~^.{4}\\sB"',
        "tags:=.Ships",
        "tags:=..Harbour",
        "tags:=..Har",
        "tags:=.ship",
        "tags:=false",
        "tags:false",
        "tags:true",
        "title:^cafe",
        "title:cafe",
        "~^Blue",
        'all:"=Blue Boats"',
        "language:English",
        "language:fr",
        "languages:=eng",
        "title_sort:boats",
        "series_sort:archive",
        'authors:"=Ada Reader"',
    ],
    "ids": [
        "identifiers:true",
        "identifiers:false",
        "isbn:true",
        "isbn:false",
        "isbn:=9780743273565",
        "identifiers:amazon:true",
        "identifier:amazon:false",
        "identifiers:=amazon:=B1",
        "identifiers:amazon:B",
        "identifiers::B1",
        "identifiers:978",
        "identifiers:=B2",
        "identifiers:amazon:",
        "identifiers:#=2",
    ],
    "counts": [
        "tags:#=0",
        "tags:#=1",
        "tags:#>1",
        "authors:#>=2",
        "formats:#!=1",
        "languages:#>1",
        "identifiers:#>=1",
        "#topics:#=2",
        "#topics:#=0",
    ],
    "custom-numbers": [
        "#copies:0",
        "#copies:!=0",
        "#copies:false",
        "#copies:true",
        "#copies:>2",
        "#cost:<2.5",
        "#cost:2.5",
        "#stars:4",
        "#stars:>=3",
        "#half:3.5",
        "#half:>3.25",
        "#cycle_index:>=2.5",
        "#cycle:true",
        "#cycle:false",
    ],
    "custom-dates": [
        "#finished:2022",
        "#finished:2022-07",
        "#finished:!=2022-07",
        "#finished:false",
        "#finished:true",
        "#finished:<=2022",
    ],
    "bool": [
        "#read:true",
        "#read:false",
        "#read:yes",
        "#read:no",
        "#read:blank",
        "#read:empty",
        "#read:checked",
        "#read:unchecked",
        "#read:_yes",
    ],
    "logic": [
        "not (#copies:>0 or pubdate:1995)",
        "id:>1 (tags:#>0 or #read:no)",
        'search:"Read or untagged"',
        "not search:unknown",
        "id:>1 and #cost:<=2.5",
        "formats:txt or #read:yes",
        'authors:"Ada Reader" NOT title:~^Caf',
        'title:"And"',
        "not (rating:>nope)",
    ],
    "named": [
        'vl:"Travel shelf"',
        "vl:Nested",
        'vl:"travel shelf"',
        "vl:Missing",
        'people:"Ada Reader"',
        '@people:"Ada Reader"',
        "shelfwords:=Ships",
        "shelfwords:false",
        "shelfwords:true",
        "not shelfwords:=Harbour",
        "@coasts:true",
        "@coasts:.true",
        "@coasts:.false",
        "@coasts:false",
        "@coasts.readers:true",
    ],
    "limited": [
        "Blue",
        "Harbour",
        "Ships",
        "Ports",
        "all:=Travel",
        'authors:"Ada Reader"',
        "all:>1",
        "all:true",
        "all:false",
        "all:~^Blue",
    ],
    "two-state": [
        "#read:true",
        "#read:false",
        "#read:yes",
        "#read:no",
        "#read:blank",
        "#read:empty",
        "#read:checked",
        "#read:unchecked",
    ],
    "case-sensitive": [
        "title:blue",
        "title:Blue",
        "title:cafe",
        "title:Café",
        "title:~^blue",
        "title:~^Blue",
        "title:^cafe",
        "title:^Café",
    ],
    "any": [
        "amazon",
        "B1",
        "9780743273565",
        "isbn",
        "fra",
        "English",
        "=French",
        "0",
        "2.5",
        "3.5",
        "2.0",
        "1e2",
        "all:false",
        "all:true",
    ],
    "edge-text": [
        "title:!",
        "title:++",
        "title:$",
        "title:—",
        "title:|",
        "title:BLUEBOATS",
        "title:blue-boats",
        "title:~^Blue",
        "title:^cafe",
    ],
}


def setup(path):
    from calibre.db.legacy import LibraryDatabase
    from calibre.ebooks.metadata.book.base import Metadata
    from calibre.utils.date import parse_date
    from io import BytesIO
    from datetime import datetime, timezone

    old = LibraryDatabase(str(path))
    a = old.new_api
    for key, kind, multiple, display in [
        ("copies", "int", False, {}),
        ("cost", "float", False, {}),
        ("stars", "rating", False, {}),
        ("half", "rating", False, {"allow_half_stars": True}),
        ("finished", "datetime", False, {}),
        ("read", "bool", False, {}),
        ("topics", "text", True, {}),
        ("cycle", "series", False, {}),
    ]:
        a.create_custom_column(key, key, kind, multiple, display=display)
    old.close()
    old = LibraryDatabase(str(path))
    a = old.new_api
    for title, authors in [
        ("Blue Boats", ["Ada Reader"]),
        ("Café Atlas", ["Zoe", "Ada Reader"]),
        ("Empty Harbour", ["Other"]),
        ("And", ["Other"]),
    ]:
        a.create_book_entry(Metadata(title, authors))
    values = {
        "tags": {1: ["Ships.Harbour", "Sea"], 2: ["Ships"], 4: ["false"]},
        "languages": {1: ["eng", "fra"], 2: ["fra"]},
        "series": {1: "The Archives", 2: "The Archives"},
        "series_index": {1: 1.0, 2: 2.5},
        "rating": {1: 8, 2: 7},
        "identifiers": {
            1: {"isbn": "9780743273565", "amazon": "B1"},
            2: {"amazon": "B2"},
        },
        "timestamp": {
            1: parse_date("2020-01-31T12:00:00Z"),
            2: parse_date("2020-02-01T12:00:00Z"),
            3: parse_date("2021-01-02T12:00:00Z"),
            4: datetime.now(timezone.utc),
        },
        "pubdate": {
            1: parse_date("1995-04-18T12:00:00Z"),
            2: parse_date("2006-05-15T12:00:00Z"),
        },
        "#copies": {1: 0, 2: 4},
        "#cost": {1: 2.5, 2: 1.25, 4: 0.0},
        "#stars": {1: 8, 2: 6},
        "#half": {1: 7, 2: 8},
        "#read": {1: True, 2: False},
        "#topics": {1: ["Travel", "Ports"], 2: ["Harbour"]},
        "#finished": {
            1: parse_date("2022-07-19T12:00:00Z"),
            2: parse_date("2023-01-01T12:00:00Z"),
        },
        "#cycle": {1: "West", 2: "West"},
        "#cycle_index": {1: 1.0, 2: 2.5},
    }
    for key, rows in values.items():
        a.set_field(key, rows)
    a.add_format(1, "TXT", BytesIO(b"a" * 100), run_hooks=False)
    a.add_format(1, "HTML", BytesIO(b"b" * 2048), run_hooks=False)
    a.add_format(2, "TXT", BytesIO(b"x" * 1024), run_hooks=False)
    a.saved_search_add("Read or untagged", "#read:yes or tags:#=0")
    a.set_pref(
        "virtual_libraries",
        {"Travel shelf": "tags:=.Ships", "Nested": 'vl:"Travel shelf" and id:>1'},
    )
    a.set_pref(
        "grouped_search_terms",
        {"people": ["authors", "publisher"], "shelfwords": ["tags", "#topics"]},
    )
    a.set_pref(
        "user_categories",
        {
            "Coasts": [["Ships", "tags", 0]],
            "Coasts.Readers": [["Ada Reader", "authors", 0]],
        },
    )
    old.close()


def routes(p):
    import re
    import urllib.parse
    import urllib.request
    from standalone import sharing

    cli = os.environ["NATIVE_CALIBRE_CLI"]
    original = p / "rust" / "app-cases"
    queries = {
        "dates": "date:2020",
        "text": "tags:=.Ships",
        "ids": "identifiers:=amazon:=B1",
        "custom-numbers": "#cycle_index:>=2.5",
        "counts": "tags:#=0",
        "bool": "#read:no",
        "named": "vl:Nested",
        "logic": 'search:"Read or untagged"',
    }
    expected = {
        q: json.loads((original / (group + ".stdout")).read_text())[q]
        for group, q in queries.items()
    }
    with tempfile.TemporaryDirectory() as t:
        temp = Path(t)
        lib = temp / "Library"
        shutil.copytree(p / "Library", lib)
        env = dict(
            os.environ,
            CALIBRE_CONFIG_DIRECTORY=str(temp / "config"),
            CALIBRE_CACHE_DIRECTORY=str(temp / "cache"),
            TZ="UTC",
        )
        with sharing(cli, lib, env) as loc:
            for query, want in expected.items():
                params = urllib.parse.urlencode({"query": query, "sort": "id"})
                with urllib.request.urlopen(
                    loc + "/ajax/search/Library?" + params, timeout=10
                ) as response:
                    assert json.load(response)["book_ids"] == want, (query, want)
                result = subprocess.check_output(
                    [
                        cli,
                        "calibredb",
                        "search",
                        "--with-library",
                        loc + "#Library",
                        query,
                    ],
                    env=env,
                    text=True,
                )
                assert sorted(int(i) for i in result.strip().split(",") if i) == want, (
                    query,
                    result,
                    want,
                )
                rows = json.loads(
                    subprocess.check_output(
                        [
                            cli,
                            "calibredb",
                            "list",
                            "--fields",
                            "id",
                            "--for-machine",
                            "--with-library",
                            loc + "#Library",
                            "--search",
                            query,
                        ],
                        env=env,
                    )
                )
                assert sorted(r["id"] for r in rows) == want, (query, rows, want)
            if debug := os.environ.get("CALIBRE_DEBUG"):
                from kepub_library import stock_cli

                stock = Path(debug).with_name("calibredb")
                for query, want in expected.items():
                    out = subprocess.check_output(
                        [stock, "search", "--with-library", loc + "#Library", query],
                        env=env,
                    )
                    assert out == ",".join(map(str, want)).encode(), (query, out, want)
                for args in (
                    ["id:>0"],
                    ["--limit", "2", "id:>0"],
                    ["-l", "0", "id:>0"],
                    ["title:=Absent"],
                    [],
                ):
                    for target in (str(lib), loc + "#Library"):
                        cli_args = ["search", "--with-library", target, *args]
                        original = (
                            stock_cli(stock.parent) if target == str(lib) else [stock]
                        )
                        stock_result = subprocess.run(
                            [*original, *cli_args], env=env, capture_output=True
                        )
                        native_result = subprocess.run(
                            [cli, "calibredb", *cli_args], env=env, capture_output=True
                        )
                        assert (
                            stock_result.returncode,
                            stock_result.stdout,
                            stock_result.stderr,
                        ) == (
                            native_result.returncode,
                            native_result.stdout,
                            native_result.stderr,
                        ), (args, target, stock_result, native_result)
                print(
                    "Passed 8 original remote-client searches and 10 exact CLI output/exit comparisons"
                )
            params = urllib.parse.urlencode(
                {"query": "id:>1", "sort": "id", "vl": "Travel shelf"}
            )
            with urllib.request.urlopen(
                loc + "/ajax/search/Library?" + params, timeout=10
            ) as response:
                body = json.load(response)
                assert (
                    body["book_ids"] == [2] and body["num_books_without_search"] == 2
                ), body
        print(
            f"Passed {len(expected) * 3 + 1} Content server JSON and remote CLI searches"
        )
        # Account limits are evaluated against the same catalogue, including nested queries.
        import base64
        import urllib.error

        users = temp / "users.sqlite"
        for name, restriction in [
            ("allowed", 'vl:"Travel shelf" and #cost:<2.5'),
            ("invalid", "not (date:nonsense)"),
            ("unregistered", "not madeup:open"),
        ]:
            manage = [cli, "calibre-server", "--userdb", users, "--manage-users", "--"]
            subprocess.run(
                [*manage, "add", name, "fixture"],
                env=env,
                check=True,
                capture_output=True,
            )
            subprocess.run(
                [
                    *manage,
                    "libraries",
                    "--action",
                    "per-library",
                    name,
                    "Library",
                    restriction,
                ],
                env=env,
                check=True,
                capture_output=True,
            )
        proc = subprocess.Popen(
            [
                cli,
                "calibre-server",
                "--listen-on",
                "127.0.0.1",
                "--port",
                "0",
                "--enable-auth",
                "--auth-mode",
                "basic",
                "--userdb",
                users,
                lib,
            ],
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        try:
            loc = proc.stdout.readline().split()[-1].removesuffix("/opds")
            for user in ("allowed", "invalid", "unregistered"):
                hdr = {
                    "Authorization": "Basic "
                    + base64.b64encode(f"{user}:fixture".encode()).decode()
                }
                req = urllib.request.Request(
                    loc + "/ajax/search/Library?sort=id", headers=hdr
                )
                try:
                    with urllib.request.urlopen(req, timeout=5) as resp:
                        ids = json.load(resp)["book_ids"]
                except urllib.error.HTTPError as ex:
                    assert user != "allowed" and ex.code == 403, (user, ex.code)
                else:
                    assert user == "allowed" and ids == [2], (user, ids)
        finally:
            proc.terminate()
            proc.wait(timeout=10)
        print("Passed 3 authenticated account restrictions")
        if gui := os.environ.get("NATIVE_DESKTOP"):
            for query in ("#cycle_index:>=2.5", "tags:=.Ships", "vl:Nested"):
                events = temp / "events.json"
                tree = temp / "tree.json"
                events.write_text(
                    json.dumps(
                        [
                            dict(t=0.3, type="click", key="search"),
                            dict(t=0.6, type="type", text=query, every=0.015),
                        ]
                    )
                )
                subprocess.run(
                    [
                        gui,
                        "--library",
                        lib,
                        "--script",
                        events,
                        "--tree",
                        tree,
                        "--at",
                        "2",
                        "--realtime",
                        "--fps",
                        "10",
                    ],
                    env=env,
                    check=True,
                    capture_output=True,
                    timeout=30,
                )
                ids = sorted(
                    {
                        int(i)
                        for i in re.findall(
                            r'"key"\s*:\s*"book-(\d+)"', tree.read_text()
                        )
                    }
                )
                assert ids == expected[query], (
                    query,
                    ids,
                    expected[query],
                    tree.read_text()[:600],
                )
            print("Passed 3 visible Rune search-input selections")


def dispatch():
    mode, *args = sys.argv[1:]
    p = Path(args[0]).resolve()
    if mode == "routes":
        routes(p)
    elif mode == "setup":
        setup(p)
    elif mode == "query":
        from calibre.db.legacy import LibraryDatabase

        lib = LibraryDatabase(str(p))
        ans = {}
        for q in QUERIES[args[1]]:
            try:
                ans[q] = sorted(lib.new_api.search(q))
            except Exception:
                ans[q] = "invalid"
        print(json.dumps(ans, sort_keys=True))
    elif mode == "invoke":
        backend, group = args[1:]
        env = dict(
            os.environ,
            CALIBRE_CONFIG_DIRECTORY=str(p / "config"),
            TZ="UTC",
            CALIBRE_OVERRIDE_LANG="en",
        )
        with tempfile.TemporaryDirectory() as copy:
            lib = Path(copy) / "Library"
            shutil.copytree(p / "Library", lib)
            config = Path(copy) / "config"
            config.mkdir()
            env["CALIBRE_CONFIG_DIRECTORY"] = str(config)
            prefs = {
                "case_sensitive": group == "case-sensitive",
                "use_primary_find_in_search": True,
            }
            if group == "limited":
                prefs.update(
                    limit_search_columns=True,
                    limit_search_columns_to=["title", "#topics"],
                )
            (config / "global.py.json").write_text(json.dumps(prefs))
            if group == "two-state":
                import sqlite3

                with sqlite3.connect(lib / "metadata.db") as db:
                    db.execute(
                        "INSERT OR REPLACE INTO preferences(key,val) VALUES ('bools_are_tristate','false')"
                    )
            if backend == "stock":
                r = subprocess.run(
                    [
                        os.environ["CALIBRE_DEBUG"],
                        "-e",
                        __file__,
                        "--",
                        "query",
                        lib,
                        group,
                    ],
                    env=env,
                    stdout=subprocess.PIPE,
                    text=True,
                    check=True,
                )
                print(r.stdout.strip())
                return
            ans = {}
            for q in QUERIES[group]:
                cp = subprocess.run(
                    [
                        os.environ["NATIVE_CALIBRE_CLI"],
                        "calibredb",
                        "search",
                        "--with-library",
                        lib,
                        q,
                    ],
                    env=env,
                    capture_output=True,
                    text=True,
                )
                ans[q] = (
                    sorted(int(i) for i in cp.stdout.strip().split(",") if i)
                    if cp.returncode == 0
                    else []
                    if cp.stderr.strip()
                    == f"No books matching the search expression: {q}"
                    else "invalid"
                )
            print(json.dumps(ans, sort_keys=True))
    elif mode in ("record", "replay"):
        p.mkdir(exist_ok=True)
        env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(p / "config"), TZ="UTC")
        prefix = [sys.executable, str(Path(__file__).resolve()), "invoke", str(p)]
        tool = os.environ.get("RUST_ANYTHING", "rust-anything")
        if mode == "record":
            subprocess.run(
                [
                    os.environ["CALIBRE_DEBUG"],
                    "-e",
                    __file__,
                    "--",
                    "setup",
                    p / "Library",
                ],
                env=env,
                check=True,
            )
            inputs = p / "inputs.jsonl"
            inputs.write_text(
                "".join(
                    json.dumps({"name": grp, "args": [grp]}) + "\n" for grp in QUERIES
                )
            )
            subprocess.run(
                [
                    tool,
                    "app",
                    "record",
                    p,
                    "--name",
                    "library-search",
                    "--inputs",
                    inputs,
                    "--no-traps",
                    "--",
                    *prefix,
                    "stock",
                ],
                env=env,
                check=True,
            )
            reference = json.loads(
                (Path(__file__).parent / "fixtures/catalogue-search.json").read_text()
            )
            for grp in QUERIES:
                recorded = json.loads(
                    (p / "rust" / "app-cases" / f"{grp}.stdout").read_text()
                )
                assert (
                    recorded.keys() == set(QUERIES[grp]) and recorded == reference[grp]
                ), grp
        else:
            subprocess.run(
                [tool, "app", "replay", p, "--build", shlex.join(prefix + ["native"])],
                env=env,
                check=True,
            )


if __name__ in ("__main__", "site"):
    dispatch()
