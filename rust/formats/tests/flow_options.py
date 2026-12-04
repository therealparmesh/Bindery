"""Replay stock chapter cuts, cross-file links and extracted EPUB/KEPUB resources."""

from pathlib import Path
import subprocess, tempfile, sys, json, os
from xml.etree import ElementTree as ET
from zipfile import ZipFile
import posixpath, re, shlex
from urllib.parse import unquote, urlsplit


def run(mode, case):
    ext, kind = case.split("-")
    flags = (
        []
        if kind in {"default", "external", "html", "after", "extract"}
        else {
            "quiet": ["--dont-split-on-page-breaks"],
            "zero": ["--flow-size", "0", "--dont-split-on-page-breaks"],
            "small": ["--flow-size", "6", "--dont-split-on-page-breaks"],
            "smallwithcss": ["--flow-size", "6"],
            "twelve": ["--flow-size", "12", "--dont-split-on-page-breaks"],
            "twelvewithcss": ["--flow-size", "12"],
        }[kind]
    )
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        html = root / "Marker.html"
        contents = [
            '<html><head><title>The three lighthouse sections</title><style>.newpage {page-break-before:always}</style></head><body><p><a href="#row60">chart reference</a></p>'
        ]
        for i in range(72):
            step = ' class="newpage"' if i in (24, 48) else ""
            contents.append(
                f'<p id="row{i}"{step}>LANTERN{i:03} '
                + ("Look past the lighthouse and over the far horizon. " * 4)
                + "</p>"
            )
        text = "".join(contents) + "</body></html>"
        if kind == "external":
            text = (
                text.replace("<body>", '<body><section id="whole">')
                .replace("</body>", "</section></body>")
                .replace(
                    "<style>.newpage {page-break-before:always}</style>",
                    '<link rel="stylesheet" href="layout.css" type="text/css"/>',
                )
            )
        if kind == "after":
            text = text.replace("page-break-before", "page-break-after")
        html.write_text(text)
        if kind != "html":
            contents = html.read_text().replace(
                "<html>", '<html xmlns="http://www.w3.org/1999/xhtml">'
            )
            html = root / "Marker.epub"
            with ZipFile(html, "w") as z:
                z.writestr("mimetype", "application/epub+zip")
                z.writestr(
                    "META-INF/container.xml",
                    '<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="package.opf" media-type="application/oebps-package+xml"/></rootfiles></container>',
                )
                z.writestr(
                    "package.opf",
                    '<package version="2.0" unique-identifier="i" xmlns="http://www.idpf.org/2007/opf"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Marker book</dc:title><dc:creator>R. Shore</dc:creator><dc:language>en</dc:language><dc:identifier id="i">111</dc:identifier></metadata><manifest><item href="layout.css" id="css" media-type="text/css"/><item href="chapter.xhtml" id="ch" media-type="application/xhtml+xml"/><item href="toc.ncx" id="ncx" media-type="application/x-dtbncx+xml"/></manifest><spine toc="ncx"><itemref idref="ch"/></spine></package>',
                )
                z.writestr(
                    "toc.ncx",
                    '<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1"><navMap><navPoint id="c" playOrder="1"><navLabel><text>Chart</text></navLabel><content src="chapter.xhtml#row60"/></navPoint></navMap></ncx>',
                )
                z.writestr("chapter.xhtml", contents)
                z.writestr(
                    "layout.css",
                    "body > section p.newpage {page-break-before: always;}"
                    if kind == "external"
                    else "p {font-style:normal}",
                )
        output = root / ("output." + ext)
        env = dict(
            os.environ,
            CALIBRE_CONFIG_DIRECTORY=tmp + "/settings",
            CALIBRE_CACHE_DIRECTORY=tmp + "/cache",
        )
        cmd = (
            [Path(env["CALIBRE_BIN_DIR"]) / "ebook-convert"]
            if mode == "stock"
            else [env["CALIBRE_NATIVE_CLI"], "ebook-convert"]
        )
        original = html.read_bytes()
        if kind == "extract":
            folder = root / "unpacked"
            folder.mkdir()
            (folder / "stale").write_bytes(b"old")
            outside = root / "outside"
            outside.write_bytes(b"safe")
            if os.name == "nt":
                # A native junction works without Developer Mode or elevation.
                sibling = root / "sibling"
                sibling.mkdir()
                (sibling / "unchanged").write_bytes(b"safe")
                subprocess.run(
                    ["cmd.exe", "/d", "/c", "mklink", "/J", r"unpacked\linked", "sibling"],
                    cwd=root, check=True, capture_output=True,
                )
            else:
                (folder / "linked").symlink_to(outside)
            flags += ["--extract-to", folder]
        result = subprocess.run(
            [*cmd, html, output, *flags], env=env, capture_output=True
        )
        assert html.read_bytes() == original
        if kind == "small":
            assert (
                result.returncode != 0
                and b"split" in (result.stdout + result.stderr).lower()
            ), result.stderr[-500:]
            return {"cannot_split": True}
        assert result.returncode == 0, result.stderr[-500:]
        with ZipFile(output) as z:
            if kind == "extract":
                members = {n: z.read(n) for n in z.namelist() if not n.endswith("/")}
                actual = {
                    p.relative_to(folder).as_posix(): p.read_bytes()
                    for p in folder.rglob("*")
                    if p.is_file()
                }
                assert actual == members and outside.read_bytes() == b"safe"
                if os.name == "nt":
                    assert (sibling / "unchanged").read_bytes() == b"safe"
                assert any(
                    b"koboSpan" in data
                    for n, data in actual.items()
                    if n.endswith((".xhtml", ".html"))
                ) == (ext == "kepub")
            container = ET.fromstring(z.read("META-INF/container.xml"))
            opf_name = container.find(".//{*}rootfile").attrib["full-path"]
            opf = ET.fromstring(z.read(opf_name))
            manifest = {
                e.attrib["id"]: posixpath.normpath(
                    posixpath.join(
                        posixpath.dirname(opf_name), unquote(e.attrib["href"])
                    )
                )
                for e in opf.findall(".//{*}manifest/{*}item")
            }
            sets = []
            link_target = None
            for ref in opf.findall(".//{*}spine/{*}itemref"):
                path = manifest[ref.attrib["idref"]]
                doc = ET.fromstring(z.read(path))
                text = "".join(doc.itertext())
                matches = list(map(int, re.findall(r"LANTERN(\d+)", text)))
                if matches:
                    sets.append(matches)
                for e in doc.iter():
                    if e.tag.rsplit("}", 1)[-1] == "a" and "chart reference" in "".join(
                        e.itertext()
                    ):
                        dest = urlsplit(e.get("href", ""))
                        d = (
                            posixpath.normpath(
                                posixpath.join(
                                    posixpath.dirname(path), unquote(dest.path)
                                )
                            )
                            if dest.path
                            else path
                        )
                        target = ET.fromstring(z.read(d))
                        el = next(
                            x
                            for x in target.iter()
                            if x.attrib.get("id") == dest.fragment
                        )
                        link_target = "LANTERN060" in "".join(el.itertext())
            assert [i for s in sets for i in s] == list(range(72))
            assert link_target is True
            if kind != "html":
                for name in (n for n in z.namelist() if n.endswith(".ncx")):
                    for nav in ET.fromstring(z.read(name)).findall(".//{*}navPoint"):
                        if nav.findtext("{*}navLabel/{*}text") == "Chart":
                            url = urlsplit(nav.find("{*}content").attrib["src"])
                            path = posixpath.normpath(
                                posixpath.join(
                                    posixpath.dirname(name), unquote(url.path)
                                )
                            )
                            doc = ET.fromstring(z.read(path))
                            assert any(
                                x.get("id") == url.fragment
                                and "LANTERN060" in "".join(x.itertext())
                                for x in doc.iter()
                            )
            return {"parts": [[s[0], s[-1]] for s in sets], "link": link_target}


