"""Exercise saved Kobo conversion settings through stock calibre and Rune's desktop."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sqlite3
import tempfile
from zipfile import ZipFile


def verify(stock, gui, cli, legacy=False):
    with tempfile.TemporaryDirectory() as tmp:
        w = Path(tmp)
        lib = w / "Library"
        env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(w / "config"), CALIBRE_CACHE_DIRECTORY=str(w / "cache"))

        def original(code):
            return subprocess.check_output(
                [stock, "-c", "from calibre.ebooks.conversion.config import save_defaults,load_defaults,GuiRecommendations\n" + code], env=env, text=True
            )

        original("save_defaults('kepub_output',GuiRecommendations({'kepub_hyphenation_min_chars':9,'flow_size':410}))")
        if legacy:
            original(
                "from calibre.ebooks.conversion.config import name_to_path\nfrom pathlib import Path\nr=load_defaults('kepub_output')\nr['extra']=['Unicode é', True, None]\nPath(name_to_path('kepub_output')).write_text(str(r),encoding='utf-8')"
            )
        subprocess.run([cli, "calibredb", "create", "--with-library", lib], env=env, check=True, capture_output=True)
        src = w / "Harbor.txt"
        src.write_text("One ship returned to the harbor. Two ships stayed at sea.")
        subprocess.run([cli, "calibredb", "add", src, "--with-library", lib], env=env, check=True, capture_output=True)

        def click(t, k):
            return dict(t=t, type="click", key=k)

        actions = [
            click(0.3, "book-1"),
            click(0.6, "convert-library"),
            click(0.9, "kepub-options"),
            click(1.3, "kepub-hyphen"),
            click(1.7, "kepub-justify"),
            click(2.1, "kepub-options-save"),
            click(2.8, "convert-kepub"),
        ]
        script = w / "ui.json"
        script.write_text(json.dumps(actions))
        tree = w / "tree.json"
        subprocess.run(
            [gui, "--library", lib, "--script", script, "--tree", tree, "--at", "19", "--size", "1200x1320", "--realtime", "--fps", "10"],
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
        )
        if legacy:
            assert saved["extra"] == ["Unicode é", True, None]
        with sqlite3.connect(lib / "metadata.db") as db:
            path, stem = db.execute("SELECT b.path,d.name FROM books b JOIN data d ON b.id=d.book WHERE d.format='KEPUB'").fetchone()
        with ZipFile(lib / path / (stem + ".kepub")) as z:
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
