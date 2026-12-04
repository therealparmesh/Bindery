"""Compare local and HTTP Save to disk rules against original calibre output."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
from xml.etree import ElementTree as ET
from zipfile import ZipFile

from export_files import SETUP, stock_server
from kepub_library import edition, stock_cli
from standalone import sharing

EXACT = [
    ["{series} {series_index} - {title}", "title"],
    ["{title}", "publisher"],
    ["program: strcat('Alpha', ' & ', 'Beta')", "authors"],
    ["{#shelf}, {series}", "tags"],
]
FOLDER = [["{title} at reader", "title"]]
MAPPINGS = {
    "exact": {"any format": {"any device": [["global", "title"]]}, "epub": {"any device": [["per-format", "title"]], "save_to_disk": EXACT}},
    "series-language": {
        "epub": {
            "save_to_disk": [
                ["Shelf name", "series"],
                ["7.5", "series_index"],
                ["deu", "language"],
                ["Sort title", "title_sort"],
                ["Sort authors", "author_sort"],
            ]
        }
    },
    "clear-language": {"epub": {"save_to_disk": [["und", "language"]]}},
    "format": {"epub": {"any device": [["per-format", "title"]]}, "any format": {"save_to_disk": [["per-device", "title"]]}},
    "device": {"any format": {"save_to_disk": [["per-device", "title"]], "any device": [["global", "title"]]}},
    "global": {"any format": {"any device": [["global", "title"]]}},
    "unmatched": {"epub": {"FOLDER_DEVICE": FOLDER}},
    "disabled": {"epub": {"save_to_disk": EXACT}},
    "empty": {"epub": {"save_to_disk": [], "any device": [["wrong", "title"]]}, "any format": {"any device": [["fallback", "title"]]}},
}


def output(cmd, location, folder, env, skip=False):
    subprocess.run(
        [
            *cmd,
            "export",
            "1",
            "--with-library",
            location,
            "--formats",
            "epub",
            "--to-dir",
            folder,
            "--template",
            "{title}",
            "--dont-save-cover",
            "--dont-save-extra-files",
            *(["--dont-update-metadata"] if skip else []),
        ],
        check=True,
        env=env,
        capture_output=True,
    )
    (path,) = folder.glob("*.epub")

    def fields(root):
        data = {name: [e.text for e in root.findall(".//{*}" + name)] for name in ("title", "creator", "publisher", "subject", "language")}
        data["series"] = [(e.get("name"), e.get("content")) for e in root.findall(".//{*}meta") if e.get("name") in ("calibre:series", "calibre:series_index")]
        return data

    with ZipFile(path) as book:
        metadata = fields(ET.fromstring(book.read("book.opf")))
        chapter = hashlib.sha256(book.read("text.xhtml")).hexdigest()
    return path.name, metadata, chapter, fields(ET.parse(next(folder.glob("*.opf"))))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reference", type=Path)
    parser.add_argument("native", type=Path)
    args = parser.parse_args()
    stock = args.reference.resolve()
    native = args.native.resolve()
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        lib = root / "Library"
        cfg = root / "config"
        env = dict(
            os.environ,
            CALIBRE_CONFIG_DIRECTORY=str(cfg),
            CALIBRE_CACHE_DIRECTORY=str(root / "cache"),
            CALIBRE_NO_SI_DANGER_DANGER="disposable-plugboard-library",
        )
        book = edition(root / "source.epub", "The original chapter.")
        debug = [stock / "calibre-debug", "-c"]
        subprocess.run([*debug, SETUP, "--", lib, book], check=True, env=env, capture_output=True)
        source = next(lib.rglob("*.epub"))
        original = source.read_bytes()
        for label, mapping in MAPPINGS.items():
            subprocess.run(
                [
                    *debug,
                    "import sys,json;from calibre.db.legacy import LibraryDatabase;d=LibraryDatabase(sys.argv[1]);d.new_api.set_pref('plugboards',json.loads(sys.argv[2]));d.close()",
                    "--",
                    lib,
                    json.dumps(mapping),
                ],
                env=env,
                check=True,
                capture_output=True,
            )

            def check(client, where, name):
                return output(client, where, root / label / name, env, label == "disabled")

            expected = check(stock_cli(stock), lib, "stock")
            if label == "exact":
                assert expected[1]["title"] == ["The Archives 2.5 - The Café: Ledger"], expected
                assert expected[1]["creator"] == ["Alpha", "Beta"] and expected[1]["publisher"] == ["The Café: Ledger"], expected
                assert expected[3]["title"] == ["The Café: Ledger"], expected
            cmd = [native, "calibredb"]
            actual = check(cmd, lib, "native")
            assert actual == expected, (label, actual, expected)
            with sharing(native, lib, env) as url:
                assert check(cmd, url, "native-server") == expected, label
                assert check(stock_cli(stock), url, "stock-on-native") == expected, label
            with stock_server(stock, lib, env) as url:
                assert check(cmd, url, "native-on-stock") == expected, label
            assert source.read_bytes() == original, label
            print(label, expected[1]["title"], flush=True)
        print(f"{len(MAPPINGS)} plugboard cases across five local and HTTP combinations matched.")


if __name__ == "__main__":
    main()
