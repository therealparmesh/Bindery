"""Compare catalogue author and imported-title sort values through both public CLIs."""

import argparse
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile

from data_files import LOCAL

NAMES = [
    "Ada Lovelace",
    "Dr. Mary Shelley Jr.",
    "Lovelace, Ada",
    "Leonardo da Vinci",
    "van Gogh",
    "The National Society",
    "Kay Research Group",
    "Sir John Smythe Kt.",
    "Yun [alias] Chen",
    "Dan (Senior) Cook",
    "Cher",
    "Ada Lovelace & Mary Shelley",
]
RULES = [
    ("default", {}),
    ("copy", {"author_sort_copy_method": "copy"}),
    ("no comma", {"author_sort_copy_method": "nocomma"}),
    ("invert", {"author_sort_copy_method": "invert"}),
    ("surname prefixes", {"author_use_surname_prefixes": True}),
    (
        "custom words",
        {
            "author_name_copywords": ["group"],
            "author_name_prefixes": ["sir"],
            "author_name_suffixes": ["kt"],
            "author_use_surname_prefixes": True,
            "author_surname_prefixes": ["smythe"],
        },
    ),
]


def run(stock, cli):
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        for index, (name, prefs) in enumerate(RULES):
            config = root / f"cfg-{index}"
            config.mkdir()
            (config / "tweaks.json").write_text(json.dumps(prefs))
            env = dict(
                os.environ,
                CALIBRE_CONFIG_DIRECTORY=str(config),
                CALIBRE_OVERRIDE_LANG="en",
            )
            results = []
            for host, runner in [
                ("stock", [stock.with_name("calibre-debug"), "-c", LOCAL, "--"]),
                ("rune", [cli, "calibredb"]),
            ]:
                lib = root / f"{host}-{index}"

                def call(*cmd):
                    subprocess.run(
                        [*runner, *cmd, "--with-library", lib],
                        env=env,
                        stdout=subprocess.DEVNULL,
                        check=True,
                    )

                if host == "rune":
                    call("create")
                rows = []
                for i, author in enumerate(NAMES, 1):
                    call("add", "--empty", "--title", f"Book {i}", "--authors", author)
                    with sqlite3.connect(lib / "metadata.db") as db:
                        rows.append(
                            db.execute(
                                "SELECT author_sort FROM books WHERE id=?", (i,)
                            ).fetchone()[0]
                        )
                for lang, title in [
                    ("fr", "Le Matin"),
                    ("en", "The Moon"),
                    ("ita", "Il Sole"),
                ]:
                    call("add", "--empty", "--title", title, "--languages", lang)
                    with sqlite3.connect(lib / "metadata.db") as db:
                        rows.append(
                            db.execute(
                                "SELECT sort FROM books WHERE title=?", (title,)
                            ).fetchone()[0]
                        )
                # Simulate an existing per-author sort set by a user in calibre's Manage Authors.
                with sqlite3.connect(lib / "metadata.db") as db:
                    db.execute(
                        "UPDATE authors SET sort='Custom spelling' WHERE name='Ada Lovelace'"
                    )
                call(
                    "add",
                    "--empty",
                    "--title",
                    "New edition",
                    "--authors",
                    "Ada Lovelace & Mary Shelley",
                )
                with sqlite3.connect(lib / "metadata.db") as db:
                    rows.append(
                        db.execute(
                            "SELECT author_sort FROM books WHERE title='New edition'"
                        ).fetchone()[0]
                    )
                results.append(rows)
            assert results[0] == results[1], (
                name,
                [
                    (k, a, b)
                    for k, a, b in zip(
                        [
                            *NAMES,
                            "French title",
                            "English title",
                            "Italian title",
                            "author override",
                        ],
                        *results,
                        strict=True,
                    )
                    if a != b
                ],
            )
            print(f"{name}: {len(results[0])} public Add results matched.", flush=True)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("stock_calibredb", type=Path)
    p.add_argument("cli", type=Path)
    a = p.parse_args()
    run(a.stock_calibredb.resolve(), a.cli.resolve())
