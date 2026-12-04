"""Compare stock 9.20 identify() with native results, replacing retailer I/O only."""

import io
import json
import os
import shlex
import subprocess
import sys
import tempfile
from pathlib import Path

ISBN = "9780743273565"
SECOND = "9780062315007"


def book(title, authors="Ada Reader", isbn=None, **values):
    identifiers = values.pop("identifiers", {})
    if isbn:
        identifiers = {**identifiers, "isbn": isbn}
    return dict(
        values={"title": title, "authors": authors, **values}, identifiers=identifiers
    )


def scenario(google=(), amazon=(), global_prefs=None, source_prefs=None, **query):
    return dict(
        sources={"Google": google, "Amazon.com": amazon},
        global_prefs=global_prefs or {},
        source_prefs=source_prefs or {},
        query=query,
    )


def cases():
    first = book(
        "Atlas of Ports",
        isbn=ISBN,
        identifiers={"google": "g1"},
        publisher="Bound Press",
        comments="Short",
        tags="Travel, Ships, Maps",
        languages="eng",
        series="Voyages",
        series_index="1",
        pubdate="2020-01-01",
        rating="4",
    )
    second = book(
        "Atlas",
        "Ada Reader & Jo Porter",
        ISBN,
        identifiers={"amazon": "A000000001"},
        publisher="G",
        comments="An illustrated guide to trade routes",
        tags="Travel",
        languages="fra",
        series="Voyages Overseas",
        series_index="3",
        pubdate="2010-04-02",
        rating="5",
    )
    a = book("Harbour", identifiers={"google": "g2"})
    b = book("Isles", identifiers={"amazon": "A000000002"})
    c = book("Harbour", "Jo Porter", SECOND, identifiers={"amazon": "A000000003"})
    noisbn = book("Other edition", identifiers={"google": "alternative"})
    same = book(
        "ATLAS OF PORTS", "ADA READER", SECOND, identifiers={"amazon": "A000000003"}
    )
    return {
        "isbn-field-policies": scenario([first], [second]),
        "isbn-prefer-more-tags": scenario([first], [second], {"fewer_tags": False}),
        "unrelated-isbn-editions": scenario([first], [c]),
        "isbnless-unrelated": scenario([a], [b]),
        "isbn-different-title-author-key-identical": scenario([first], [same]),
        "same-title-different-authors": scenario([a], [c]),
        "same-authors-different-order": scenario(
            [book("Atlas", "A & B")], [book("Atlas", "B & A")]
        ),
        "same-provider-isbn-pool-first": scenario([first, book("Other", isbn=ISBN)]),
        "isbnless-google-suppressed": scenario([noisbn, first]),
        "isbnless-amazon-retained": scenario([], [second, b]),
        "isbnless-one-per-source": scenario([a, noisbn], [b]),
        "isbnless-keep-duplicates": scenario([a, noisbn], [b], {"keep_dups": True}),
        "same-source-duplicate-title": scenario(
            [a, book("Harbour", comments="Additional data")], [], {"keep_dups": True}
        ),
        "identifier-relevance": scenario(
            [a, noisbn], [], {"keep_dups": True}, identifiers={"google": "alternative"}
        ),
        "exact-title-before-source-order": scenario(
            [a, noisbn], [], {"keep_dups": True}, title="The Other edition (2024)"
        ),
        "isbn-pool-average-relevance": scenario([first, c], [b, second]),
        "source-field-ignores": scenario(
            [first],
            [second],
            source_prefs={
                "Amazon.com": {
                    "ignore_fields": ["comments", "series", "identifier:amazon"]
                }
            },
        ),
        "global-tag-limit-and-author-swap": scenario(
            [first], [second], {"max_tags": 1, "swap_author_names": True}
        ),
        "optional-first-date-service-retired": scenario(
            [first], [second], {"find_first_edition_date": True}
        ),
        "mapped-results": scenario(
            [first],
            [],
            {
                "tag_map_rules": [
                    {
                        "action": "replace",
                        "match_type": "has",
                        "query": "ships",
                        "replace": "Boats",
                    }
                ],
                "publisher_map_rules": [
                    {"action": "upper", "match_type": "one_of", "query": "Bound Press"}
                ],
                "series_map_rules": [
                    {
                        "action": "replace",
                        "match_type": "one_of",
                        "query": "Voyages",
                        "replace": "Seas",
                    }
                ],
                "author_map_rules": [
                    {
                        "action": "replace",
                        "match_type": "one_of",
                        "query": "Ada Reader",
                        "replace": "A. Reader",
                    }
                ],
            },
        ),
        "balanced-isbnless-metadata": scenario(
            [book("Night", comments="One")], [book("night", comments="Two chapters")]
        ),
        "distinct-isbn10-and-13": scenario(
            [book("Paperback", isbn="0743273567")], [book("Hardback", isbn=ISBN)]
        ),
        "empty-global-tags": scenario([first], [second], {"max_tags": 0}),
        "source-ignored-all-tags": scenario(
            [first],
            [second],
            source_prefs={
                "Google": {"ignore_fields": ["tags"]},
                "Amazon.com": {"ignore_fields": ["tags"]},
            },
        ),
        "lookalike-duplicate-titlecase": scenario(
            [book("PORTS"), book("Ports", comments="Other entry")],
            [],
            {"keep_dups": True},
        ),
        "source-language-rank": scenario(
            [book("Foreign", languages="fra"), book("Domestic", languages="eng")],
            [],
            {"keep_dups": True},
        ),
        "comments-rank-tolerance": scenario(
            [
                book("First", comments="abcdefghij"),
                book("Second", comments="abcdefghijk"),
                book("Third", comments="abcdefghijklmno"),
            ],
            [],
            {"keep_dups": True},
        ),
        "plain-comments-markup": scenario(
            [],
            [
                book(
                    "Book",
                    comments="<p>A <i>plain</i> <b>description</b>.</p><p>Read <a href='https://example.org'>here</a>.</p>",
                )
            ],
            {"txt_comments": True},
        ),
        "ignored-global-apply-fields-are-preserved-by-identify": scenario(
            [first],
            [second],
            {
                "ignore_fields": ["title", "identifiers", "comments"],
                "append_comments": True,
            },
        ),
        "configured-chained-tag-mapping": scenario(
            [book("Atlas", tags="History|Ships, RECORD 7, unused")],
            [],
            {
                "tag_map_rules": [
                    {
                        "action": "split",
                        "match_type": "has",
                        "query": "|",
                        "replace": "|",
                    },
                    {
                        "action": "replace",
                        "match_type": "matches",
                        "query": "^record ([0-9]+)$",
                        "replace": r"Shelf \1",
                    },
                    {"action": "upper", "match_type": "one_of", "query": "Ships"},
                    {"action": "remove", "match_type": "one_of", "query": "unused"},
                ]
            },
        ),
        "unicode-field-length": scenario(
            [book("AB", isbn=ISBN)], [book("航", isbn=ISBN)]
        ),
        "no-results": scenario(),
    }


