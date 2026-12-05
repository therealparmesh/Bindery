"""Record and replay Calibre 9.20 OEB conversion pipeline transforms with rust-anything."""

import argparse
import base64
import io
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

# Tiny valid 1x1 red PNG for DataURL & comic fixtures.
PNG_1X1 = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=="
)
PNG_1X1_B64 = base64.b64encode(PNG_1X1).decode("ascii")

CASES = [
    # 12 exact unit-level Calibre 9.20 transform algorithm cases
    "unit-key-mapper-default",
    "unit-key-mapper-custom",
    "unit-scale-mapper",
    "unit-html-attr-color",
    "unit-unsmarten-text",
    "unit-filter-css-expand",
    "unit-linearize-tables",
    "unit-remove-adobe-margins",
    "unit-remove-fake-margins",
    "unit-data-url-extract",
    "unit-remove-first-image",
    "unit-search-replace",
    # 16 end-to-end conversion pipeline cases across EPUB, KEPUB, AZW3, MOBI, DOCX, PDF, CBZ
    "e2e-epub-default-flatcss",
    "e2e-epub-filter-css",
    "e2e-epub-extra-css",
    "e2e-epub-remove-spacing",
    "e2e-epub-blank-line",
    "e2e-epub-justify-left",
    "e2e-epub-linearize-tables",
    "e2e-epub-unsmarten",
    "e2e-epub-jacket",
    "e2e-epub-data-url",
    "e2e-epub-search-replace",
    "e2e-epub-to-kepub",
    "e2e-epub-to-azw3",
    "e2e-epub-to-mobi",
    "e2e-epub-to-docx",
    "e2e-cbz-comic",
]


def make_styled_epub(path: Path, *, include_table=False, include_data_url=False, smart_quotes=False):
    body_extra = ""
    if include_table:
        body_extra += (
            '<table border="1" cellpadding="4" align="center">'
            '<caption>Ledger</caption>'
            '<thead><tr><th width="50%">Port</th><th>Signal</th></tr></thead>'
            '<tbody><tr><td valign="top" colspan="1">Brest</td><td>Two lights</td></tr></tbody>'
            '</table>'
        )
    if include_data_url:
        body_extra += f'<p><img src="data:image/png;base64,{PNG_1X1_B64}" alt="dot"/></p>'
    quote_block = (
        '<p>“Good morning,” she said—wait… isn’t it ‘dawn’?</p>'
        '<pre>“Keep smart quotes inside pre—ok…”</pre>'
        if smart_quotes
        else '<p class="lead">A brass lantern glowed on the harbour pier.</p>'
    )
    with ZipFile(path, "w") as z:
        z.writestr("mimetype", "application/epub+zip")
        z.writestr(
            "META-INF/container.xml",
            '<?xml version="1.0" encoding="utf-8"?>'
            '<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">'
            '<rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>'
            '</container>',
        )
        z.writestr(
            "OEBPS/content.opf",
            '<?xml version="1.0" encoding="utf-8"?>'
            '<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">'
            '<metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">'
            '<dc:identifier id="uid">urn:uuid:11111111-2222-3333-4444-555555555555</dc:identifier>'
            '<dc:title>Harbour Lantern</dc:title>'
            '<dc:creator opf:role="aut">Ada Lovelace</dc:creator>'
            '<dc:publisher>Coastal Press</dc:publisher>'
            '<dc:language>eng</dc:language>'
            '<dc:subject>Maritime</dc:subject>'
            '<dc:description>Notes from the northern harbour.</dc:description>'
            '<meta name="calibre:series" content="Beacon Chronicles"/>'
            '<meta name="calibre:series_index" content="2"/>'
            '</metadata>'
            '<manifest>'
            '<item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>'
            '<item id="css" href="style.css" media-type="text/css"/>'
            '<item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>'
            '</manifest>'
            '<spine toc="ncx"><itemref idref="ch1"/></spine>'
            '</package>',
        )
        z.writestr(
            "OEBPS/toc.ncx",
            '<?xml version="1.0" encoding="utf-8"?>'
            '<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">'
            '<head><meta name="dtb:uid" content="urn:uuid:11111111-2222-3333-4444-555555555555"/></head>'
            '<docTitle><text>Harbour Lantern</text></docTitle>'
            '<navMap><navPoint id="n1" playOrder="1"><navLabel><text>Chapter One</text></navLabel><content src="ch1.xhtml"/></navPoint></navMap>'
            '</ncx>',
        )
        z.writestr(
            "OEBPS/style.css",
            'body { font-family: Georgia, serif; color: #112233; margin-top: 10pt; margin-bottom: 10pt; }\n'
            'p.lead { font-size: 14pt; color: #224466; margin-top: 12pt; margin-bottom: 12pt; }\n'
            'p.centered { text-align: center; margin-top: 6pt; margin-bottom: 6pt; }\n',
        )
        z.writestr(
            "OEBPS/ch1.xhtml",
            '<?xml version="1.0" encoding="utf-8"?>'
            '<html xmlns="http://www.w3.org/1999/xhtml"><head>'
            '<title>Chapter One</title>'
            '<link rel="stylesheet" type="text/css" href="style.css"/>'
            '</head><body>'
            '<h1 align="center">Chapter One</h1>'
            f'{quote_block}'
            '<p class="centered">Centered epigraph</p>'
            '<p><font color="ff00aa" size="+1">Highlighted signal</font> near the old dock.</p>'
            f'{body_extra}'
            '</body></html>',
        )
    return path


