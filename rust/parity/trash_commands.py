"""Compare the public stock and native trash commands on a disposable stock library."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time


def verify(ref, cli):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(root / "cfg"), CALIBRE_CACHE_DIRECTORY=str(root / "cache"), CALIBRE_IGNORE_CUSTOM_PLUGINS="1")
        env.pop("CALIBRE_DEVELOP_FROM", None)

        def run(exe, library, *args, ok=True):
            cp = subprocess.run([*exe, *args, "--with-library", str(library)], env=env, capture_output=True, timeout=40)
            assert (cp.returncode == 0) == ok, (args, cp.stdout, cp.stderr)
            return cp.stdout.decode()

        # Stock calibredb locks once per OS account, even for distinct libraries.
        # Give this isolated fixture its own actual calibre lock; use the public CLI unchanged.
        debug = ref.with_name("calibre-debug" + ref.suffix)
        launcher = """import os,sys
import calibre.utils.lock as lock
take=lock.singleinstance
lock.singleinstance=lambda name, take=take, suffix=os.environ['TRASH_COMPARISON_LOCK']: take(name+'-'+suffix)
from calibre.db.cli.main import main
sys.argv[0]='calibredb'
raise SystemExit(main())"""
        env["TRASH_COMPARISON_LOCK"] = root.name
        original = [str(debug), "-c", launcher, "--"]
        native = [str(cli), "calibredb"]
        seed = root / "Fixture"
        for n in range(1, 5):
            f = root / f"Title {n}.txt"
            f.write_text(f"file {n}")
            run(original, seed, "add", str(f), "--authors", "Anne Rivera")
            if n == 2:
                alt = root / "also.fmt2"
                alt.write_text("second format")
                run(original, seed, "add_format", "2", str(alt))
                run(original, seed, "remove_format", "2", "FMT2")
            if n in (2, 3):
                run(original, seed, "remove_format", str(n), "TXT")
            if n != 2:
                run(original, seed, "remove", str(n))
        # Fixed folder times let both implementations independently render the same removed dates.
        for kind in ("b", "f"):
            for path in (seed / ".caltrash" / kind).iterdir():
                t = time.time_ns() // 1_000_000_000 - int(path.name)
                os.utime(path, ns=(t * 1_000_000_000 + 222222000,) * 2)
        shelves = [root / "Original", root / "Native"]
        for shelf in shelves:
            shutil.copytree(seed, shelf)

        def compare(*args, ok=True):
            a, b = (run(exe, shelf, "trash", *args, ok=ok) for exe, shelf in zip((original, native), shelves))
            if "--for-machine" in args:
                assert json.loads(a) == json.loads(b), (a, b)
            else:
                assert a == b, (a, b)

        compare("list", "--for-machine")
        compare("list")
        compare("restore", "2", "--formats")
        compare("restore", "3", "--formats", ok=False)
        compare("restore", "1,99", ok=False)
        compare("restore", "1-2")
        compare("delete", "3", "--formats")
        compare("delete", "3,4")
        compare("list", "--for-machine")
        for id in (1, 2):
            for shelf in shelves:
                assert any(p.read_bytes() == f"file {id}".encode() for p in shelf.rglob("*.txt"))
        for exe, shelf in zip((original, native), shelves):
            run(exe, shelf, "remove", "1")
        compare("empty")
        compare("list", "--for-machine")
        print(
            "11 stock/native trash comparisons passed, including mixed deleted books and formats, range restore, validation, permanent deletion and emptying; restored file bytes matched."
        )


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("reference", type=Path)
    ap.add_argument("cli", type=Path)
    args = ap.parse_args()
    verify(args.reference.resolve(), args.cli.resolve())
