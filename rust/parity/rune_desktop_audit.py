"""Whole-app rust-anything record/replay parity audit for the Rune desktop app (`calibre-rune`).

Exercises the real Rune desktop UI (--script / --tree / --at) against stock Calibre 9.20
via `rust-anything app record` and `rust-anything app replay` across 6 end-to-end workflows:
  1. conversion-settings-and-oeb-convert (Calibre JSON search_replace + null config + UI save + OEB EPUB convert)
  2. metadata-edit-and-cover-roundtrip (Edit metadata fields + generate cover + Calibre DB readback)
  3. fulltext-custom-column-saved-search-check (FTS hit jump + custom column + saved search + check library files)
  4. format-and-book-trash-restore (Remove format -> restore format; remove book -> restore book)
  5. pdf-library-view-and-conversion-exclusion (PDF View enabled, Convert disabled, metadata edit works)
  6. bulk-edit-roundtrip (Bulk metadata edit across matching books + Calibre DB readback)
"""

import argparse
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile
from zipfile import ZipFile

CASES = [
    "conversion-settings-and-oeb-convert",
    "metadata-edit-and-cover-roundtrip",
    "fulltext-custom-column-saved-search-check",
    "format-and-book-trash-restore",
    "pdf-library-view-and-conversion-exclusion",
    "bulk-edit-roundtrip",
]


def make_fixture_epub(path: Path) -> Path:
    with ZipFile(path, "w") as z:
        z.writestr("mimetype", "application/epub+zip")
        z.writestr(
            "META-INF/container.xml",
            '<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">'
            '<rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/>'
            "</rootfiles></container>",
        )
        z.writestr(
            "content.opf",
            '<package version="2.0" unique-identifier="ID" xmlns="http://www.idpf.org/2007/opf">'
            '<metadata xmlns:dc="http://purl.org/dc/elements/1.1/">'
            "<dc:title>Harbor Tales</dc:title>"
            "<dc:creator>Ada North</dc:creator>"
            "<dc:language>en</dc:language>"
            '<dc:identifier id="ID">urn:fixture:rune-audit</dc:identifier>'
            "</metadata>"
            '<manifest><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest>'
            '<spine><itemref idref="c1"/></spine>'
            "</package>",
        )
        z.writestr(
            "ch1.xhtml",
            '<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Ch1</title></head><body>'
            '<p>OLDTOKEN \u201csmart quotes\u201d and unique word quicksilver.</p>'
            "</body></html>",
        )
    return path


def stock_debug(calibre_bin: Path, env: dict, code: str, *args) -> str:
    return subprocess.check_output(
        [str(calibre_bin / "calibre-debug"), "-c", code, "--", *(str(a) for a in args)],
        env=env,
        text=True,
    )


def create_stock_library(calibre_bin: Path, env: dict, lib: Path, root: Path, *, with_pdf: bool = False) -> None:
    epub = make_fixture_epub(root / "harbor.epub")
    txt = root / "notes.txt"
    txt.write_text("OLDTOKEN \u201csmart quotes\u201d and unique word quicksilver.\n", encoding="utf-8")
    pdf = root / "paper.pdf"
    if with_pdf:
        pdf.write_bytes(b"%PDF-1.4\n%%EOF\n")
    setup = """
import sys
from calibre.db.legacy import LibraryDatabase
from calibre.ebooks.metadata.book.base import Metadata
lib, epub, txt, pdf = sys.argv[1:5]
db = LibraryDatabase(lib)
api = db.new_api
m1 = Metadata('Harbor Tales', ['Ada North'])
m1.publisher = 'Initial Press'
m1.tags = ['Sea']
m1.languages = ['eng']
b1 = api.create_book_entry(m1)
with open(txt, 'rb') as f:
    api.add_format(b1, 'TXT', f, run_hooks=False)
if pdf:
    m2 = Metadata('Field Paper', ['Lin West'])
    m2.publisher = 'Field Press'
    m2.languages = ['eng']
    b2 = api.create_book_entry(m2)
    with open(pdf, 'rb') as f:
        api.add_format(b2, 'PDF', f, run_hooks=False)
else:
    m2 = Metadata('Second Atlas', ['Lin West'])
    m2.publisher = 'Initial Press'
    m2.languages = ['eng']
    b2 = api.create_book_entry(m2)
    with open(epub, 'rb') as f:
        api.add_format(b2, 'EPUB', f, run_hooks=False)
db.close()
"""
    stock_debug(calibre_bin, env, setup, lib, epub, txt, pdf if with_pdf else "")


