"""Run the stock and native data file clients locally and against each other's servers."""

import argparse
import contextlib
import json
import os
from pathlib import Path
import socket
import shlex
import sys
import sqlite3
import subprocess
import tempfile
import time
import urllib.request

LOCAL = """import sys,os
import calibre.db.cli.main as cli
from calibre.utils.lock import singleinstance
cli.singleinstance=lambda name, acquire=singleinstance, pid=os.getpid():acquire('data-files-test-'+str(pid))
raise SystemExit(cli.main(['calibredb']+sys.argv[1:]))"""


def test(stock, cli):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        env = dict(
            os.environ,
            CALIBRE_CONFIG_DIRECTORY=str(root / "config"),
            CALIBRE_CACHE_DIRECTORY=str(root / "cache"),
            CALIBRE_NO_SI_DANGER_DANGER="1",
            CALIBRE_NO_LIVE_MODULES="1",
        )
        env.pop("CALIBRE_DEVELOP_FROM", None)
        original = [stock / "calibre-debug", "-c", LOCAL, "--"]
        native = [cli, "calibredb"]

        def run(cmd, *args, ok=True):
            p = subprocess.run(
                [*cmd, *map(str, args)], env=env, capture_output=True, timeout=45
            )
            assert (p.returncode == 0) == ok, (args, p.returncode, p.stdout, p.stderr)
            return p.stdout

        @contextlib.contextmanager
        def server(cmd, lib, extra=()):
            with socket.socket() as s:
                s.bind(("127.0.0.1", 0))
                port = s.getsockname()[1]
            url = "http://127.0.0.1:" + str(port)
            p = subprocess.Popen(
                [
                    *cmd,
                    "--listen-on",
                    "127.0.0.1",
                    "--port",
                    str(port),
                    "--disable-use-bonjour",
                    *extra,
                    lib,
                ],
                env=env,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            try:
                for i in range(200):
                    if p.poll() is not None:
                        raise RuntimeError("Test server exited")
                    try:
                        with urllib.request.urlopen(
                            url + "/ajax/library-info", timeout=0.3
                        ):
                            break
                    except urllib.error.HTTPError:
                        break
                    except OSError:
                        time.sleep(0.05)
                yield url + "/#" + lib.name
            finally:
                p.terminate()
                p.wait(timeout=15)

        def case(label, cmd, server_cmd=None):
            lib = root / label
            run(native, "create", "--with-library", lib)
            text = root / "Source.txt"
            text.write_bytes(b"Original ebook")
            run(native, "add", text, "--with-library", lib)
            with sqlite3.connect(lib / "metadata.db") as db:
                book = lib / db.execute("SELECT path FROM books").fetchone()[0]
            files = book / "data"
            payload = root / "binary"
            payload.write_bytes(bytes(range(256)) * 7)
            newer = root / "new.bin"
            newer.write_bytes(b"changed\0\xff")
            target = root / (label + ".out")
            base = (
                server(server_cmd, lib, ["--enable-local-write"])
                if server_cmd
                else contextlib.nullcontext(lib)
            )
            with base as addr:

                def db(*args, ok=True):
                    return run(cmd, *args, "--with-library", addr, ok=ok)

                def data(*args, ok=True):
                    return db("data_files", *args, ok=ok)

                data("add", 1, payload, "--name", "nested/café.bin")
                data("add", 1, newer, "--name", "nested/café.bin", ok=False)
                assert (files / "nested/café.bin").read_bytes() == payload.read_bytes()
                os.utime(files / "nested/café.bin", (1700000000.25, 1700000000.25))
                rows = json.loads(data("list", 1, "--for-machine"))
                assert rows == [
                    dict(name="nested/café.bin", size=1792, mtime=1700000000.25)
                ], rows
                data("get", 1, "nested\\café.bin", "--output", target)
                assert target.read_bytes() == payload.read_bytes()
                target.write_bytes(b"kept")
                data("get", 1, "nested/café.bin", "--output", target, ok=False)
                assert target.read_bytes() == b"kept"
                data("get", 1, "nested/café.bin", "--output", target, "--replace")
                assert target.read_bytes() == payload.read_bytes()
                data("add", 1, newer, "--name", "new/item.bin")
                data("rename", 1, "nested/café.bin", "new/item.bin", ok=False)
                data("rename", 1, "nested/café.bin", "new/item.bin", "--replace")
                assert not (files / "nested").exists()
                db("add_format", 1, payload, "--as-extra-data-file")
                assert (files / "binary").read_bytes() == payload.read_bytes()
                db(
                    "add_format",
                    1,
                    payload,
                    "--as-extra-data-file",
                    "--dont-replace",
                    ok=False,
                )
                for save_files in (False, True):
                    exported = root / (
                        label + ("-full-export" if save_files else "-formats-only")
                    )
                    args = [] if save_files else ["--dont-save-extra-files"]
                    db("export", 1, "--formats", "TXT", "--to-dir", exported, *args)
                    binary = list(exported.rglob("data/binary"))
                    nested = list(exported.rglob("data/new/item.bin"))
                    if save_files:
                        assert len(binary) == len(nested) == 1
                        assert (
                            binary[0].read_bytes()
                            == nested[0].read_bytes()
                            == payload.read_bytes()
                        )
                        stranger = nested[0].parent / "user-note"
                        stranger.write_bytes(b"keep")
                        nested[0].write_bytes(b"old")
                        db("export", 1, "--formats", "TXT", "--to-dir", exported)
                        assert (
                            nested[0].read_bytes() == payload.read_bytes()
                            and stranger.read_bytes() == b"keep"
                        )
                    else:
                        assert not binary and not nested
                db("add_format", 1, newer)
                db("add_format", 1, newer, "--dont-replace", ok=False)
                db("remove_format", 1, "BIN")
                db("remove_format", 1, "BIN")
                data("remove", 1, "new/item.bin", "--permanent")
                assert not (files / "new").exists()
                data("remove", 1, "binary", "--permanent")
                data(
                    "get", 1, "metadata.opf", "--output", target, "--replace", ok=False
                )
                data("add", 1, newer, "--name", "../outside", ok=False)
                data("add", 1, newer, "--name", "PRN.txt", ok=False)
                assert json.loads(data("list", 1, "--for-machine")) == []
                assert (book / "metadata.opf").exists() or next(
                    book.glob("*.txt")
                ).exists()
                assert not (book / "outside").exists()

        case("LocalStock", original)
        case("LocalNative", native)
        case("NativeServer", original, [cli, "calibre-server"])
        case("StockServer", native, [stock / "calibre-server"])
        case("NativePair", native, [cli, "calibre-server"])
        users = root / "users.sqlite"
        management = [cli, "calibre-server", "--userdb", users, "--manage-users", "--"]
        run(management, "add", "--readonly", "reader", "read-test")
        run(management, "add", "scoped", "scope-test")
        run(
            management,
            "libraries",
            "--action",
            "per-library",
            "scoped",
            "LocalNative",
            "title:=Source",
        )
        with server(
            [cli, "calibre-server"],
            root / "LocalNative",
            ["--enable-auth", "--auth-mode", "basic", "--userdb", str(users)],
        ) as url:
            for cmd in [original, native]:
                for user, password in [
                    ("reader", "read-test"),
                    ("scoped", "scope-test"),
                ]:
                    run(
                        cmd,
                        "data_files",
                        "list",
                        1,
                        "--for-machine",
                        "--with-library",
                        url,
                        "--username",
                        user,
                        "--password",
                        password,
                        ok=False,
                    )
                    run(
                        cmd,
                        "data_files",
                        "add",
                        1,
                        root / "binary",
                        "--with-library",
                        url,
                        "--username",
                        user,
                        "--password",
                        password,
                        ok=False,
                    )
        print(
            "Read-only and per-library search-restricted accounts were denied for both clients."
        )
        print(
            "Five local and cross-server client combinations passed all attachment operations and normal format add/remove."
        )


CASES = (
    "list",
    "duplicate",
    "get",
    "rename",
    "remove",
    "extra-format",
    "no-replace",
    "missing-format",
    "reserved-name",
)


def record(which, case, stock, cli):
    with tempfile.TemporaryDirectory() as t:
        root = Path(t)
        lib = root / "lib"
        native = [cli, "calibredb"]
        original = [stock / "calibre-debug", "-c", LOCAL, "--"]
        env = dict(
            os.environ,
            CALIBRE_CONFIG_DIRECTORY=str(root / "cfg"),
            CALIBRE_CACHE_DIRECTORY=str(root / "cache"),
        )
        env.pop("CALIBRE_DEVELOP_FROM", None)

        def cmd(program, *args):
            return subprocess.run(
                [*program, *map(str, args), "--with-library", lib],
                env=env,
                capture_output=True,
            )

        book = root / "Book.txt"
        book.write_text("text")
        cmd(native, "create").check_returncode()
        cmd(native, "add", book).check_returncode()
        exe = original if which == "original" else native
        file = root / "item.bin"
        file.write_bytes(bytes(range(256)))

        def data(*args):
            return cmd(exe, "data_files", *args)

        data("add", 1, file, "--name", "maps/item.bin").check_returncode()
        with sqlite3.connect(lib / "metadata.db") as d:
            directory = lib / d.execute("select path from books").fetchone()[0] / "data"
        actual = directory / "maps/item.bin"
        os.utime(actual, (1700000000.25, 1700000000.25))
        output = root / "out"
        if case == "list":
            res = data("list", 1, "--for-machine")
        elif case == "duplicate":
            res = data("add", 1, file, "--name", "maps/item.bin")
        elif case == "get":
            res = data("get", 1, "maps/item.bin", "--output", output)
        elif case == "no-replace":
            output.write_bytes(b"kept")
            res = data("get", 1, "maps/item.bin", "--output", output)
        elif case == "rename":
            res = data("rename", 1, "maps/item.bin", "moved/item.bin")
        elif case == "remove":
            res = data("remove", 1, "maps/item.bin", "--permanent")
        elif case == "extra-format":
            res = cmd(exe, "add_format", 1, file, "--as-extra-data-file")
        elif case == "missing-format":
            res = cmd(exe, "remove_format", 1, "UNKNOWN")
        elif case == "reserved-name":
            res = data("add", 1, file, "--name", "PRN.txt")
        entries = json.loads(data("list", 1, "--for-machine").stdout)
        result = {
            "status": res.returncode,
            "files": [
                (
                    e["name"],
                    e["size"],
                    (directory / e["name"]).read_bytes() == file.read_bytes(),
                )
                for e in entries
            ],
            "output": output.read_bytes().hex() if output.exists() else None,
        }
        if case == "list":
            result["list"] = json.loads(res.stdout)
        print(json.dumps(result, sort_keys=True))


def replay(tool, stock, cli):
    with tempfile.TemporaryDirectory() as t:
        tmp = Path(t)
        cases = tmp / "cases.jsonl"
        cases.write_text(
            "".join(json.dumps({"name": case, "args": [case]}) + "\n" for case in CASES)
        )
        cmd = [
            sys.executable,
            str(Path(__file__).resolve()),
            "record",
            str(stock),
            str(cli),
        ]
        subprocess.run(
            [
                tool,
                "app",
                "record",
                tmp,
                "--name",
                "book-data-files",
                "--inputs",
                cases,
                "--no-traps",
                "--",
                *cmd,
                "original",
            ],
            check=True,
        )
        subprocess.run(
            [tool, "app", "replay", tmp, "--build", shlex.join([*cmd, "native"])],
            check=True,
        )


if __name__ == "__main__":
    if sys.argv[1:2] == ["record"]:
        record(sys.argv[4], sys.argv[5], Path(sys.argv[2]), Path(sys.argv[3]))
    else:
        p = argparse.ArgumentParser()
        p.add_argument("stock", type=Path)
        p.add_argument("cli", type=Path)
        p.add_argument("--rust-anything", type=Path)
        a = p.parse_args()
        if a.rust_anything:
            replay(a.rust_anything, a.stock.resolve(), a.cli.resolve())
        test(a.stock.resolve(), a.cli.resolve())
