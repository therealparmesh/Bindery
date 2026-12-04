"""Run unmodified calibre clients against the Rust server and vice versa using local accounts."""

from contextlib import contextmanager
import argparse, base64, json, os, socket, sqlite3, subprocess, ssl, tempfile, time, urllib.error, urllib.request
from pathlib import Path


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--cli", type=Path, required=True)
    ap.add_argument("--reference", type=Path, required=True)
    ap.add_argument("--url-prefix", default="", help="Exercise a nested Content server URL")
    args = ap.parse_args()
    rust = str(args.cli.resolve())
    ref = args.reference.resolve()
    with tempfile.TemporaryDirectory() as d:
        tmp = Path(d)
        env = dict(
            os.environ,
            CALIBRE_CONFIG_DIRECTORY=str(tmp / "cfg"),
            CALIBRE_CACHE_DIRECTORY=str(tmp / "cache"),
            CALIBRE_NO_LIVE_MODULES="1",
            CALIBRE_IGNORE_CUSTOM_PLUGINS="1",
        )

        def run(cmd, *argv, ok=True):
            c = subprocess.run(
                [*cmd, *map(str, argv)],
                env=env,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                timeout=30,
            )
            if (c.returncode == 0) != ok:
                raise AssertionError(
                    (argv, c.returncode, c.stdout[:500], c.stderr[-950:])
                )
            return c.stdout.decode("utf-8", "replace")

        ndb = [rust, "calibredb"]
        odb = [str(ref / "calibredb")]
        ns = [rust, "calibre-server"]
        ss = [str(ref / "calibre-server")]
        userdb = tmp / "users.sqlite"
        a = tmp / "Shelf A"
        b = tmp / "Shelf B"
        for lib in (a, b):
            run(ndb, "create", "--with-library", lib)
        for name in ("Native", "Second"):
            f = tmp / (name + ".txt")
            f.write_text(name + " text.")
            run(ndb, "add", f, "--with-library", a)
        f = tmp / "Hidden.txt"
        f.write_text("Other library")
        run(ndb, "add", f, "--with-library", b)
        run(ndb, "set_metadata", "1", "--field", "tags:allowed", "--with-library", a)
        mg = ["--userdb", userdb, "--manage-users", "--"]
        # The original server creates the account DB and reads changes made by Rust.
        run(ss, *mg, "add", "editor", "fixture-pass")
        run(ns, *mg, "add", "--readonly", "reader", "fixture-pass")
        run(ns, *mg, "add", "scoped", "fixture-pass")
        run(ns, *mg, "libraries", "--action", "allow", "scoped", "Shelf A")
        run(
            ss,
            *mg,
            "libraries",
            "--action",
            "per-library",
            "scoped",
            "Shelf A",
            "tags:=allowed",
        )
        assert run(ss, *mg, "readonly", "reader", "show") == "set"
        cred = ["--username", "editor", "--password", "fixture-pass"]

        @contextmanager
        def server(cmd, mode, cert=None, key=None):
            with socket.socket() as s:
                s.bind(("127.0.0.1", 0))
                port = s.getsockname()[1]
            scheme = "https" if cert else "http"
            url = f"{scheme}://127.0.0.1:{port}" + args.url_prefix
            context = ssl.create_default_context(cafile=cert) if cert else None
            ssl_options = (
                ["--ssl-certfile", str(cert), "--ssl-keyfile", str(key)] if cert else []
            )
            with (tmp / "server.log").open("w+b") as log:
                # The stock single-instance lock is per OS account. Both explicit library
                # paths and the account DB here belong exclusively to this temporary directory.
                process_env = (
                    dict(env, CALIBRE_NO_SI_DANGER_DANGER="1") if cmd == ss else env
                )
                proc = subprocess.Popen(
                    [
                        *cmd,
                        *ssl_options,
                        *(["--url-prefix", args.url_prefix] if args.url_prefix else []),
                        "--listen-on",
                        "127.0.0.1",
                        "--port",
                        str(port),
                        "--enable-auth",
                        "--auth-mode",
                        mode,
                        "--disable-use-bonjour",
                        "--userdb",
                        str(userdb),
                        str(a),
                        str(b),
                    ],
                    env=process_env,
                    stdout=log,
                    stderr=log,
                )
                try:
                    for _ in range(200):
                        if proc.poll() is not None:
                            log.seek(0)
                            raise RuntimeError(log.read())
                        try:
                            urllib.request.urlopen(
                                url + "/ajax/library-info", timeout=0.4, context=context
                            )
                        except urllib.error.HTTPError as e:
                            if e.code == 401:
                                break
                        except OSError:
                            pass
                        time.sleep(0.05)
                    else:
                        raise RuntimeError("Server did not start")
                    yield url
                finally:
                    proc.terminate()
                    proc.wait(timeout=10)

        def fetch(url, user=None, body=None, origin=None):
            headers = (
                {}
                if not user
                else {
                    "Authorization": "Basic "
                    + base64.b64encode((user + ":fixture-pass").encode()).decode()
                }
            )
            if body is not None:
                headers["Content-Type"] = "application/json"
            if origin:
                headers["Origin"] = origin
            req = urllib.request.Request(
                url,
                data=None if body is None else json.dumps(body).encode(),
                headers=headers,
            )
            try:
                with urllib.request.urlopen(req, timeout=5) as r:
                    return r.status, r.read()
            except urllib.error.HTTPError as e:
                return e.code, e.read()

        for mode in ("basic", "digest"):
            with server(ns, mode) as url:
                target = url + "#Shelf_A"
                assert set(
                    run(odb, "list", "--with-library", url + "#-", *cred).splitlines()
                ) == {"Shelf_A", "Shelf_B"}
                rows = json.loads(
                    run(
                        odb,
                        "list",
                        "--for-machine",
                        "--fields",
                        "id,title,authors",
                        "--with-library",
                        target,
                        *cred,
                    )
                )
                assert [r["title"] for r in rows] == ["Native", "Second"], rows
                assert (
                    run(odb, "search", "title:Native", "--with-library", target, *cred)
                    == "1"
                )
                assert "Native" in run(
                    odb, "show_metadata", "1", "--with-library", target, *cred
                )
                run(
                    odb,
                    "saved_searches",
                    "add",
                    "Native titles",
                    "title:Native",
                    "--with-library",
                    target,
                    *cred,
                )
                assert (
                    run(
                        odb,
                        "search",
                        'search:"Native titles"',
                        "--with-library",
                        target,
                        *cred,
                    )
                    == "1"
                )
                run(
                    odb,
                    "saved_searches",
                    "remove",
                    "Native titles",
                    "--with-library",
                    target,
                    *cred,
                )
                run(
                    odb,
                    "set_metadata",
                    "1",
                    "--field",
                    "publisher:Local press",
                    "--with-library",
                    target,
                    *cred,
                )
                assert "Local press" in run(
                    odb, "show_metadata", "1", "--with-library", target, *cred
                )
                f = tmp / "Upload.txt"
                f.write_text("Uploaded content for verification")
                run(odb, "add", f, "--with-library", target, *cred)
                n = run(odb, "search", "title:Upload", "--with-library", target, *cred)
                assert n.isdigit()
                with sqlite3.connect(a / "metadata.db") as db:
                    stored = db.execute(
                        "SELECT path FROM books WHERE id=?", (n,)
                    ).fetchone()[0]
                data = a / stored / "data" / "papers"
                data.mkdir(parents=True)
                (data / "attached.txt").write_text("A supplementary file")
                dest = tmp / ("exports-" + mode)
                dest.mkdir()
                run(
                    odb,
                    "export",
                    n,
                    "--dont-update-metadata",
                    "--to-dir",
                    dest,
                    "--with-library",
                    target,
                    *cred,
                )
                assert any(
                    path.read_bytes() == f.read_bytes() for path in dest.rglob("*.txt")
                )
                assert any(
                    path.read_text() == "A supplementary file"
                    for path in dest.rglob("attached.txt")
                )
                run(
                    odb,
                    "add",
                    "--empty",
                    "--title",
                    "Empty title",
                    "--authors",
                    "Empty Writer",
                    "--with-library",
                    target,
                    *cred,
                )
                empty_id = run(
                    odb,
                    "search",
                    'title:"Empty title"',
                    "--with-library",
                    target,
                    *cred,
                )
                assert empty_id.isdigit()
                run(odb, "remove_format", n, "TXT", "--with-library", target, *cred)
                assert (a / ".caltrash" / "f" / n / "txt").read_bytes() == f.read_bytes()
                run(odb, "remove_format", n, "TXT", "--with-library", target, *cred)
                expired = json.loads(run(odb, "trash", "list", "--for-machine", "--with-library", target, *cred))
                assert any(e["id"] == int(n) and e["formats"] == ["TXT"] for e in expired["formats"])
                run(odb, "trash", "restore", n, "--formats", "--with-library", target, *cred)
                assert any(p.read_bytes() == f.read_bytes() for p in (a/stored).glob("*.txt"))
                run(odb, "remove", empty_id, "--with-library", target, *cred)
                run(odb, "remove", n, "--with-library", target, *cred)
                run(
                    odb,
                    "remove",
                    "1",
                    "--with-library",
                    target,
                    "--username",
                    "reader",
                    "--password",
                    "fixture-pass",
                    ok=False,
                )
                assert "Native" in run(ndb, "list", "--with-library", target, *cred)
                if mode == "basic":
                    assert fetch(url + "/get/txt/1/Shelf_B")[0] == 401
                    assert fetch(url + "/get/txt/1/Shelf_B", "scoped")[0] == 404
                    assert fetch(url + "/get/txt/2/Shelf_A", "scoped")[0] == 404
                    assert fetch(url + "/get/txt/1/Shelf_A", "scoped")[0] == 200
                    assert set(
                        json.loads(fetch(url + "/ajax/library-info", "scoped")[1])[
                            "library_map"
                        ]
                    ) == {"Shelf_A"}
                    assert (
                        fetch(
                            url + "/cdb/set-fields/1/Shelf_A",
                            "reader",
                            {"changes": {"title": "No"}},
                        )[0]
                        == 403
                    )
                    assert (
                        fetch(
                            url + "/cdb/set-fields/1/Shelf_A",
                            "editor",
                            {"changes": {"publisher": "Untrusted"}},
                            "https://other.invalid",
                        )[0]
                        == 403
                    )
                    assert (
                        fetch(
                            url + "/cdb/set-fields/1/Shelf_A",
                            "editor",
                            {"changes": {"publisher": "Same origin"}},
                            url.removesuffix(args.url_prefix),
                        )[0]
                        == 200
                    )
                    assert (
                        fetch(
                            url + "/users/change-pw",
                            "reader",
                            {"oldpw": "incorrect", "newpw": "changed"},
                        )[0]
                        == 400
                    )
                    run(ns, *mg, "change_set_password", "reader", "reset")
                    assert (
                        run(ss, *mg, "change_set_password", "reader", "show") == "reset"
                    )
                    assert (
                        fetch(
                            url + "/users/change-pw",
                            "reader",
                            {"oldpw": "fixture-pass", "newpw": "changed"},
                        )[0]
                        == 403
                    )
                    run(ss, *mg, "change_set_password", "reader", "set")
                    assert (
                        fetch(
                            url + "/users/change-pw",
                            "reader",
                            {"oldpw": "fixture-pass", "newpw": "changed"},
                            url.removesuffix(args.url_prefix),
                        )[0]
                        == 200
                    )
                    assert fetch(url + "/ajax/library-info", "reader")[0] == 401
                    run(ns, *mg, "chpass", "reader", "fixture-pass")
                print(
                    f"Stock client → Rust ({mode}): discovery, list, search, metadata, add, edit, remove, write guard",
                    flush=True,
                )
        cert = tmp / "cert.pem"
        key = tmp / "key.pem"
        config = tmp / "certificate.cnf"
        config.write_text(
            "[req]\nprompt=no\ndistinguished_name=dn\nx509_extensions=extensions\n[dn]\nCN=127.0.0.1\n[extensions]\nsubjectAltName=IP:127.0.0.1\n"
        )
        run(
            ["openssl"],
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "1",
            "-config",
            config,
            "-keyout",
            key,
            "-out",
            cert,
        )
        with server(ns, "auto", cert, key) as url:
            run(
                ["curl"],
                "--silent",
                "--show-error",
                "--max-time",
                "4",
                url + "/ajax/library-info",
                ok=False,
            )
            result = run(
                ["curl"],
                "--silent",
                "--show-error",
                "--fail",
                "--max-time",
                "4",
                "--cacert",
                cert,
                "--user",
                "reader:fixture-pass",
                url + "/ajax/library-info",
            )
            assert set(json.loads(result)["library_map"]) == {"Shelf_A", "Shelf_B"}
            print(
                "Independent HTTPS client: verified private CA trust, certificate hostname and authenticated library access"
            )
        with server(ss, "digest") as url:
            assert "Native" in run(
                ndb, "list", "--with-library", url + "#Shelf_A", *cred
            )
            run(
                ndb,
                "set_metadata",
                "1",
                "-f",
                "publisher:Reverse client",
                "--with-library",
                url + "#Shelf_A",
                *cred,
            )
            assert "Reverse client" in run(
                odb, "show_metadata", "1", "--with-library", url + "#Shelf_A", *cred
            )
            run(
                ndb,
                "saved_searches",
                "add",
                "Remote native",
                "title:Native",
                "--with-library",
                url + "#Shelf_A",
                *cred,
            )
            assert "Remote native" in run(
                odb, "saved_searches", "list", "--with-library", url + "#Shelf_A", *cred
            )
            run(
                ndb,
                "saved_searches",
                "remove",
                "Remote native",
                "--with-library",
                url + "#Shelf_A",
                *cred,
            )
            run(ndb, "remove_format", "2", "txt", "--with-library", url + "#Shelf_A", *cred)
            assert (a / ".caltrash/f/2/txt").read_bytes() == b"Second text."
            report = json.loads(run(ndb, "trash", "list", "--for-machine", "--with-library", url+"#Shelf_A", *cred))
            assert any(e["id"] == 2 and e["formats"] == ["TXT"] for e in report["formats"])
            run(ndb, "trash", "restore", "--formats", "2", "--with-library", url+"#Shelf_A", *cred)
        with sqlite3.connect(a / "metadata.db") as db:
            folder, base = db.execute("SELECT books.path,data.name FROM books JOIN data ON data.book=books.id WHERE books.id=2 AND data.format='TXT'").fetchone()
        assert (a / folder / (base + ".txt")).read_bytes() == b"Second text."
        print("Native client → stock Digest server: list, edit and reversible format removal checked independently")


if __name__ == "__main__":
    main()