def stock(case):
    from threading import Event
    from calibre.customize.ui import all_metadata_plugins
    from calibre.ebooks.metadata.book.base import Metadata
    from calibre.ebooks.metadata.sources import identify
    from calibre.ebooks.metadata.sources.base import create_log
    from calibre.ebooks.metadata.sources.prefs import msprefs
    from datetime import datetime
    from types import MethodType

    providers = []
    for p in all_metadata_plugins():
        if p.name not in case["sources"]:
            continue

        def worker(self, log, result_queue, abort, **query):
            for index, data in enumerate(case["sources"][self.name]):
                m = Metadata(
                    data["values"]["title"], data["values"]["authors"].split(" & ")
                )
                m.set_identifiers(data["identifiers"])
                for k, v in data["values"].items():
                    if k in ("title", "authors"):
                        continue
                    if k in ("tags", "languages"):
                        v = v.split(", ")
                    elif k in ("rating", "series_index"):
                        v = float(v)
                    elif k == "pubdate":
                        v = datetime.fromisoformat(v + "T00:00:00Z")
                    setattr(m, k, v)
                m.source_relevance = index
                result_queue.put(m)

        p.identify = MethodType(worker, p)
        p.prefs.update(case["source_prefs"].get(p.name, {}))
        providers.append(p)
    identify.metadata_plugins = lambda ignored: providers
    msprefs.update(case["global_prefs"])
    res = identify.identify(create_log(io.StringIO()), Event(), **case["query"])
    answer = []
    for m in res:
        values = {}
        for k in (
            "title",
            "authors",
            "tags",
            "publisher",
            "comments",
            "series",
            "series_index",
            "pubdate",
            "rating",
            "languages",
        ):
            if m.is_null(k) or (k == "series_index" and not m.series):
                continue
            v = getattr(m, k)
            if k == "pubdate":
                v = v.date().isoformat()
            if k in ("series_index", "rating"):
                v = format(v, "g")
            if isinstance(v, list):
                v = (" & " if k == "authors" else ", ").join(v)
            values[k] = v
        answer.append(dict(values=values, identifiers=m.get_identifiers()))
    return answer


def main():
    mode, *args = sys.argv[1:]
    if mode == "original":
        print(json.dumps(stock(cases()[args[0]]), sort_keys=True, ensure_ascii=False))
    elif mode == "invoke":
        backend, label = args
        case = cases()[label]
        with tempfile.TemporaryDirectory() as config:
            env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=config)
            cli = (
                [
                    str(Path(os.environ["CALIBRE_BIN_DIR"]) / "calibre-debug"),
                    "-e",
                    __file__,
                    "--",
                    "original",
                    label,
                ]
                if backend == "stock"
                else [os.environ["CALIBRE_IDENTIFY_FIXTURE"]]
            )
            p = subprocess.run(
                cli,
                env=env,
                input=json.dumps(case),
                text=True,
                stdout=subprocess.PIPE,
                check=True,
            )
            print(json.dumps(json.loads(p.stdout), sort_keys=True, ensure_ascii=False))
    else:
        root = Path(args[0])
        root.mkdir(exist_ok=True)
        inputs = root / "inputs.jsonl"
        inputs.write_text(
            "".join(json.dumps({"name": s, "args": [s]}) + "\n" for s in cases())
        )
        run = os.environ.get("RUST_ANYTHING", "rust-anything")
        prefix = [sys.executable, str(Path(__file__).resolve()), "invoke"]
        if mode == "record":
            cmd = [
                run,
                "app",
                "record",
                root,
                "--name",
                "identify-editions",
                "--inputs",
                inputs,
                "--no-traps",
                "--",
                *prefix,
                "stock",
            ]
        else:
            cmd = [
                run,
                "app",
                "replay",
                root,
                "--build",
                shlex.join([*prefix, "native"]),
            ]
        subprocess.run(cmd, check=True)
        if mode == "record":
            recorded = root / "rust" / "app-cases"
            actual = {}
            for label in cases():
                error = (recorded / (label + ".stderr")).read_text()
                if error:
                    raise RuntimeError(f"{label}: {error}")
                actual[label] = json.loads((recorded / (label + ".stdout")).read_text())
            expected = json.loads(
                (
                    Path(__file__).resolve().parents[1]
                    / "recordings"
                    / "identify-editions.json"
                ).read_text()
            )
            if actual != expected:
                raise RuntimeError(
                    "Reference source differs from the saved calibre 9.20 recordings"
                )


if __name__ in ("__main__", "site"):
    main()