def make_cbz(path: Path):
    with ZipFile(path, "w") as z:
        z.writestr("page_02.png", PNG_1X1)
        z.writestr("page_01.png", PNG_1X1)
        z.writestr("page_03.png", PNG_1X1)
    return path


def norm_color(val: str) -> str:
    v = val.strip().lower()
    if len(v) == 4 and v.startswith("#") and all(c in "0123456789abcdef" for c in v[1:]):
        return "#" + "".join(c * 2 for c in v[1:])
    return v


def expand_margin_shorthand(decls: dict[str, str]) -> dict[str, str]:
    out = dict(decls)
    if "margin" in out:
        parts = out["margin"].split()
        if len(parts) == 1:
            t = r = b = l = parts[0]
        elif len(parts) == 2:
            t = b = parts[0]
            r = l = parts[1]
        elif len(parts) == 3:
            t, r, b, l = parts[0], parts[1], parts[2], parts[1]
        elif len(parts) >= 4:
            t, r, b, l = parts[0], parts[1], parts[2], parts[3]
        else:
            t = r = b = l = ""
        if t:
            out.setdefault("margin-top", t)
            out.setdefault("margin-right", r)
            out.setdefault("margin-bottom", b)
            out.setdefault("margin-left", l)
    if "color" in out:
        out["color"] = norm_color(out["color"])
    return out


def parse_css_properties(css_text: str) -> dict[str, dict[str, str]]:
    """Parse flat CSS rules into {selector: {prop: val}} for structural comparison."""
    cleaned = re.sub(r"/\*.*?\*/", "", css_text, flags=re.S)
    rules: dict[str, dict[str, str]] = {}
    for m in re.finditer(r"([^{}@]+)\{([^{}]+)\}", cleaned):
        sel = " ".join(m.group(1).split())
        decls: dict[str, str] = {}
        for part in m.group(2).split(";"):
            if ":" in part:
                k, v = part.split(":", 1)
                k = k.strip().lower()
                v = " ".join(v.split())
                if k:
                    decls[k] = v
        if decls:
            rules.setdefault(sel, {}).update(expand_margin_shorthand(decls))
    return rules


def inspect_epub(path: Path) -> dict:
    with ZipFile(path) as z:
        names = set(z.namelist())
        container = ET.fromstring(z.read("META-INF/container.xml"))
        opf_path = None
        for el in container.iter():
            if el.tag.endswith("}rootfile") or el.tag == "rootfile":
                opf_path = el.attrib["full-path"]
                break
        assert opf_path is not None
        opf_dir = opf_path.rsplit("/", 1)[0] + "/" if "/" in opf_path else ""
        opf = ET.fromstring(z.read(opf_path))

        def rel(href: str) -> str:
            if href.startswith("/"):
                return href.lstrip("/")
            parts = (opf_dir + href).split("/")
            out = []
            for p in parts:
                if p in ("", "."):
                    continue
                if p == "..":
                    if out:
                        out.pop()
                else:
                    out.append(p)
            return "/".join(out)

        manifest = {}
        css_all = {}
        images = []
        for item in opf.iter():
            if item.tag.endswith("}item") or item.tag == "item":
                iid = item.attrib.get("id", "")
                href = item.attrib.get("href", "")
                mt = item.attrib.get("media-type", "")
                full = rel(href)
                manifest[iid] = (full, mt)
                if mt == "text/css" and full in names:
                    css_all.update(parse_css_properties(z.read(full).decode("utf-8", "replace")))
                if mt.startswith("image/") and full in names:
                    images.append((mt, len(z.read(full))))

        spine_items = []
        for itemref in opf.iter():
            if itemref.tag.endswith("}itemref") or itemref.tag == "itemref":
                idref = itemref.attrib.get("idref", "")
                if idref in manifest:
                    spine_items.append(manifest[idref][0])

        texts = []
        pre_texts = []
        has_table_tags = False
        has_data_uri = False
        has_jacket_meta = False
        has_kobo_spans = False
        has_font_tag = False
        has_align_attr = False
        class_props = set()
        for sp in spine_items:
            if sp not in names:
                continue
            raw = z.read(sp).decode("utf-8", "replace")
            if "data:image/" in raw:
                has_data_uri = True
            root = ET.fromstring(raw.encode("utf-8"))
            for el in root.iter():
                local = el.tag.rsplit("}", 1)[-1].lower()
                if local in ("table", "tr", "td", "th", "thead", "tbody", "tfoot", "caption"):
                    has_table_tags = True
                if local == "font":
                    has_font_tag = True
                if "align" in el.attrib:
                    has_align_attr = True
                if local == "meta" and el.attrib.get("name") == "calibre-content" and el.attrib.get("content") == "jacket":
                    has_jacket_meta = True
                if local == "span" and "koboSpan" in el.attrib.get("class", "").split():
                    has_kobo_spans = True
                if local == "pre":
                    pre_texts.append("".join(el.itertext()))
                if "class" in el.attrib:
                    for cls in el.attrib["class"].split():
                        for sel, decls in css_all.items():
                            if sel == f".{cls}" or sel.endswith(f".{cls}"):
                                for k, v in decls.items():
                                    class_props.add((local, k, v))
            body = None
            for el in root.iter():
                if el.tag.rsplit("}", 1)[-1].lower() == "body":
                    body = el
                    break
            if body is not None:
                t = " ".join("".join(body.itertext()).split())
                if t:
                    texts.append(t)

        all_css_props = {}
        for sel, decls in css_all.items():
            for k, v in decls.items():
                all_css_props.setdefault(k, set()).add(v)

        return {
            "spine_count": len(spine_items),
            "texts": texts,
            "pre_texts": pre_texts,
            "has_table_tags": has_table_tags,
            "has_data_uri": has_data_uri,
            "has_jacket_meta": has_jacket_meta,
            "has_kobo_spans": has_kobo_spans,
            "has_font_tag": has_font_tag,
            "has_align_attr": has_align_attr,
            "image_count": len(images),
            "image_mimes": sorted(m for m, _ in images),
            "css_props": {k: sorted(v) for k, v in sorted(all_css_props.items())},
            "tag_props": sorted([list(x) for x in class_props]),
        }


