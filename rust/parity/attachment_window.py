"""Drive the normal Rune controls for book data files and format replacement."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile


def check(cli, desktop):
    with tempfile.TemporaryDirectory() as t:
        root = Path(t)
        lib = root / "Library"
        env = dict(
            os.environ,
            CALIBRE_CONFIG_DIRECTORY=str(root / "prefs"),
            CALIBRE_CACHE_DIRECTORY=str(root / "cache"),
        )

        def db(*args):
            return subprocess.check_output(
                [cli, "calibredb", *map(str, args), "--with-library", lib], env=env
            )

        db("create")
        book = root / "Book.txt"
        book.write_text("existing edition")
        db("add", book)
        attach = root / "map.bin"
        attach.write_bytes(bytes(range(256)))
        out = root / "downloaded.bin"

        def click(t, key):
            return dict(t=t, type="click", key=key)

        def path(t, p):
            return dict(t=t, type="file-dialog", path=str(p))

        def script(events, end):
            config = root / "events.json"
            tree = root / "tree.json"
            config.write_text(json.dumps(events))
            subprocess.run(
                [
                    desktop,
                    "--library",
                    lib,
                    "--script",
                    config,
                    "--tree",
                    tree,
                    "--at",
                    str(end),
                    "--realtime",
                    "--fps",
                    "10",
                ],
                env=env,
                check=True,
                capture_output=True,
                timeout=50,
            )
            return tree.read_text()

        tree = script(
            [click(0.3, "data-files"), click(1, "data-add"), path(1.4, attach)], 3
        )
        assert "map.bin" in tree, tree[-2000:]
        tree = script(
            [
                click(0.3, "data-files"),
                click(1, "data-row-0"),
                click(1.3, "data-name"),
                dict(t=1.5, type="key", name="End"),
                dict(t=1.7, type="type", text=".saved", every=0.02),
                click(2.3, "data-rename"),
            ],
            4,
        )
        names = [
            entry["name"]
            for entry in json.loads(db("data_files", "list", 1, "--for-machine"))
        ]
        assert names == ["map.bin.saved"], (names, tree[-2000:])
        script(
            [
                click(0.3, "data-files"),
                click(1, "data-row-0"),
                click(1.3, "data-save"),
                path(1.6, out),
            ],
            3,
        )
        assert out.read_bytes() == attach.read_bytes()
        incoming = root / "new.txt"
        incoming.write_text("new edition")
        script(
            [
                click(0.3, "attach-format"),
                path(0.55, incoming),
                click(1.4, "format-confirm"),
            ],
            3,
        )
        copy = next(lib.rglob("*.txt"))
        assert copy.read_bytes() == incoming.read_bytes()
        script([click(0.3, "remove-format"), click(0.7, "format-confirm")], 2.5)
        assert not copy.exists()
        db("restore_format", 1, "TXT")
        assert copy.read_bytes() == incoming.read_bytes()
        print(
            "Rune added, renamed and saved a binary attachment; confirmed format replacement/removal and restored its original bytes."
        )


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("cli", type=Path)
    p.add_argument("desktop", type=Path)
    a = p.parse_args()
    check(a.cli.resolve(), a.desktop.resolve())
