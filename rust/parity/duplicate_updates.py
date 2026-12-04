"""Compare stock calibre's duplicate update with the Rune Add books and recovery controls."""

import argparse
import io
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile
import weakref
from zipfile import ZipFile

CASES = (
    "update-selected",
    "keep-existing",
    "add-new-format",
    "separate-record",
    "skip",
    "fill-missing-cover",
    "preserve-existing-cover",
    "restore-replaced",
    "remove-and-restore",
    "auto-ignore",
    "auto-overwrite",
    "auto-new-record",
    "auto-new-format",
    "auto-different-language",
    "auto-different-author",
)
RUNNER = "import sys; p=sys.argv.pop(1); sys.argv[0]=p; exec(compile(open(p,'rb').read(),p,'exec',optimize=0),dict(__name__='__main__',__file__=p))"


def stock_action(operation, root, case):
    if not __debug__:
        raise RuntimeError("Run the stock fixture with assertions enabled")
    from calibre.db.legacy import LibraryDatabase
    from calibre.ebooks.metadata.book.base import Metadata
    from calibre.gui2.add import Adder
    from qt.core import QObject
    from PIL import Image

    lib = root / "Library"
    db = LibraryDatabase(str(lib))
    api = db.new_api
    auto = case.startswith("auto-")
    with_cover = "cover" in case or auto
    fmt = "EPUB" if with_cover else ("FMT2" if case == "add-new-format" else "FMT1")
    incoming = root / ("Édition." + fmt.lower())
    title = "Édition"

    def jpeg(color):
        buff = io.BytesIO()
        Image.new("RGB", (24, 28), color).save(buff, "JPEG")
        return buff.getvalue()

    def epub():
        with ZipFile(incoming, "w") as z:
            z.writestr("mimetype", "application/epub+zip")
            z.writestr(
                "META-INF/container.xml",
                '<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>',
            )
            z.writestr(
                "book.opf",
                '<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="ID"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Édition</dc:title><dc:creator>Incoming</dc:creator><dc:identifier id="ID">test:incoming</dc:identifier><dc:language>en</dc:language><meta name="cover" content="c"/></metadata><manifest><item id="c" href="cover.jpg" media-type="image/jpeg"/><item id="s" href="text.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="s"/></spine></package>',
            )
            z.writestr(
                "text.xhtml",
                '<html xmlns="http://www.w3.org/1999/xhtml"><body><p>Incoming edition</p></body></html>',
            )
            z.writestr("cover.jpg", jpeg("red"))

    try:
        if operation == "setup":
            if auto:
                from calibre.utils.config import prefs
                from calibre.gui2 import gprefs

                prefs["add_formats_to_existing"] = True
                gprefs["automerge"] = {"auto-overwrite": "overwrite", "auto-new-record": "new record"}.get(case, "ignore")
            for name in ("Author A", "Author B"):
                mi = Metadata(title.upper(), [name])
                if auto:
                    mi.title = "The [Édition]"
                    mi.authors = [name, "Incoming"] if case != "auto-different-author" else [name]
                    mi.languages = ["deu" if case == "auto-different-language" else "eng"]
                mi.tags = ["keep this tag"]
                mi.publisher = "Old publisher"
                id = api.create_book_entry(mi)
                api.add_format(id, "EPUB" if auto and case != "auto-new-format" else "FMT1", io.BytesIO(("original " + name).encode()), run_hooks=False)
                if case == "preserve-existing-cover":
                    api.set_cover({id: jpeg("blue")})
            if fmt == "EPUB":
                epub()
            else:
                incoming.write_bytes(b"incoming")
            return str(incoming)
        if operation == "update":
            mi = Metadata(title, ["Incoming" if fmt == "EPUB" else "Unknown"])
            if auto:
                from calibre.db.utils import find_identical_books
                from calibre.gui2 import gprefs

                adder = Adder.__new__(Adder)
                QObject.__init__(adder)
                adder.db, adder.ignore_opf, adder.report = api, False, []
                adder.dbref = weakref.ref(db)
                adder.added_book_ids, adder.merged_books, adder.merged_formats_added_to = set(), set(), set()
                adder.add_formats_to_existing = True
                adder.find_identical_books_data = api.data_for_find_identical_books()
                mi.languages = ["eng"]
                cover = root / "input.jpg"
                cover.write_bytes(jpeg("red"))
                ids = find_identical_books(mi, adder.find_identical_books_data)
                if ids:
                    adder.merge_books(mi, str(cover), [str(incoming)], ids)
                else:
                    adder.add_book(mi, str(cover), [str(incoming)])
                if adder.report:
                    raise RuntimeError(adder.report)
            elif case == "separate-record":
                new_id = api.create_book_entry(mi)
                api.add_format(new_id, fmt, str(incoming), run_hooks=False)
            elif case == "remove-and-restore":
                api.remove_formats({2: ("FMT1",)})
                api.move_format_from_trash(2, "FMT1")
            elif case != "skip":
                adder = Adder.__new__(Adder)
                QObject.__init__(adder)
                adder.db, adder.ignore_opf, adder.report = api, False, []
                adder.dbref = weakref.ref(db)
                adder.updated_book_ids, adder.merged_formats_added_to = set(), set()
                cover = root / "incoming-cover.jpg"
                if with_cover:
                    cover.write_bytes(jpeg("red"))
                adder.update_existing_book(
                    mi,
                    str(cover) if with_cover else None,
                    [str(incoming)],
                    2,
                    replace=case != "keep-existing",
                )
                if adder.report:
                    raise RuntimeError(adder.report)
                if case == "restore-replaced":
                    api.move_format_from_trash(2, "FMT1")
            return True

        def content(v):
            return "incoming file" if v == incoming.read_bytes() else v.decode()

        records = []
        for id in sorted(api.all_book_ids()):
            cover = api.cover(id)
            if cover:
                pix = Image.open(io.BytesIO(cover)).convert("RGB").getpixel((4, 4))
                cover = "red" if pix[0] > 200 and pix[2] < 20 else "blue" if pix[2] > 200 and pix[0] < 20 else str(pix)
            records.append(
                dict(
                    id=id,
                    title=api.field_for("title", id),
                    authors=api.field_for("authors", id),
                    tags=api.field_for("tags", id),
                    publisher=api.field_for("publisher", id),
                    cover=cover or None,
                    formats={f: content(api.format(id, f)) for f in api.formats(id)},
                )
            )
        _, trash = api.list_trash_entries()
        return {
            "books": records,
            "trash": {str(e.book_id): {f: content(Path(api.backend.path_for_trash_format(e.book_id, f)).read_bytes()) for f in e.formats} for e in trash},
        }
    finally:
        db.close()


