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

from export_files import SETUP
from kepub_library import edition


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
