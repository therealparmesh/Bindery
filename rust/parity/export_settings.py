"""Round-trip export preferences and metadata rules between stock calibre and the Rune desktop."""

import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
from xml.etree import ElementTree as ET
from zipfile import ZipFile

DC = "http://purl.org/dc/elements/1.1/"


def edition(path, label):
    with ZipFile(path, "w") as z:
        z.writestr("mimetype", "application/epub+zip")
        z.writestr(
            "META-INF/container.xml",
            '<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>',
        )
        z.writestr(
            "book.opf",
            f'<package version="2.0" unique-identifier="ID" xmlns="http://www.idpf.org/2007/opf"><metadata xmlns:dc="{DC}"><dc:title>Café! Lantern</dc:title><dc:creator>Jane Reader</dc:creator><dc:language>en</dc:language><dc:identifier id="ID">urn:fixture:kepub</dc:identifier></metadata><manifest><item id="c" href="text.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/></spine></package>',
        )
        z.writestr(
            "text.xhtml",
            f'<html xmlns="http://www.w3.org/1999/xhtml"><body><p><span class="koboSpan" id="kobo.1.1">{label}</span></p></body></html>',
        )
    return path

SETUP = """
import sys
from io import BytesIO
from calibre.db.legacy import LibraryDatabase
from calibre.ebooks.metadata.book.base import Metadata
from calibre.utils.img import Canvas
from calibre.utils.date import parse_date
db=LibraryDatabase(sys.argv[1]); a=db.new_api
a.create_custom_column('shelf','Shelf','text',False)
db.close(); db=LibraryDatabase(sys.argv[1]); a=db.new_api
m=Metadata('The Café: Ledger',['Ana García','Paper & Ink'])
m.languages=['eng','fra'];m.publisher='North/West';m.rating=8;m.series='The Archives';m.series_index=2.5
m.tags=['Tide','Books'];m.identifiers={'isbn':'9780156030304'};m.pubdate=parse_date('2001-03-17T12:00:00Z')
i=a.create_book_entry(m);a.set_field('#shelf',{i:'Shelf One'})
a.add_format(i,'TXT',BytesIO(b'Catalogue text.'),run_hooks=False)
with open(sys.argv[2],'rb') as f: a.add_format(i,'EPUB',f,run_hooks=False)
a.set_cover({i:Canvas(28,42,'#456789').export()});a.add_extra_files(i,{'data/personal.bin':BytesIO(b'extra data')})
j=a.create_book_entry(Metadata('Untitled Books',['A Writer']));a.add_format(j,'TXT',BytesIO(b'Other book.'),run_hooks=False)
a.dump_metadata(book_ids=(i,j));db.close()
"""


def check(stock, rune):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        lib = root / "Library"
        output = root / "saved"
        output.mkdir()
        env = dict(
            os.environ,
            CALIBRE_CONFIG_DIRECTORY=str(root / "cfg"),
            CALIBRE_CACHE_DIRECTORY=str(root / "cache"),
            CALIBRE_NO_SI_DANGER_DANGER="disposable-rune-settings-library",
        )

        def debug(code, *args):
            return subprocess.check_output([stock / "calibre-debug", "-c", code, "--", *args], env=env, text=True)

        debug(SETUP, lib, edition(root / "source.epub", "Preserve this chapter."))
        debug(
            "from calibre.library.save_to_disk import config;c=config();c.set('template',\"program: 'Shelf' & '/' & $id\");c.set('send_template','Old/{title}');c.set('formats','epub')"
        )

        def click(t, k):
            return dict(t=t, type="click", key=k)

        def run(events, end):
            script = root / "events.json"
            script.write_text(json.dumps(events))
            tree = root / "tree.json"
            subprocess.run(
                [rune, "--library", lib, "--size", "1000x1280", "--script", script, "--tree", tree, "--at", str(end), "--realtime", "--fps", "10"],
                env=env,
                capture_output=True,
                check=True,
            )
            return tree.read_text()

        settings = [click(0.5, "all-tools"), click(1, "export-settings")]
        tree = run(
            settings
            + [
                click(1.5, "export-flag-4"),
                click(1.8, "save-export-prefs"),
                click(2.1, "edit-rules"),
                click(2.5, "add-rule"),
                click(3, "rule-template-0"),
                dict(t=3.4, type="type", text="Reader - {title}", every=0.01),
                click(4.3, "save-rules"),
            ],
            5.1,
        )
        assert "Saved the metadata rules" in tree, tree[-3000:]
        prefs = json.loads(
            debug(
                "from calibre.library.save_to_disk import config;import json;c=config().parse();print(json.dumps([c.template,c.send_template,c.asciiize,c.formats]))"
            )
        )
        assert prefs == ["program: 'Shelf' & '/' & $id", "Old/{title}", True, "epub"], prefs
        db = sqlite3.connect(lib / "metadata.db")

        def rules():
            return json.loads(db.execute("SELECT val FROM preferences WHERE key='plugboards'").fetchone()[0])

        assert rules() == {"epub": {"save_to_disk": [["Reader - {title}", "title"]]}}, rules()
        run([click(0.5, "save-to-disk"), dict(t=1, type="file-dialog", path=str(output))], 3)
        with ZipFile(output / "Shelf/1.epub") as z:
            assert ET.fromstring(z.read("book.opf")).findtext(".//{*}title") == "Reader - The Café: Ledger"
        assert ET.parse(output / "Shelf/1.opf").findtext(".//{*}title") == "The Café: Ledger"
        run(settings + [click(1.5, "edit-rules"), click(2, "remove-rule-0"), click(2.6, "cancel-rules")], 3.2)
        assert rules()["epub"]["save_to_disk"]
        run(settings + [click(1.5, "edit-rules"), click(2, "remove-rule-0"), click(2.6, "save-rules")], 3.2)
        assert rules() == {}
        print("Stock preferences, Rune editing, saved ebook, original OPF and rule removal matched.")


if __name__ == "__main__":
    check(*(Path(p).resolve() for p in sys.argv[1:]))