def case_result(mode, case):
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        lib = root / "Library"
        lib.mkdir()
        env = dict(
            os.environ,
            CALIBRE_CONFIG_DIRECTORY=str(root / "config"),
            CALIBRE_CACHE_DIRECTORY=str(root / "cache"),
            CALIBRE_IGNORE_CUSTOM_PLUGINS="1",
            CALIBRE_NO_LIVE_MODULES="1",
        )
        env.pop("CALIBRE_DEVELOP_FROM", None)

        def stock(op):
            result = subprocess.check_output(
                [
                    env["STOCK_DEBUG"],
                    "-c",
                    RUNNER,
                    Path(__file__).resolve(),
                    "stock",
                    op,
                    root,
                    case,
                ],
                env=env,
                text=True,
            )
            return json.loads(result.strip().splitlines()[-1])

        file = stock("setup")
        if mode == "original":
            stock("update")
        elif case == "remove-and-restore":
            for op in ("remove_format", "restore_format"):
                subprocess.run(
                    [env["RUNE_CLI"], "calibredb", op, "2", "FMT1", "--with-library", lib],
                    env=env,
                    check=True,
                    capture_output=True,
                )
        else:

            def click(t, key):
                return dict(t=t, type="click", key=key)

            events = [click(0.3, "add"), dict(t=0.6, type="file-dialog", path=file)]
            if case == "keep-existing":
                events.append(click(1.6, "duplicate-replace"))
            choice = {"skip": "duplicate-skip", "separate-record": "duplicate-new"}.get(case, "duplicate-update-2")
            if not case.startswith("auto-"):
                events.append(click(2.2, choice))
            if case == "restore-replaced":
                events.extend([click(3.2, "all-tools"), click(4.1, "restore-format-2-FMT1")])
            script = root / "script.json"
            tree = root / "tree.json"
            script.write_text(json.dumps(events))
            subprocess.run(
                [
                    env["RUNE_DESKTOP"],
                    "--library",
                    lib,
                    "--script",
                    script,
                    "--tree",
                    tree,
                    "--at",
                    "5.6",
                    "--realtime",
                    "--fps",
                    "10",
                ],
                env=env,
                check=True,
                capture_output=True,
                timeout=45,
            )
            layout = tree.read_text()
            expected = {
                "skip": "Skipped 1",
                "separate-record": "Added 1",
                "restore-replaced": "Restored FMT1",
                "auto-ignore": "Updated 2",
                "auto-overwrite": "Updated 2",
                "auto-new-record": "Added 1",
                "auto-new-format": "Updated 2",
                "auto-different-language": "Added 1",
                "auto-different-author": "Added 1",
            }.get(case, "Updated 1")
            if expected not in layout:
                raise AssertionError(f"{case}: {layout[-5000:]}")
        print(json.dumps(stock("read"), sort_keys=True, ensure_ascii=True))


if __name__ == "__main__":
    if sys.argv[1:2] == ["stock"]:
        print(json.dumps(stock_action(sys.argv[2], Path(sys.argv[3]), sys.argv[4])))
    elif sys.argv[1:2] in (["original"], ["native"]):
        case_result(sys.argv[1], sys.argv[2])
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("stock_debug", type=Path)
        parser.add_argument("cli", type=Path)
        parser.add_argument("desktop", type=Path)
        opts = parser.parse_args()
        env = dict(
            os.environ,
            STOCK_DEBUG=str(opts.stock_debug.resolve()),
            RUNE_CLI=str(opts.cli.resolve()),
            RUNE_DESKTOP=str(opts.desktop.resolve()),
        )
        tool = env.get("RUST_ANYTHING", "rust-anything")
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            inputs = root / "inputs.jsonl"
            inputs.write_text("".join(json.dumps(dict(name=n, args=[n])) + "\n" for n in CASES))
            cmd = [sys.executable, str(Path(__file__).resolve())]
            subprocess.run(
                [
                    tool,
                    "app",
                    "record",
                    root,
                    "--name",
                    "duplicate-updates",
                    "--inputs",
                    inputs,
                    "--no-traps",
                    "--",
                    *cmd,
                    "original",
                ],
                env=env,
                check=True,
            )
            subprocess.run(
                [tool, "app", "replay", root, "--build", shlex.join([*cmd, "native"])],
                env=env,
                check=True,
            )