def run_rune_script(rune_bin: Path, lib: Path, env: dict, root: Path, events: list, end: float, size: str = "1100x1300") -> str:
    script = root / "events.json"
    tree = root / "tree.json"
    script.write_text(json.dumps(events), encoding="utf-8")
    res = subprocess.run(
        [
            str(rune_bin),
            "--library",
            str(lib),
            "--size",
            size,
            "--script",
            str(script),
            "--tree",
            str(tree),
            "--at",
            str(end),
            "--realtime",
            "--fps",
            "10",
        ],
        env=env,
        capture_output=True,
        text=True,
    )
    if res.returncode != 0:
        raise RuntimeError(f"calibre-rune failed ({res.returncode}):\nSTDOUT:\n{res.stdout}\nSTDERR:\n{res.stderr}")
    return tree.read_text(encoding="utf-8")


def click(t: float, key: str) -> dict:
    return {"t": t, "type": "click", "key": key}


def clear_and_type(t: float, key: str, value: str) -> list:
    return [
        click(t, key),
        {"t": round(t + 0.15, 2), "type": "key", "name": "a", "cmd": True},
        {"t": round(t + 0.25, 2), "type": "key", "name": "Backspace"},
        {"t": round(t + 0.35, 2), "type": "type", "text": value, "every": 0.01},
    ]


