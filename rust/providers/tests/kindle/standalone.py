"""Exercise the installed command's cover-only route offline, using its persisted cover cache."""

from contextlib import nullcontext
import argparse
import os
import sqlite3
import struct
import subprocess
import tempfile
import time
from pathlib import Path
from xml.etree import ElementTree

ap = argparse.ArgumentParser()
ap.add_argument("cli", type=Path)
ap.add_argument(
    "--fixture-dir",
    type=Path,
    help="Retain the generated cache and expected JPEG for clean-runtime checks",
)
args = ap.parse_args()
source = Path(__file__).resolve().parent
with (
    nullcontext(args.fixture_dir) if args.fixture_dir else tempfile.TemporaryDirectory()
) as d:
    tmp = Path(d)
    tmp.mkdir(parents=True, exist_ok=True)
    cache = tmp / "cache"
    cache.mkdir()
    env = dict(
        os.environ,
        CALIBRE_CONFIG_DIRECTORY=str(tmp / "config"),
        CALIBRE_CACHE_DIRECTORY=str(cache),
    )
    with sqlite3.connect(cache / "retailer-retry-after.sqlite") as conn:
        conn.execute(
            "CREATE TABLE kindle_images (asin TEXT PRIMARY KEY, image BLOB NOT NULL, fetched REAL NOT NULL)"
        )
        conn.executemany(
            "INSERT INTO kindle_images VALUES (?,?,?)",
            [
                ("B000000001", (source / "cover-1.png").read_bytes(), time.time()),
                ("B000000002", (source / "cover-2.png").read_bytes(), time.time()),
            ],
        )
    cover = tmp / "cover.jpg"
    result = subprocess.run(
        [
            args.cli.resolve(),
            "fetch-ebook-metadata",
            "--source",
            "Kindle hi-res covers",
            "--title",
            "Edition fixture",
            "--identifier",
            "amazon_uk:B000000002",
            "--identifier",
            "mobi-asin:B000000001",
            "--cover",
            cover,
            "--opf",
        ],
        check=True,
        stdout=subprocess.PIPE,
        env=env,
        timeout=10,
    )
    jpeg = cover.read_bytes()
    assert jpeg.startswith(b"\xff\xd8")
    sof = jpeg.index(b"\xff\xc0")
    assert struct.unpack_from(">HH", jpeg, sof + 5) == (64, 48)
    root = ElementTree.fromstring(result.stdout)
    dc = "{http://purl.org/dc/elements/1.1/}"
    assert root.find(".//" + dc + "title").text == "Edition fixture"
    assert any(n.text == "B000000002" for n in root.iter(dc + "identifier"))
print(
    "Standalone Kindle cover-only lookup returned both identifiers and the larger cached image"
)
