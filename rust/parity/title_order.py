"""Compare the public calibre title and series sort rules with Rune catalogue edits."""

import argparse
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile

TITLES = [
    "The Lighthouse",
    "An Evening",
    "A\u2003Voyage",
    "Theatre",
    "《The Harbour》",
    "〈The Night〉",
    "『The Moon』",
    "「The Sun」",
    "“The Crossing”",
    "”The Hill“",
    "„An Ember“",
    "«The Waves»",
    "‹The Rain›",
    "›The Sky‹",
    "‘A Star’",
    "‚The North‘",
    '"The Sound"',
    "'The Bay'",
    "The “Garden”",
    "“The End",
    "Le Jardin",
    "Les Couleurs",
    "L'Océan",
    "L’Île",
    "La Luna",
    "Gli Alberi",
    "Il Mare",
    "Der Wind",
    "ZZ Dawn",
    "Æther",
]
SETTINGS = [
    ("English", {}, "en", None),
    ("French locale", {}, "fr", None),
    ("Italian override", {}, "en", "it"),
    ("German tweak", {"default_language_for_title_sort": "de"}, "fr", "it"),
    ("Strict alphabetic", {"title_series_sorting": "strictly_alphabetic"}, "en", None),
    (
        "User articles",
        {"per_language_title_sort_articles": {"eng": [r"ZZ\s+"]}},
        "en",
        None,
    ),
    (
        "Disabled articles",
        {"per_language_title_sort_articles": {"eng": []}},
        "en",
        None,
    ),
]
STOCK = """
import json, sys
from calibre.ebooks.metadata import title_sort
print(json.dumps([title_sort(t) for t in json.loads(sys.argv[-1])], ensure_ascii=False))
"""


def run(stock, cli):
    with tempfile.TemporaryDirectory() as workspace:
        root = Path(workspace)
        for index, (name, tweaks, language, override) in enumerate(SETTINGS):
            config = root / f"config-{index}"
            config.mkdir()
            (config / "global.py.json").write_text(json.dumps({"language": language}))
            (config / "tweaks.json").write_text(json.dumps(tweaks))
            env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(config))
            env.pop("CALIBRE_OVERRIDE_LANG", None)
            if override:
                env["CALIBRE_OVERRIDE_LANG"] = override
            stock_output = subprocess.check_output(
                [stock, "-c", STOCK, "--", json.dumps(TITLES)], env=env, text=True
            )
            expected = json.loads(stock_output.strip().splitlines()[-1])
            library = root / f"library-{index}"

            def command(*args):
                subprocess.run(
                    [cli, "calibredb", *args, "--with-library", library],
                    env=env,
                    check=True,
                    stdout=subprocess.DEVNULL,
                )

            command("create")
            command("add", "--empty", "--title", "Initial")
            with sqlite3.connect(library / "metadata.db") as db:
                for title, sort in zip(TITLES, expected, strict=True):
                    command(
                        "set_metadata",
                        "1",
                        "-f",
                        f"title:{title}",
                        "-f",
                        f"series:{title}",
                    )
                    row = db.execute(
                        "SELECT books.sort,series.sort FROM books JOIN books_series_link ON book=books.id "
                        "JOIN series ON series.id=books_series_link.series WHERE books.id=1"
                    ).fetchone()
                    assert row == (sort, sort), (name, title, sort, row)
                command("set_metadata", "1", "-f", "title_sort:Custom override")
                assert db.execute("SELECT sort FROM books WHERE id=1").fetchone() == (
                    "Custom override",
                )
            print(
                f"{name}: {len(TITLES)} book and series edits matched stock, explicit title sort preserved.",
                flush=True,
            )


if __name__ == "__main__":
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("stock_debug", type=Path)
    args.add_argument("cli", type=Path)
    opts = args.parse_args()
    run(opts.stock_debug.resolve(), opts.cli.resolve())