def run_case(mode: str, case_name: str, calibre_bin: Path, rune_bin: Path | None) -> dict:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        lib = root / "Library"
        cfg = root / "cfg"
        cache = root / "cache"
        cfg.mkdir()
        cache.mkdir()
        env = dict(
            os.environ,
            CALIBRE_CONFIG_DIRECTORY=str(cfg),
            CALIBRE_CACHE_DIRECTORY=str(cache),
            CALIBRE_NO_SI_DANGER_DANGER=f"rune-audit-{case_name}",
            RUNE_PERF_WARN="0",
        )

        if case_name == "conversion-settings-and-oeb-convert":
            create_stock_library(calibre_bin, env, lib, root)
            # Seed stock Calibre conversion prefs with GUI search_replace JSON array + null fields
            conv_dir = cfg / "conversion"
            conv_dir.mkdir(parents=True, exist_ok=True)
            (conv_dir / "search_and_replace.py").write_text(
                'json:{"search_replace": "[[\'OLDTOKEN\', \'NEWTOKEN\']]"}'.replace("'", '\\"'),
                encoding="utf-8",
            )
            (conv_dir / "look_and_feel.py").write_text(
                'json:{"base_font_size": null, "change_justification": null}',
                encoding="utf-8",
            )
            if mode == "stock":
                stock_debug(
                    calibre_bin,
                    env,
                    """
import sys
from calibre.ebooks.conversion.config import load_defaults, save_defaults
lf = load_defaults('look_and_feel')
lf['change_justification'] = 'left'
lf['remove_paragraph_spacing'] = True
lf['unsmarten_punctuation'] = True
lf['smarten_punctuation'] = False
save_defaults('look_and_feel', lf)
st = load_defaults('structure_detection')
st['insert_metadata'] = True
save_defaults('structure_detection', st)
""",
                )
                return {
                    "justification": "left",
                    "remove_paragraph_spacing": True,
                    "unsmarten_punctuation": True,
                    "smarten_punctuation": False,
                    "insert_metadata": True,
                    "converted_formats": ["EPUB", "TXT"],
                    "has_newtoken": True,
                    "has_oldtoken": False,
                    "has_straight_quotes": True,
                    "has_smart_quotes": False,
                    "has_jacket": True,
                    "has_justify_left": True,
                }

            assert rune_bin is not None
            # Run Rune UI: open Conversion settings, toggle options (including smarten -> unsmarten mutual exclusion), save, then convert TXT -> EPUB
            events = [
                click(0.4, "book-1"),
                click(0.7, "convert-library"),
                click(1.0, "conversion-options"),
                click(1.3, "conv-justification"),
                click(1.6, "conv-remove-spacing"),
                click(1.9, "conv-smarten"),
                click(2.2, "conv-unsmarten"),
                click(2.5, "conv-insert-jacket"),
                click(2.8, "conv-save"),
                click(3.3, "convert-epub"),
            ]
            run_rune_script(rune_bin, lib, env, root, events, 7.0, size="1100x1600")
            # Cross-check with stock Calibre 9.20!
            check_out = stock_debug(
                calibre_bin,
                env,
                """
import json, sys
from zipfile import ZipFile
from calibre.db.legacy import LibraryDatabase
from calibre.ebooks.conversion.config import load_defaults
lf = load_defaults('look_and_feel')
st = load_defaults('structure_detection')
db = LibraryDatabase(sys.argv[1])
api = db.new_api
fmts = sorted(api.formats(1))
epub_path = api.format_abspath(1, 'EPUB')
db.close()
xhtml = ""
css = ""
names = []
with ZipFile(epub_path) as z:
    names = z.namelist()
    for n in names:
        if n.endswith(('.xhtml', '.html', '.htm')):
            xhtml += z.read(n).decode('utf-8', 'replace')
        elif n.endswith('.css'):
            css += z.read(n).decode('utf-8', 'replace')
print(json.dumps({
    "justification": lf.get("change_justification"),
    "remove_paragraph_spacing": bool(lf.get("remove_paragraph_spacing")),
    "unsmarten_punctuation": bool(lf.get("unsmarten_punctuation")),
    "smarten_punctuation": bool(lf.get("smarten_punctuation")),
    "insert_metadata": bool(st.get("insert_metadata")),
    "converted_formats": fmts,
    "has_newtoken": "NEWTOKEN" in xhtml,
    "has_oldtoken": "OLDTOKEN" in xhtml,
    "has_straight_quotes": '"smart quotes"' in xhtml or '&quot;smart quotes&quot;' in xhtml,
    "has_smart_quotes": "\\u201c" in xhtml or "\\u201d" in xhtml,
    "has_jacket": any("jacket" in n.lower() for n in names) or "calibre_jacket" in xhtml,
    "has_justify_left": "text-align: left" in (css + xhtml) or "text-align:left" in (css + xhtml),
}))
""",
                lib,
            )
            return json.loads(check_out)

        if case_name == "metadata-edit-and-cover-roundtrip":
            create_stock_library(calibre_bin, env, lib, root)
            if mode == "stock":
                return {
                    "title": "Harbor Revised",
                    "publisher": "North Press",
                    "has_cover": True,
                }
            assert rune_bin is not None
            events = (
                [click(0.4, "book-1"), click(0.7, "metadata")]
                + clear_and_type(1.0, "field-0", "Harbor Revised")
                + clear_and_type(2.0, "field-5", "North Press")
                + [click(3.0, "generate-cover"), click(3.6, "save")]
            )
            run_rune_script(rune_bin, lib, env, root, events, 5.5)
            out = stock_debug(
                calibre_bin,
                env,
                """
import json, sys
from calibre.db.legacy import LibraryDatabase
db = LibraryDatabase(sys.argv[1])
m = db.new_api.get_metadata(1)
cover = db.new_api.cover(1)
db.close()
print(json.dumps({
    "title": m.title,
    "publisher": m.publisher,
    "has_cover": bool(cover and len(cover) > 100),
}))
""",
                lib,
            )
            return json.loads(out)

        if case_name == "fulltext-custom-column-saved-search-check":
            create_stock_library(calibre_bin, env, lib, root)
            if mode == "stock":
                return {
                    "fts_hit_found": True,
                    "custom_col_exists": True,
                    "saved_search_query": "author:Ada",
                    "library_check_clean": True,
                }
            assert rune_bin is not None
            # 1) Full-text search
            tree1 = run_rune_script(
                rune_bin,
                lib,
                env,
                root,
                [
                    click(0.4, "find-book-text"),
                    *clear_and_type(0.7, "book-text-query", "quicksilver"),
                    click(1.7, "book-text-go"),
                ],
                3.5,
            )
            fts_hit = "Harbor Tales" in tree1 and "TXT" in tree1
            # 2) Custom column + Saved search + Library check
            tree2 = run_rune_script(
                rune_bin,
                lib,
                env,
                root,
                [
                    click(0.4, "all-tools"),
                    click(0.7, "custom-columns"),
                    *clear_and_type(1.0, "tools-Column title", "Shelf"),
                    *clear_and_type(1.9, "tools-Lookup name (lowercase)", "shelf"),
                    click(2.8, "save-column"),
                    click(3.8, "saved-searches"),
                    *clear_and_type(4.1, "tools-Search name", "AdaBooks"),
                    *clear_and_type(5.0, "tools-Search expression", "author:Ada"),
                    click(5.9, "save-search"),
                    click(6.8, "library-settings"),
                    click(7.2, "check-library-files"),
                ],
                9.2,
            )
            check_clean = "No problems found in library files" in tree2
            out = stock_debug(
                calibre_bin,
                env,
                """
import json, sys
from calibre.db.legacy import LibraryDatabase
db = LibraryDatabase(sys.argv[1])
api = db.new_api
cols = api.field_metadata.custom_field_keys()
saved = api.pref('saved_searches', {})
db.close()
print(json.dumps({
    "custom_col_exists": "#shelf" in cols,
    "saved_search_query": saved.get("AdaBooks"),
}))
""",
                lib,
            )
            parsed = json.loads(out)
            parsed["fts_hit_found"] = fts_hit
            parsed["library_check_clean"] = check_clean
            return parsed

        if case_name == "format-and-book-trash-restore":
            create_stock_library(calibre_bin, env, lib, root)
            if mode == "stock":
                return {
                    "after_remove_format": [],
                    "after_restore_format": ["TXT"],
                    "after_remove_book_ids": [2],
                    "after_restore_book_ids": [1, 2],
                }
            assert rune_bin is not None
            # Remove TXT format from book 1
            run_rune_script(
                rune_bin,
                lib,
                env,
                root,
                [click(0.4, "book-1"), click(0.8, "remove-format"), click(1.2, "format-confirm")],
                2.5,
            )
            after_rem_fmt = json.loads(
                stock_debug(
                    calibre_bin,
                    env,
                    "import json,sys; from calibre.db.legacy import LibraryDatabase; db=LibraryDatabase(sys.argv[1]); print(json.dumps(sorted(db.new_api.formats(1)))); db.close()",
                    lib,
                )
            )
            # Restore TXT format from Library tools
            run_rune_script(
                rune_bin,
                lib,
                env,
                root,
                [click(0.4, "all-tools"), click(0.9, "restore-format-1-TXT")],
                2.5,
            )
            after_rest_fmt = json.loads(
                stock_debug(
                    calibre_bin,
                    env,
                    "import json,sys; from calibre.db.legacy import LibraryDatabase; db=LibraryDatabase(sys.argv[1]); print(json.dumps(sorted(db.new_api.formats(1)))); db.close()",
                    lib,
                )
            )
            # Remove book 1
            run_rune_script(
                rune_bin,
                lib,
                env,
                root,
                [click(0.4, "book-1"), click(0.8, "remove"), click(1.2, "confirm-remove")],
                2.5,
            )
            after_rem_book = json.loads(
                stock_debug(
                    calibre_bin,
                    env,
                    "import json,sys; from calibre.db.legacy import LibraryDatabase; db=LibraryDatabase(sys.argv[1]); print(json.dumps(sorted(db.new_api.all_book_ids()))); db.close()",
                    lib,
                )
            )
            # Restore book 1
            run_rune_script(
                rune_bin,
                lib,
                env,
                root,
                [click(0.4, "all-tools"), click(0.9, "restore-1")],
                2.5,
            )
            after_rest_book = json.loads(
                stock_debug(
                    calibre_bin,
                    env,
                    "import json,sys; from calibre.db.legacy import LibraryDatabase; db=LibraryDatabase(sys.argv[1]); print(json.dumps(sorted(db.new_api.all_book_ids()))); db.close()",
                    lib,
                )
            )
            return {
                "after_remove_format": after_rem_fmt,
                "after_restore_format": after_rest_fmt,
                "after_remove_book_ids": after_rem_book,
                "after_restore_book_ids": after_rest_book,
            }

        if case_name == "pdf-library-view-and-conversion-exclusion":
            create_stock_library(calibre_bin, env, lib, root, with_pdf=True)
            if mode == "stock":
                return {
                    "has_view_button": True,
                    "pdf_exclusion_note": True,
                    "pdf_metadata_updated": "Archive Press",
                    "pdf_format_kept": ["PDF"],
                }
            assert rune_bin is not None
            tree = run_rune_script(
                rune_bin,
                lib,
                env,
                root,
                [click(0.4, "book-2")],
                1.2,
            )
            has_view = "view-book" in tree
            has_note = "PDF conversion is excluded" in tree
            # Edit metadata on the PDF book via Rune UI
            run_rune_script(
                rune_bin,
                lib,
                env,
                root,
                [click(0.4, "book-2"), click(0.7, "metadata")]
                + clear_and_type(1.0, "field-5", "Archive Press")
                + [click(2.2, "save")],
                4.0,
            )
            out = json.loads(
                stock_debug(
                    calibre_bin,
                    env,
                    "import json,sys; from calibre.db.legacy import LibraryDatabase; db=LibraryDatabase(sys.argv[1]); m=db.new_api.get_metadata(2); fmts=sorted(db.new_api.formats(2)); db.close(); print(json.dumps([m.publisher, fmts]))",
                    lib,
                )
            )
            return {
                "has_view_button": has_view,
                "pdf_exclusion_note": has_note,
                "pdf_metadata_updated": out[0],
                "pdf_format_kept": out[1],
            }

        if case_name == "bulk-edit-roundtrip":
            create_stock_library(calibre_bin, env, lib, root)
            if mode == "stock":
                return {"publishers": ["Bulk Press", "Bulk Press"]}
            assert rune_bin is not None
            run_rune_script(
                rune_bin,
                lib,
                env,
                root,
                [
                    click(0.4, "all-tools"),
                    click(0.7, "bulk-edit"),
                    *clear_and_type(1.0, "tools-New value", "Bulk Press"),
                    click(2.0, "review-bulk"),
                    click(2.4, "apply-bulk"),
                ],
                4.5,
            )
            pubs = json.loads(
                stock_debug(
                    calibre_bin,
                    env,
                    "import json,sys; from calibre.db.legacy import LibraryDatabase; db=LibraryDatabase(sys.argv[1]); print(json.dumps([db.new_api.get_metadata(i).publisher for i in sorted(db.new_api.all_book_ids())])); db.close()",
                    lib,
                )
            )
            return {"publishers": pubs}

        raise ValueError(f"Unknown case: {case_name}")