STOCK_UNIT_SCRIPT = r"""
import base64, json, sys
from lxml import etree
from calibre.ebooks.oeb.transforms.flatcss import KeyMapper, ScaleMapper, html_attribute_color
from calibre.utils.unsmarten import unsmarten_text
from calibre.ebooks.oeb.normalize_css import normalize_filter_css
from calibre.ebooks.oeb.transforms.linearize_tables import LinearizeTables
from calibre.ebooks.oeb.transforms.page_margin import RemoveAdobeMargins, RemoveFakeMargins
from calibre.ebooks.oeb.transforms.data_url import DataURL
from calibre.ebooks.oeb.transforms.jacket import RemoveFirstImage
from calibre.ebooks.conversion.search_replace import compile_regular_expression
from calibre.ebooks.oeb.base import OEBBook, XHTML_NS, CSS_MIME, XHTML
from calibre.utils.logging import Log
from kgcss import parse_stylesheet
from types import SimpleNamespace

case = sys.argv[1]
PNG = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=="
)
PNG_B64 = base64.b64encode(PNG).decode("ascii")

if case == "unit-key-mapper-default":
    km = KeyMapper(12.0, 12.0, [5, 7, 9, 12, 13.5, 17, 20, 22, 24])
    sizes = [0, 6, 8, 9, 10, 11.95, 12, 12.05, 14, 16, 18, 24, 36]
    out = {str(s): km[s] for s in sizes}
elif case == "unit-key-mapper-custom":
    km = KeyMapper(10.0, 14.0, [8, 10, 12, 14, 16, 20, 24])
    sizes = [6, 8, 10, 11, 12, 14, 16, 18, 22, 30]
    out = {str(s): km[s] for s in sizes}
elif case == "unit-scale-mapper":
    sm = ScaleMapper(10.0, 15.0)
    sizes = [8, 10, 12, 14.5, 20]
    out = {str(s): round(sm[s], 6) for s in sizes}
elif case == "unit-html-attr-color":
    inputs = ["ff00aa", "abc", "#123456", "red", "  00ff00 ", "notacolor", "12345", "rgb(1, 2, 3)", "", "FFFFFF"]
    out = {s: html_attribute_color(s) for s in inputs}
elif case == "unit-unsmarten-text":
    samples = [
        "“Hello,” she said—wait… isn’t it ‘dawn’?",
        "dash–en and —em and &#8211; &#8212; &ndash; &mdash; &hellip; &#8230;",
        "&ldquo;Q&rdquo; &bdquo;G&ldquo; &#8220;A&#8221; &#8222;B&#8243;",
        "&lsquo;a&rsquo; &prime; &#8216;b&#8217; &#8242; ′ ″ „",
        "Plain ASCII text 123!",
    ]
    out = [unsmarten_text(s) for s in samples]
elif case == "unit-filter-css-expand":
    groups = [
        ["font"], ["margin"], ["padding"], ["border"], ["border-top"],
        ["border-width"], ["list-style"], ["color", "margin"],
    ]
    out = {",".join(g): sorted(normalize_filter_css(g)) for g in groups}
elif case == "unit-linearize-tables":
    html = (
        '<html xmlns="http://www.w3.org/1999/xhtml"><body>'
        '<table id="t1" class="keep" border="1" cellpadding="2" cellspacing="3" align="center" width="100%" summary="s" frames="box" rules="all">'
        '<caption align="top">Cap</caption>'
        '<thead><tr valign="top"><th colspan="2" style="color:red">H1</th></tr></thead>'
        '<tbody><tr><td rowspan="2" height="20" font="x">CellA</td><td>CellB</td></tr></tbody>'
        '</table></body></html>'
    )
    root = etree.fromstring(html.encode("utf-8"))
    LinearizeTables().linearize(root)
    tags = []
    attrs = []
    for el in root.iter():
        local = el.tag.rsplit("}", 1)[-1]
        if local not in ("html", "body"):
            tags.append(local)
            attrs.append(sorted(el.attrib.items()))
    out = {"tags": tags, "attrs": attrs, "text": " ".join("".join(root.itertext()).split())}
elif case == "unit-remove-adobe-margins":
    log = Log()
    oeb = OEBBook(log, lambda x: x)
    xpgt = etree.fromstring(
        '<ade:template xmlns:ade="http://ns.adobe.com/2006/ade">'
        '<ade:page-master margin-left="1em" margin-right="1em" margin-top="2em" margin-bottom="2em" id="p1"/>'
        '</ade:template>'.encode("utf-8")
    )
    oeb.manifest.add("pt", "page-template.xpgt", "application/vnd.adobe-page-template+xml", data=xpgt)
    RemoveAdobeMargins()(oeb, log, SimpleNamespace())
    pm = xpgt[0]
    out = {"attrs": sorted(pm.attrib.items())}
elif case == "unit-remove-fake-margins":
    out = {}
    for label, count, neg_indent in [
        ("removed_30", 30, False),
        ("kept_neg_indent", 30, True),
        ("kept_below_25", 10, False),
    ]:
        log = Log()
        oeb = OEBBook(log, lambda x: x)
        css = ".p1 { margin-left: 2em; margin-right: 2em; }\n.p2 { margin-left: 2em; text-indent: -1em; }"
        sheet = parse_stylesheet(css)
        st = oeb.manifest.add("css", "stylesheet.css", CSS_MIME, data=sheet)
        oeb.manifest.main_stylesheet = st
        ps_list = []
        for i in range(count):
            cls = "p2" if (neg_indent and i == 0) else "p1"
            ps_list.append(f'<p class="{cls}">Line {i}</p>')
        ps = "".join(ps_list)
        doc = etree.fromstring(f'<html xmlns="http://www.w3.org/1999/xhtml"><body>{ps}</body></html>'.encode("utf-8"))
        item = oeb.manifest.add("c1", "c1.xhtml", "application/xhtml+xml", data=doc)
        oeb.spine.add(item)
        RemoveFakeMargins()(oeb, log, SimpleNamespace(remove_fake_margins=True))
        res = {}
        for r in sheet.rules:
            sel = r.selector_text.strip()
            res[sel] = {k: r.style[k] for k in r.style.keys()}
        out[label] = res
elif case == "unit-data-url-extract":
    log = Log()
    oeb = OEBBook(log, lambda x: x)
    doc = etree.fromstring(
        f'<html xmlns="http://www.w3.org/1999/xhtml"><body>'
        f'<img src="data:image/png;base64,{PNG_B64}"/>'
        f'<img src="data:image/png;base64,!!!invalid!!!"/>'
        f'</body></html>'.encode("utf-8")
    )
    item = oeb.manifest.add("c1", "c1.xhtml", "application/xhtml+xml", data=doc)
    oeb.spine.add(item)
    DataURL()(oeb, SimpleNamespace())
    srcs = [el.get("src") for el in doc.iter(XHTML("img"))]
    added = sorted((m.href, m.media_type, len(m.data)) for m in oeb.manifest.values() if m.media_type.startswith("image/"))
    out = {"srcs": srcs, "added": [list(a) for a in added]}
elif case == "unit-remove-first-image":
    out = {}
    for label, with_text in [("empty_removed", False), ("with_text_kept", True)]:
        log = Log()
        oeb = OEBBook(log, lambda x: x)
        oeb.manifest.add("img1", "cover.png", "image/png", data=PNG)
        extra = "<p>Keep me</p>" if with_text else ""
        doc = etree.fromstring(f'<html xmlns="http://www.w3.org/1999/xhtml"><body><img src="cover.png"/>{extra}</body></html>'.encode("utf-8"))
        doc2 = etree.fromstring('<html xmlns="http://www.w3.org/1999/xhtml"><body><p>Chapter 2</p></body></html>'.encode("utf-8"))
        i1 = oeb.manifest.add("c1", "c1.xhtml", "application/xhtml+xml", data=doc)
        i2 = oeb.manifest.add("c2", "c2.xhtml", "application/xhtml+xml", data=doc2)
        oeb.spine.add(i1)
        oeb.spine.add(i2)
        RemoveFirstImage()(oeb, SimpleNamespace(remove_first_image=True), None)
        out[label] = {
            "spine": [x.href for x in oeb.spine],
            "has_image": "cover.png" in oeb.manifest.hrefs,
        }
elif case == "unit-search-replace":
    pat = compile_regular_expression(r"^Page\s+\d+$")
    sample = "Intro\nPage 42\nBody café\nPAGE 7\nEnd"
    out = {
        "stripped": pat.sub("", sample),
        "tagged": compile_regular_expression(r"café").sub("harbour", sample),
    }
else:
    raise SystemExit(f"unknown unit case {case}")

print(json.dumps(out, sort_keys=True, ensure_ascii=True))
"""


