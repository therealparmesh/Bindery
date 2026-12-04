"""Exercise saved Kobo conversion settings through stock calibre and Rune's desktop."""

import argparse
import json
import os
import posixpath
from pathlib import Path
import subprocess
import sqlite3
import tempfile
from xml.etree import ElementTree as ET
from urllib.parse import unquote
from zipfile import ZipFile


def fixture(path):
    with ZipFile(path, "w") as z:
        z.writestr("mimetype", "application/epub+zip")
        z.writestr(
            "META-INF/container.xml",
            '<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>',
        )
        z.writestr(
            "book.opf",
            '<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Harbor</dc:title><dc:creator>A. Reed</dc:creator><dc:language>en</dc:language><dc:identifier id="u">harbor</dc:identifier></metadata><manifest><item id="text" href="chapter.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="text"/></spine></package>',
        )
        z.writestr(
            "chapter.xhtml",
            '<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Harbor</title><style>.next {page-break-before:always}</style></head><body><p>One ship returned to the harbor.</p><p class="next">Two ships stayed at sea.</p></body></html>',
        )


def chapters(path):
    markers = (b"One ship", b"Two ships")
    with ZipFile(path) as book:
        package = ET.fromstring(book.read("META-INF/container.xml")).find(".//{*}rootfile").attrib["full-path"]
        opf = ET.fromstring(book.read(package))
        items = {item.attrib["id"]: item.attrib["href"] for item in opf.findall("{*}manifest/{*}item")}
        result = []
        for ref in opf.findall("{*}spine/{*}itemref"):
            file = posixpath.normpath(posixpath.join(posixpath.dirname(package), unquote(items[ref.attrib["idref"]])))
            chapter = book.read(file)
            present = [mark for mark in markers if mark in chapter]
            if present:
                result.append(present)
        return result


def verify(stock, gui, cli, legacy=False):
    with tempfile.TemporaryDirectory() as tmp:
        w = Path(tmp)
        lib = w / "Library"
        env = dict(
            os.environ,
            CALIBRE_CONFIG_DIRECTORY=str(w / "config"),
            CALIBRE_CACHE_DIRECTORY=str(w / "cache"),
        )

        def original(code):
            return subprocess.check_output(
                [
                    stock,
                    "-c",
                    "from calibre.ebooks.conversion.config import save_defaults,load_defaults,GuiRecommendations\n" + code,
                ],
                env=env,
                text=True,
            )

        original("save_defaults('kepub_output',GuiRecommendations({'kepub_hyphenation_min_chars':9,'flow_size':410}))")
        if legacy:
            original(
                "from calibre.ebooks.conversion.config import name_to_path\nfrom pathlib import Path\nr=load_defaults('kepub_output')\nr['extra']=['Unicode é', True, None]\nPath(name_to_path('kepub_output')).write_text(str(r),encoding='utf-8')"
            )
        subprocess.run(
            [cli, "calibredb", "create", "--with-library", lib],
            env=env,
            check=True,
            capture_output=True,
        )
        src = w / "Harbor.epub"
        fixture(src)
        subprocess.run(
            [cli, "calibredb", "add", src, "--with-library", lib],
            env=env,
            check=True,
            capture_output=True,
        )

        def click(t, k):
            return dict(t=t, type="click", key=k)

        actions = [
            click(0.3, "book-1"),
            click(0.6, "convert-library"),
            click(0.9, "kepub-options"),
            click(1.3, "kepub-hyphen"),
            click(1.7, "kepub-justify"),
            *([click(1.9, "kepub-preserve-breaks")] if legacy else []),
            click(2.3, "kepub-options-save"),
            click(2.8, "convert-kepub"),
        ]
        script = w / "ui.json"
        script.write_text(json.dumps(actions))
        tree = w / "tree.json"
        subprocess.run(
            [
                gui,
                "--library",
                lib,
                "--script",
                script,
                "--tree",
                tree,
                "--at",
                "19",
                "--size",
                "1200x1320",
                "--realtime",
                "--fps",
                "10",
            ],
            env=env,
            check=True,
            timeout=60,
        )
        assert "Added KEPUB to this book" in tree.read_text(), tree.read_text()[-1400:]
        saved = json.loads(original("import json;print(json.dumps(load_defaults('kepub_output')))"))
        assert (
            saved["kepub_affect_hyphenation"]
            and saved["kepub_prefer_justification"]
            and saved["kepub_hyphenation_min_chars"] == 9
            and saved["flow_size"] == 410
            and saved["dont_split_on_page_breaks"] == legacy
        )
        if legacy:
            assert saved["extra"] == ["Unicode é", True, None]
        with sqlite3.connect(lib / "metadata.db") as db:
            path, stem = db.execute("SELECT b.path,d.name FROM books b JOIN data d ON b.id=d.book WHERE d.format='KEPUB'").fetchone()
        native = lib / path / (stem + ".kepub")
        ref = w / "stock.kepub"
        subprocess.run(
            [
                stock.with_name("ebook-convert"),
                src,
                ref,
                "--flow-size",
                "410",
                *(["--dont-split-on-page-breaks"] if legacy else []),
            ],
            env=env,
            capture_output=True,
            check=True,
        )
        actual, expected = chapters(native), chapters(ref)
        assert actual == expected and len(actual) == (1 if legacy else 2), (
            actual,
            expected,
        )
        with ZipFile(native) as z:
            chapter = next(z.read(f) for f in z.namelist() if f.endswith((".html", ".xhtml")) and b"Two ships" in z.read(f))
            assert b"koboSpan" in chapter and b"hyphenate-limit-chars: 9 3 3" in chapter
        print("Stock saved hyphenation preferences; Rune edited them, kept unrelated values, and attached a KEPUB using the saved options.")


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for k in ("stock", "gui", "cli"):
        p.add_argument(k, type=Path)
    a = p.parse_args()
    for legacy in (False, True):
        verify(a.stock.resolve(), a.gui.resolve(), a.cli.resolve(), legacy)