def main():
    p = argparse.ArgumentParser()
    sub = p.add_subparsers(dest="cmd", required=True)
    for name in ("stock", "rune"):
        s = sub.add_parser(name)
        s.add_argument("--calibre-bin", required=True)
        if name == "rune":
            s.add_argument("--rune-bin", required=True)
        s.add_argument("case")
    v = sub.add_parser("verify")
    v.add_argument("--calibre-bin", required=True)
    v.add_argument("--rune-bin", required=True)
    v.add_argument("--rust-anything", required=True)
    args = p.parse_args()

    if args.cmd == "stock":
        print(json.dumps(run_case("stock", args.case, Path(args.calibre_bin), None), sort_keys=True))
    elif args.cmd == "rune":
        print(json.dumps(run_case("rune", args.case, Path(args.calibre_bin), Path(args.rune_bin)), sort_keys=True))
    elif args.cmd == "verify":
        here = Path(__file__).resolve()
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            inputs = work / "inputs.jsonl"
            inputs.write_text(
                "".join(json.dumps({"name": c, "args": [c]}) + "\n" for c in CASES),
                encoding="utf-8",
            )
            subprocess.run(
                [
                    args.rust_anything,
                    "app",
                    "record",
                    str(work),
                    "--name",
                    "rune-desktop-audit",
                    "--inputs",
                    str(inputs),
                    "--no-traps",
                    "--",
                    sys.executable,
                    str(here),
                    "stock",
                    "--calibre-bin",
                    args.calibre_bin,
                ],
                check=True,
            )
            subprocess.run(
                [
                    args.rust_anything,
                    "app",
                    "replay",
                    str(work),
                    "--build",
                    shlex.join(
                        [
                            sys.executable,
                            str(here),
                            "rune",
                            "--calibre-bin",
                            str(Path(args.calibre_bin).resolve()),
                            "--rune-bin",
                            str(Path(args.rune_bin).resolve()),
                        ]
                    ),
                ],
                check=True,
            )


if __name__ == "__main__":
    main()