def run_stock_case(stock_dir: Path, case: str, work: Path) -> dict:
    env = dict(
        os.environ,
        CALIBRE_CONFIG_DIRECTORY=str(work / "cfg"),
        CALIBRE_CACHE_DIRECTORY=str(work / "cache"),
    )
    env.pop("CALIBRE_DEVELOP_FROM", None)
    if case.startswith("unit-"):
        cp = subprocess.run(
            [stock_dir / "calibre-debug", "-c", STOCK_UNIT_SCRIPT, "--", case],
            env=env,
            check=True,
            stdout=subprocess.PIPE,
            text=True,
            timeout=60,
        )
        return json.loads(cp.stdout.splitlines()[-1])

    convert_bin = stock_dir / "ebook-convert"
    if case == "e2e-epub-default-flatcss":
        src = make_styled_epub(work / "in.epub")
        dst = work / "out.epub"
        subprocess.run([convert_bin, src, dst], env=env, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=90)
        info = inspect_epub(dst)
        return {
            "has_font_tag": info["has_font_tag"],
            "has_align_attr": info["has_align_attr"],
            "has_highlight_text": any("Highlighted signal" in t for t in info["texts"]),
            "has_lead_text": any("brass lantern" in t for t in info["texts"]),
            "has_color_ff00aa": any("#ff00aa" in v.lower() for v in info["css_props"].get("color", [])),
            "has_center_align": any("center" in v.lower() for v in info["css_props"].get("text-align", [])),
        }
    if case == "e2e-epub-filter-css":
        src = make_styled_epub(work / "in.epub")
        dst = work / "out.epub"
        subprocess.run(
            [convert_bin, src, dst, "--filter-css", "color,font-family,margin"],
            env=env, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=90,
        )
        info = inspect_epub(dst)
        return {
            "has_color_prop": "color" in info["css_props"],
            "has_font_family_prop": "font-family" in info["css_props"],
            "has_margin_top_prop": "margin-top" in info["css_props"],
            "has_lead_text": any("brass lantern" in t for t in info["texts"]),
        }
    if case == "e2e-epub-extra-css":
        src = make_styled_epub(work / "in.epub")
        dst = work / "out.epub"
        subprocess.run(
            [convert_bin, src, dst, "--extra-css", "p { letter-spacing: 0.05em; }"],
            env=env, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=90,
        )
        info = inspect_epub(dst)
        return {
            "has_letter_spacing": any("0.05em" in v for v in info["css_props"].get("letter-spacing", [])),
        }
    if case == "e2e-epub-remove-spacing":
        src = make_styled_epub(work / "in.epub")
        dst = work / "out.epub"
        subprocess.run(
            [convert_bin, src, dst, "--remove-paragraph-spacing", "--remove-paragraph-spacing-indent-size", "1.8"],
            env=env, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=90,
        )
        info = inspect_epub(dst)
        return {
            "has_indent_1_8em": any("1.8em" in v for v in info["css_props"].get("text-indent", [])),
            "has_zero_p_margin": any(t == "p" and k == "margin-top" and v in ("0", "0pt") for t, k, v in info["tag_props"]),
        }
    if case == "e2e-epub-blank-line":
        src = make_styled_epub(work / "in.epub")
        dst = work / "out.epub"
        subprocess.run(
            [convert_bin, src, dst, "--insert-blank-line", "--insert-blank-line-size", "0.75"],
            env=env, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=90,
        )
        info = inspect_epub(dst)
        return {
            "has_0_75em_margin": any(
                t == "p" and k == "margin-top" and v.startswith("0.75") and v.endswith("em")
                for t, k, v in info["tag_props"]
            ),
        }
    if case == "e2e-epub-justify-left":
        src = make_styled_epub(work / "in.epub")
        dst = work / "out.epub"
        subprocess.run(
            [convert_bin, src, dst, "--change-justification", "left"],
            env=env, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=90,
        )
        info = inspect_epub(dst)
        return {
            "body_left_aligned": any(t == "body" and k == "text-align" and v == "left" for t, k, v in info["tag_props"]),
        }
    if case == "e2e-epub-linearize-tables":
        src = make_styled_epub(work / "in.epub", include_table=True)
        dst = work / "out.epub"
        subprocess.run(
            [convert_bin, src, dst, "--linearize-tables"],
            env=env, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=90,
        )
        info = inspect_epub(dst)
        joined = " ".join(info["texts"])
        return {
            "has_table_tags": info["has_table_tags"],
            "has_brest": "Brest" in joined,
            "has_two_lights": "Two lights" in joined,
            "has_ledger": "Ledger" in joined,
        }
    if case == "e2e-epub-unsmarten":
        src = make_styled_epub(work / "in.epub", smart_quotes=True)
        dst = work / "out.epub"
        subprocess.run(
            [convert_bin, src, dst, "--unsmarten-punctuation"],
            env=env, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=90,
        )
        info = inspect_epub(dst)
        joined = " ".join(info["texts"])
        pre = " ".join(info["pre_texts"])
        return {
            "body_unsmartened": '"Good morning," she said---wait... isn\'t it \'dawn\'?' in joined,
            "pre_preserved": "“Keep smart quotes inside pre—ok…”" in pre,
        }
    if case == "e2e-epub-jacket":
        src = make_styled_epub(work / "in.epub")
        dst = work / "out.epub"
        subprocess.run(
            [convert_bin, src, dst, "--insert-metadata"],
            env=env, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=90,
        )
        info = inspect_epub(dst)
        joined = " ".join(info["texts"])
        return {
            "has_jacket_meta": info["has_jacket_meta"],
            "has_comments": "Notes from the northern harbour." in joined,
            "has_series": "Beacon Chronicles" in joined,
            "has_tag": "Maritime" in joined,
        }
    if case == "e2e-epub-data-url":
        src = make_styled_epub(work / "in.epub", include_data_url=True)
        dst = work / "out.epub"
        subprocess.run([convert_bin, src, dst], env=env, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=90)
        info = inspect_epub(dst)
        return {
            "has_data_uri": info["has_data_uri"],
            "has_png_image": "image/png" in info["image_mimes"],
        }
    if case == "e2e-epub-search-replace":
        src = make_styled_epub(work / "in.epub")
        dst = work / "out.epub"
        subprocess.run(
            [convert_bin, src, dst, "--sr1-search", r"brass\s+lantern", "--sr1-replace", "silver beacon"],
            env=env, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=90,
        )
        info = inspect_epub(dst)
        joined = " ".join(info["texts"])
        return {
            "replaced": "silver beacon" in joined,
            "old_gone": "brass lantern" not in joined,
        }
    if case == "e2e-epub-to-kepub":
        src = make_styled_epub(work / "in.epub", smart_quotes=True)
        dst = work / "out.kepub"
        subprocess.run(
            [convert_bin, src, dst, "--unsmarten-punctuation", "--remove-paragraph-spacing"],
            env=env, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=90,
        )
        info = inspect_epub(dst)
        joined = " ".join(info["texts"])
        return {
            "has_kobo_spans": info["has_kobo_spans"],
            "body_unsmartened": '"Good morning,"' in joined,
            "has_zero_p_margin": any(t == "p" and k == "margin-top" and v in ("0", "0pt") for t, k, v in info["tag_props"]),
        }
    if case in ("e2e-epub-to-azw3", "e2e-epub-to-mobi"):
        ext = "azw3" if case.endswith("azw3") else "mobi"
        src = make_styled_epub(work / "in.epub", include_table=(ext == "azw3"), smart_quotes=True)
        dst = work / f"out.{ext}"
        flags = ["--unsmarten-punctuation"] + (["--linearize-tables"] if ext == "azw3" else [])
        subprocess.run([convert_bin, src, dst, *flags], env=env, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=90)
        txt = work / "readback.txt"
        subprocess.run([convert_bin, dst, txt], env=env, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=90)
        body = txt.read_text(encoding="utf-8", errors="replace")
        return {
            "unsmartened": '"Good morning,"' in body and "---wait..." in body,
            "has_chapter": "Chapter One" in body,
            "has_table_text": ("Brest" in body and "Two lights" in body) if ext == "azw3" else True,
        }
    if case == "e2e-epub-to-docx":
        src = make_styled_epub(work / "in.epub", smart_quotes=True)
        dst = work / "out.docx"
        subprocess.run(
            [convert_bin, src, dst, "--unsmarten-punctuation", "--sr1-search", "old dock", "--sr1-replace", "stone jetty"],
            env=env, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=90,
        )
        with ZipFile(dst) as z:
            doc_xml = z.read("word/document.xml").decode("utf-8", "replace")
        return {
            "unsmartened": "Good morning," in doc_xml and "---wait..." in doc_xml,
            "replaced": "stone jetty" in doc_xml and "old dock" not in doc_xml,
        }
    if case == "e2e-cbz-comic":
        cbz = make_cbz(work / "comic.cbz")
        cepub = work / "comic.epub"
        subprocess.run([convert_bin, cbz, cepub], env=env, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=90)
        cinfo = inspect_epub(cepub)
        return {
            "cbz_images_at_least_3": cinfo["image_count"] >= 3,
        }
    raise ValueError(f"unknown case {case}")


