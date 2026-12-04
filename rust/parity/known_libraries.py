"""Compare library discovery on the normal standalone server with saved desktop settings."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
from urllib.request import urlopen

from opds_pages import serve


def run(stock, cli, desktop):
    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary)
        config = root / "config"
        config.mkdir()
        env = dict(
            os.environ,
            CALIBRE_CONFIG_DIRECTORY=str(config),
            CALIBRE_CACHE_DIRECTORY=str(root / "cache"),
            CALIBRE_NO_SI_DANGER_DANGER="1",
        )
        env.pop("CALIBRE_DEVELOP_FROM", None)
        a, b, c = (
            root / "one/Harbor Library",
            root / "two/Harbor Library",
            root / "Third Shelf",
        )
        alias = root / "Named Link"
        for library in [a, b, c]:
            subprocess.run(
                [cli, "calibredb", "create", "--with-library", library],
                env=env,
                check=True,
                stdout=subprocess.DEVNULL,
            )
        alias.symlink_to(b, target_is_directory=True)
        (config / "global.py.json").write_text(json.dumps({"library_path": str(c)}))
        fixture = [
            ("Usage priority", {a: 3, b: 8, c: 2}, []),
            ("Missing library", {root / "gone": 100, a: 5, c: 1}, []),
            ("Name tie", {c: 5, b: 5, a: 5}, []),
            ("Named link", {alias: 10, a: 3, b: 2}, []),
            ("Desktop default", {}, []),
            ("Explicit selection", {a: 9, b: 1}, [c]),
            ("Explicit alias", {a: 9}, [alias, b, c]),
        ]
        for name, stats, paths in fixture:
            (config / "gui.json").write_text(
                json.dumps(
                    {"library_usage_stats": {str(k): v for k, v in stats.items()}},
                    sort_keys=True,
                )
            )
            records = []
            for cmd in [[stock / "calibre-server"], [cli, "calibre-server"]]:
                with serve(cmd, None, env, paths) as address:
                    with urlopen(
                        address + "/ajax/library-info", timeout=10
                    ) as response:
                        data = json.load(response)
                    records.append((data["library_map"], data["default_library"]))
            assert records[0] == records[1], (name, records)
            print(f"{name}: library names and default selection matched.", flush=True)
        if desktop:
            original = {
                "library_usage_stats": {str(c): 8},
                "unrelated_setting": ["saved", 3],
            }
            (config / "gui.json").write_text(json.dumps(original, sort_keys=True))
            for i, lib in enumerate([a, b, b]):
                subprocess.run(
                    [
                        desktop,
                        "--library",
                        lib,
                        "--tree",
                        root / f"tree-{i}.json",
                        "--at",
                        "0.2",
                    ],
                    env=env,
                    timeout=40,
                    check=True,
                    capture_output=True,
                )
            observed = json.loads((config / "gui.json").read_text())
            assert observed == {
                "library_usage_stats": {
                    str(a.resolve()): 1,
                    str(b.resolve()): 2,
                    str(c): 8,
                },
                "unrelated_setting": ["saved", 3],
            }, observed
            with serve([stock / "calibre-server"], None, env, []) as address:
                with urlopen(address + "/ajax/library-info") as response:
                    libraries = json.load(response)
            assert (
                libraries["default_library"] == "Third_Shelf"
                and len(libraries["library_map"]) == 3
            ), libraries
            print(
                "Stock served all three libraries after Rune recorded desktop opens and retained unrelated settings.",
                flush=True,
            )


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("stock", type=Path)
    p.add_argument("cli", type=Path)
    p.add_argument("--desktop", type=Path)
    args = p.parse_args()
    run(
        args.stock.resolve(),
        args.cli.resolve(),
        args.desktop.resolve() if args.desktop else None,
    )
