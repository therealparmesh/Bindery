"""Compare language tags written into publisher EPUB and KEPUB files with calibre 9.20."""

from pathlib import Path
import os
import subprocess
import sys
import tempfile
from xml.etree import ElementTree as ET
from zipfile import ZipFile


def written(command, path, languages, env):
    result = subprocess.run([*command, path, "--language", languages], env=env, check=True, capture_output=True)
    assert b"Failed to set metadata" not in result.stderr and b"Traceback" not in result.stderr, result.stderr
    with ZipFile(path) as z:
        assert z.read("chapter.xhtml") == b"<html><body>Keep the chapter.</body></html>"
        return [e.text for e in ET.fromstring(z.read("package.opf")).findall(".//{*}language")]


def main(stock, native):
    cases = [
        (["en-GB", "fr-CA"], "eng"),
        (["de-AT", "fr-CA"], "deu-DE"),
        (["sr-Latn-RS"], "sr-Cyrl-SRB"),
        (["fr"], "grc"),
        (["en-AU", "en-US"], "eng"),
        (["fr-CA"], "fra"),
    ]
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(root / "cfg"), CALIBRE_CACHE_DIRECTORY=str(root / "cache"))
        for ext in ("epub", "kepub"):
            for version in ("2.0", "3.0"):
                for n, (before, request) in enumerate(cases):
                    paths = [root / f"{n}-{name}.{ext}" for name in ("stock", "native")]
                    for p in paths:
                        with ZipFile(p, "w") as z:
                            z.writestr("mimetype", "application/epub+zip")
                            z.writestr(
                                "META-INF/container.xml",
                                '<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="package.opf" media-type="application/oebps-package+xml"/></rootfiles></container>',
                            )
                            tags = "".join(f"<dc:language>{code}</dc:language>" for code in before)
                            z.writestr(
                                "package.opf",
                                f'<package version="{version}" unique-identifier="uid" xmlns="http://www.idpf.org/2007/opf" xmlns:dc="http://purl.org/dc/elements/1.1/"><metadata><dc:identifier id="uid">book</dc:identifier><dc:title>Atlas</dc:title><dc:creator>A. Reader</dc:creator>{tags}</metadata><manifest><item id="ch" href="chapter.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="ch"/></spine></package>',
                            )
                            z.writestr("chapter.xhtml", b"<html><body>Keep the chapter.</body></html>")
                    expected = written([stock / "ebook-meta"], paths[0], request, env)
                    got = written([native, "ebook-meta"], paths[1], request, env)
                    assert got == expected, (ext, version, before, request, expected, got)
        print(f"{len(cases) * 4} EPUB and KEPUB metadata language comparisons passed.")


if __name__ == "__main__":
    main(*(Path(p).resolve() for p in sys.argv[1:]))