CASES = [
    fmt + "-" + kind
    for fmt in ("epub", "kepub")
    for kind in (
        "default",
        "quiet",
        "zero",
        "twelve",
        "twelvewithcss",
        "small",
        "external",
        "after",
        "html",
        "extract",
    )
]


def replay():
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        cases = root / "cases.jsonl"
        cases.write_text(
            "".join(json.dumps({"name": c, "args": [c]}) + "\n" for c in CASES)
        )
        tool = os.environ.get("RUST_ANYTHING", "rust-anything")
        cli = [sys.executable, str(Path(__file__).resolve())]
        subprocess.run(
            [
                tool,
                "app",
                "record",
                root,
                "--inputs",
                cases,
                "--no-traps",
                "--timeout",
                "120",
                "--",
                *cli,
                "stock",
            ],
            check=True,
        )
        for case in CASES:
            assert json.loads(
                (root / "rust/app-cases" / (case + ".stdout")).read_text()
            ), case
        result = subprocess.run(
            [
                tool,
                "app",
                "replay",
                root,
                "--build",
                shlex.join([*cli, "native"]),
                "--timeout",
                "120",
            ]
        )
        if result.returncode:
            print((root / "rust/app-cases/replay-report.md").read_text())
            result.check_returncode()


if __name__ == "__main__":
    if len(sys.argv) == 3:
        print(json.dumps(run(sys.argv[1], sys.argv[2]), sort_keys=True))
    else:
        replay()