def run_native_case(fixture_bin: Path, stock_dir: Path, case: str, work: Path) -> dict:
    env = dict(
        os.environ,
        CALIBRE_CONFIG_DIRECTORY=str(work / "cfg"),
        CALIBRE_CACHE_DIRECTORY=str(work / "cache"),
    )
    env.pop("CALIBRE_DEVELOP_FROM", None)
    if case.startswith("unit-"):
        cp = subprocess.run([fixture_bin, case], env=env, check=True, stdout=subprocess.PIPE, text=True, timeout=60)
        return json.loads(cp.stdout.splitlines()[-1])

    def run_native(src: Path, dst: Path, opts: dict):
        opts_file = work / "opts.json"
        opts_file.write_text(json.dumps(opts), encoding="utf-8")
        subprocess.run([fixture_bin, "convert", src, dst, opts_file], env=env, check=True, timeout=90)

    convert_bin = stock_dir / "ebook-convert"
    if case == "e2e-epub-default-flatcss":
        src = make_styled_epub(work / "in.epub")
        dst = work / "out.epub"
        run_native(src, dst, {})
        info = inspect_epub(dst)
        return {
            "has_font_tag": info["has_font_tag"],
            "has_align_attr": info["has_align_attr"],
            "has_highlight_text": any("Highlighted signal" in t for t in info["texts"]),
            "has_lead_text": any("brass lantern" in t for t in info["texts"]),
            "has_color_ff00aa": any("#ff00aa" in v.lower() for v in info["css_props"].get("color", [])),
            "has_center_align": any("center" in v.lower() for v in info["css_props"].get("text-align", [])),
        }
    if case == "e2e-epub-filter-css":
        src = make_styled_epub(work / "in.epub")
        dst = work / "out.epub"
        run_native(src, dst, {"filter_css": "color,font-family,margin"})
        info = inspect_epub(dst)
        return {
            "has_color_prop": "color" in info["css_props"],
            "has_font_family_prop": "font-family" in info["css_props"],
            "has_margin_top_prop": "margin-top" in info["css_props"],
            "has_lead_text": any("brass lantern" in t for t in info["texts"]),
        }
    if case == "e2e-epub-extra-css":
        src = make_styled_epub(work / "in.epub")
        dst = work / "out.epub"
        run_native(src, dst, {"extra_css": "p { letter-spacing: 0.05em; }"})
        info = inspect_epub(dst)
        return {
            "has_letter_spacing": any("0.05em" in v for v in info["css_props"].get("letter-spacing", [])),
        }
    if case == "e2e-epub-remove-spacing":
        src = make_styled_epub(work / "in.epub")
        dst = work / "out.epub"
        run_native(src, dst, {"remove_paragraph_spacing": True, "remove_paragraph_spacing_indent_size": 1.8})
        info = inspect_epub(dst)
        return {
            "has_indent_1_8em": any("1.8em" in v for v in info["css_props"].get("text-indent", [])),
            "has_zero_p_margin": any(t == "p" and k == "margin-top" and v in ("0", "0pt") for t, k, v in info["tag_props"]),
        }
    if case == "e2e-epub-blank-line":
        src = make_styled_epub(work / "in.epub")
        dst = work / "out.epub"
        run_native(src, dst, {"insert_blank_line": True, "insert_blank_line_size": 0.75})
        info = inspect_epub(dst)
        return {
            "has_0_75em_margin": any(
                t == "p" and k == "margin-top" and v.startswith("0.75") and v.endswith("em")
                for t, k, v in info["tag_props"]
            ),
        }
    if case == "e2e-epub-justify-left":
        src = make_styled_epub(work / "in.epub")
        dst = work / "out.epub"
        run_native(src, dst, {"change_justification": "left"})
        info = inspect_epub(dst)
        return {
            "body_left_aligned": any(t == "body" and k == "text-align" and v == "left" for t, k, v in info["tag_props"]),
        }
    if case == "e2e-epub-linearize-tables":
        src = make_styled_epub(work / "in.epub", include_table=True)
        dst = work / "out.epub"
        run_native(src, dst, {"linearize_tables": True})
        info = inspect_epub(dst)
        joined = " ".join(info["texts"])
        return {
            "has_table_tags": info["has_table_tags"],
            "has_brest": "Brest" in joined,
            "has_two_lights": "Two lights" in joined,
            "has_ledger": "Ledger" in joined,
        }
    if case == "e2e-epub-unsmarten":
        src = make_styled_epub(work / "in.epub", smart_quotes=True)
        dst = work / "out.epub"
        run_native(src, dst, {"unsmarten_punctuation": True})
        info = inspect_epub(dst)
        joined = " ".join(info["texts"])
        pre = " ".join(info["pre_texts"])
        return {
            "body_unsmartened": '"Good morning," she said---wait... isn\'t it \'dawn\'?' in joined,
            "pre_preserved": "“Keep smart quotes inside pre—ok…”" in pre,
        }
    if case == "e2e-epub-jacket":
        src = make_styled_epub(work / "in.epub")
        dst = work / "out.epub"
        run_native(src, dst, {"insert_metadata": True})
        info = inspect_epub(dst)
        joined = " ".join(info["texts"])
        return {
            "has_jacket_meta": info["has_jacket_meta"],
            "has_comments": "Notes from the northern harbour." in joined,
            "has_series": "Beacon Chronicles" in joined,
            "has_tag": "Maritime" in joined,
        }
    if case == "e2e-epub-data-url":
        src = make_styled_epub(work / "in.epub", include_data_url=True)
        dst = work / "out.epub"
        run_native(src, dst, {})
        info = inspect_epub(dst)
        return {
            "has_data_uri": info["has_data_uri"],
            "has_png_image": "image/png" in info["image_mimes"],
        }
    if case == "e2e-epub-search-replace":
        src = make_styled_epub(work / "in.epub")
        dst = work / "out.epub"
        run_native(src, dst, {"search_replace": [[r"brass\s+lantern", "silver beacon"]]})
        info = inspect_epub(dst)
        joined = " ".join(info["texts"])
        return {
            "replaced": "silver beacon" in joined,
            "old_gone": "brass lantern" not in joined,
        }
    if case == "e2e-epub-to-kepub":
        src = make_styled_epub(work / "in.epub", smart_quotes=True)
        dst = work / "out.kepub"
        run_native(src, dst, {"unsmarten_punctuation": True, "remove_paragraph_spacing": True})
        info = inspect_epub(dst)
        joined = " ".join(info["texts"])
        return {
            "has_kobo_spans": info["has_kobo_spans"],
            "body_unsmartened": '"Good morning,"' in joined,
            "has_zero_p_margin": any(t == "p" and k == "margin-top" and v in ("0", "0pt") for t, k, v in info["tag_props"]),
        }
    if case in ("e2e-epub-to-azw3", "e2e-epub-to-mobi"):
        ext = "azw3" if case.endswith("azw3") else "mobi"
        src = make_styled_epub(work / "in.epub", include_table=(ext == "azw3"), smart_quotes=True)
        dst = work / f"out.{ext}"
        opts = {"unsmarten_punctuation": True}
        if ext == "azw3":
            opts["linearize_tables"] = True
        run_native(src, dst, opts)
        txt = work / "readback.txt"
        subprocess.run([convert_bin, dst, txt], env=env, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=90)
        body = txt.read_text(encoding="utf-8", errors="replace")
        return {
            "unsmartened": '"Good morning,"' in body and "---wait..." in body,
            "has_chapter": "Chapter One" in body,
            "has_table_text": ("Brest" in body and "Two lights" in body) if ext == "azw3" else True,
        }
    if case == "e2e-epub-to-docx":
        src = make_styled_epub(work / "in.epub", smart_quotes=True)
        dst = work / "out.docx"
        run_native(
            src,
            dst,
            {"unsmarten_punctuation": True, "search_replace": [["old dock", "stone jetty"]]},
        )
        with ZipFile(dst) as z:
            doc_xml = z.read("word/document.xml").decode("utf-8", "replace")
        return {
            "unsmartened": "Good morning," in doc_xml and "---wait..." in doc_xml,
            "replaced": "stone jetty" in doc_xml and "old dock" not in doc_xml,
        }
    if case == "e2e-cbz-comic":
        cbz = make_cbz(work / "comic.cbz")
        cepub = work / "comic.epub"
        run_native(cbz, cepub, {})
        cinfo = inspect_epub(cepub)
        return {
            "cbz_images_at_least_3": cinfo["image_count"] >= 3,
        }
    raise ValueError(f"unknown case {case}")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    sub = p.add_subparsers(dest="cmd", required=True)
    inv = sub.add_parser("invoke")
    inv.add_argument("mode", choices=("stock", "native"))
    inv.add_argument("case")
    run = sub.add_parser("compare")
    run.add_argument("--record-only", action="store_true")
    run.add_argument("--work-dir", type=Path)
    args = p.parse_args()

    stock_dir = Path(os.environ["CALIBRE_BIN_DIR"]).resolve()
    if args.cmd == "invoke":
        with tempfile.TemporaryDirectory() as td:
            if args.mode == "stock":
                res = run_stock_case(stock_dir, args.case, Path(td))
            else:
                res = run_native_case(Path(os.environ["OEB_FIXTURE_BIN"]).resolve(), stock_dir, args.case, Path(td))
        print(json.dumps(res, sort_keys=True, ensure_ascii=True, separators=(",", ":")))
        return

    tool = os.environ.get("RUST_ANYTHING", "rust-anything")
    script = Path(__file__).resolve()
    tmp_ctx = None if args.work_dir else tempfile.TemporaryDirectory()
    work = args.work_dir.resolve() if args.work_dir else Path(tmp_ctx.name)
    try:
        work.mkdir(parents=True, exist_ok=True)
        inputs = work / "inputs.jsonl"
        inputs.write_text("".join(json.dumps({"name": c, "args": [c]}) + "\n" for c in CASES), encoding="utf-8")
        subprocess.run(
            [tool, "app", "record", work, "--name", "oeb-conversion-pipeline", "--inputs", inputs, "--no-traps", "--",
             sys.executable, str(script), "invoke", "stock"],
            check=True,
        )
        if not args.record_only:
            subprocess.run(
                [tool, "app", "replay", work, "--build",
                 shlex.join([sys.executable, str(script), "invoke", "native"])],
                check=True,
            )
    finally:
        if tmp_ctx is not None:
            tmp_ctx.cleanup()


if __name__ == "__main__":
    main()
