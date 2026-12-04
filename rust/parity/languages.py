"""Compare the complete metadata language table and public catalogue edits to calibre."""

import argparse
import csv
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
from data_files import LOCAL

REFERENCE = """
import json
from calibre.utils.localization import _load_iso639
d=_load_iso639()
print(json.dumps([d['2to3'],sorted(d['by_3']),d['name_map']]))
"""
CASES = [
    "German,English,French",
    "DE_at,en-US,fr@euro",
    "jpn,JA,ja-JP",
    "German,INVALID,French",
    "und,mul,zxx,mis,Italian",
    "xx,fre,ger",
    "English,English,en,eng",
    "CATALAN,Portuguese",
    "Korean,Indonesian,Arabic",
    "zh-Hans,ru_RU@cyrillic",
    "   French  , ja ",
    "Ancient Greek,Volapük",
    "",
]


def compare(stock, cli):
    stock = stock.resolve()
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        env = dict(
            os.environ,
            CALIBRE_CONFIG_DIRECTORY=str(root / "config"),
            CALIBRE_OVERRIDE_LANG="en",
        )
        data = subprocess.check_output([stock, "-c", REFERENCE], text=True, env=env)
        short, codes, names = json.loads(data.strip().splitlines()[-1])
        table = Path(__file__).resolve().parents[1] / "catalogue/src/languages.tsv"
        with table.open(encoding="utf-8") as source:
            rows = list(csv.reader(source, delimiter="\t", quoting=csv.QUOTE_NONE))
        assert sorted(r[0] for r in rows) == codes
        assert {r[1]: r[0] for r in rows if r[1]} == short
        assert {r[2]: r[0] for r in rows} == names
        print(
            f"Matched {len(short)} two-letter codes, {len(codes)} three-letter codes and {len(names)} language names.",
            flush=True,
        )
        values = []
        for label, command in [
            ("stock", [stock, "-c", LOCAL, "--"]),
            ("rune", [cli, "calibredb"]),
        ]:
            library = root / label

            def call(*args):
                subprocess.run(
                    [*command, *args, "--with-library", library],
                    env=env,
                    stdout=subprocess.DEVNULL,
                    check=True,
                )

            if label == "rune":
                call("create")
            call("add", "--empty", "--title", "A Voyage")
            found = []
            with sqlite3.connect(library / "metadata.db") as db:
                for case in CASES:
                    call("set_metadata", "1", "-f", "languages:" + case)
                    found.append(
                        [
                            r[0]
                            for r in db.execute(
                                "SELECT lang_code FROM languages WHERE id IN (SELECT lang_code FROM books_languages_link WHERE book=1) "
                                "ORDER BY (SELECT item_order FROM books_languages_link l WHERE l.book=1 AND l.lang_code=languages.id)"
                            )
                        ]
                    )
            values.append(found)
        assert values[0] == values[1], [
            (q, a, b) for q, a, b in zip(CASES, *values) if a != b
        ]
        print(
            f"{len(CASES)} public metadata edits matched, including language order and duplicates.",
            flush=True,
        )


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("stock", type=Path)
    p.add_argument("cli", type=Path)
    args = p.parse_args()
    compare(args.stock, args.cli.resolve())
