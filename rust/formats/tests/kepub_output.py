"""Record and replay public ebook-convert Kobo output against stock calibre 9.20."""

import argparse
import struct
import zlib
import json
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys
import tempfile
from xml.etree import ElementTree as ET
from zipfile import ZipFile


CASES = {
    "standard": [],
    "compound-filename": [],
    "prefer-justification": ["--kepub-prefer-justification"],
    "hyphens": ["--kepub-affect-hyphenation"],
    "limit-overrides": [
        "--kepub-affect-hyphenation",
        "--kepub-hyphenation-min-chars",
        "9",
        "--kepub-hyphenation-min-chars-before",
        "4",
        "--kepub-hyphenation-min-chars-after",
        "2",
        "--kepub-hyphenation-limit-lines",
        "4",
    ],
    "disable-hyphens": ["--kepub-affect-hyphenation", "--kepub-disable-hyphenation"],
    "inactive-disable": ["--kepub-disable-hyphenation"],
    "zero-min": ["--kepub-affect-hyphenation", "--kepub-hyphenation-min-chars", "0"],
    "image-bounds": ["--kepub-max-image-size", "100x100"],
    "text-input": [],
}
TEXT = "One ship returns. Two ships follow. Three boats leave the harbor before sundown."


def fixture(path):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    png = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">2I5B", 450, 300, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress((b"\0" + b"\x32\x80\x65" * 450) * 300))
        + chunk(b"IEND", b"")
    )
    with ZipFile(path, "w") as z:
        z.writestr("mimetype", "application/epub+zip")
        z.writestr(
            "META-INF/container.xml",
            '<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>',
        )
        z.writestr(
            "book.opf",
            '''<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="i"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="i">urn:uuid:07da29f3-40ad-4379-a07b-ec04f6502319</dc:identifier><dc:title>Harbor</dc:title><dc:language>en</dc:language><dc:creator>Mary Powell</dc:creator></metadata><manifest><item id="ch" href="story.xhtml" media-type="application/xhtml+xml"/><item id="i2" href="painting.png" media-type="image/png"/></manifest><spine><itemref idref="ch"/></spine></package>''',
        )
        z.writestr(
            "story.xhtml",
            f'<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Chapter one</title></head><body><p>{TEXT}</p><p><img alt="Painting" src="painting.png"/></p></body></html>',
        )
        z.writestr("painting.png", png)


def run(mode, case):
    with tempfile.TemporaryDirectory() as t:
        w = Path(t)
        src = w / "book.epub"
        if case == "text-input":
            src = w / "Harbor.txt"
            src.write_text(TEXT)
        else:
            fixture(src)
        dest = w / ("book.kepub.epub" if mode == "native" and case == "compound-filename" else "book.kepub")
        cmd = [os.environ["KEPUB_STOCK"]] if mode == "stock" else [os.environ["KEPUB_NATIVE"], "ebook-convert"]
        subprocess.run(
            [*cmd, src, dest, *CASES[case]],
            env=dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(w / "config"), CALIBRE_CACHE_DIRECTORY=str(w / "cache")),
            capture_output=True,
            timeout=100,
            check=True,
        )
        with ZipFile(dest) as z:
            package = ET.fromstring(z.read("META-INF/container.xml")).find(".//{*}rootfile").get("full-path")
            opf = ET.fromstring(z.read(package))
            assert opf.get("version", "").startswith("3"), "KEPUB output version"
            items = opf.findall(".//{*}manifest/{*}item")
            assert any("cover-image" in i.get("properties", "").split() for i in items), "designated cover missing"
            assert any(i.get("href", "").endswith("kobo.js") for i in items), "Kobo JS missing"
            for name in z.namelist():
                if not name.lower().endswith((".xhtml", ".html")):
                    continue
                doc = ET.fromstring(z.read(name))
                spans = [e for e in doc.iter() if e.get("class") == "koboSpan"]
                if not any("One ship" in (e.text or "") for e in spans):
                    continue
                paragraph = next(p for p in doc.iter() if p.tag.endswith("}p") and "One ship" in "".join(p.itertext()))
                assert " ".join("".join(paragraph.itertext()).split()) == TEXT
                assert len({s.get("id") for s in spans}) == len(spans)
                s = next(s for s in spans if "One ship" in (s.text or ""))
                css = next((x.text or "" for x in doc.iter() if x.get("id") == "kepubify-extra-css"), "")
                css = re.sub(r"/\*.*?\*/", "", css, flags=re.S)
                props = sorted((name.strip(), " ".join(v.split())) for name, v in re.findall(r"([\w-]+)\s*:\s*([^;{}]+);", css))
                if case == "image-bounds":
                    sizes = [struct.unpack(">II", z.read(f)[16:24]) for f in z.namelist() if f.lower().endswith(".png") and "cover" not in f]
                    assert sizes and all(w <= 100 and h <= 100 for w, h in sizes), sizes
                print(json.dumps(dict(inside=s.text.rstrip() != s.text, tail=bool(s.tail and s.tail[0].isspace()), css=props, version=3, cover=True)))
                return
        raise AssertionError("Missing Kobo-marked story")


if __name__ == "__main__":
    if sys.argv[1:2] in (["stock"], ["native"]):
        run(sys.argv[1], sys.argv[2])
    else:
        p = argparse.ArgumentParser(description=__doc__)
        for n in ("stock", "native", "tool"):
            p.add_argument(n, type=Path)
        a = p.parse_args()
        env = dict(os.environ, KEPUB_STOCK=str(a.stock.resolve()), KEPUB_NATIVE=str(a.native.resolve()))
        this = [sys.executable, str(Path(__file__).resolve())]
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            inputs = root / "inputs.jsonl"
            inputs.write_text("".join(json.dumps(dict(name=k, args=[k])) + "\n" for k in CASES))
            subprocess.run([a.tool, "app", "record", root, "--inputs", inputs, "--no-traps", "--timeout", "120", "--", *this, "stock"], env=env, check=True)
            for name in CASES:
                path = root / "rust/app-cases" / (name + ".stdout")
                assert json.loads(path.read_text())["cover"] is True, name
            result = subprocess.run([a.tool, "app", "replay", root, "--build", shlex.join([*this, "native"]), "--timeout", "120"], env=env)
            if result.returncode:
                print((root / "rust/app-cases/replay-report.md").read_text())
                result.check_returncode()
