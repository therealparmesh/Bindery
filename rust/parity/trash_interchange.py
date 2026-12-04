"""Verify stock and native library trash in both directions with disposable books."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile


def verify(stock, cli):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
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

        def native(*args, ok=True):
            cp = subprocess.run(
                [cli, "calibredb", *args, "--with-library", lib],
                env=env,
                capture_output=True,
                timeout=40,
            )
            if (cp.returncode == 0) != ok:
                raise AssertionError((args, cp.returncode, cp.stderr))
            return cp.stdout

        def ref(code):
            args = [
                stock,
                "-c",
                "import sys; from calibre.db.legacy import LibraryDatabase; db=LibraryDatabase(sys.argv[1]); a=db.new_api\n" + code + "\ndb.close()",
                lib,
            ]
            return subprocess.check_output(args, env=env, timeout=45, text=True).strip()

        ref("""from calibre.ebooks.metadata.book.base import Metadata
from io import BytesIO
from calibre.utils.img import Canvas
a.create_custom_column('owned','Owned','bool',False)
a.create_custom_column('shelves','Shelves','text',True)
db.close(); db=LibraryDatabase(sys.argv[1]); a=db.new_api
m=Metadata('River Éditions',['Ana Torres','Li Li']);m.languages=['eng','fra'];m.publisher='River Press';m.rating=8;m.series='Tide';m.series_index=2.5;m.tags=['Ink','Coasts'];m.identifiers={'isbn':'9780156030304'}
i=a.create_book_entry(m);a.set_field('#owned',{i:True});a.set_field('#shelves',{i:['Blue','Gold']})
a.add_format(i,'TXT',BytesIO(b'Text file.'),run_hooks=False);a.add_format(i,'FMT2',BytesIO(b'Other format'),run_hooks=False)
a.set_cover({i:Canvas(32,46,'#456789').export()});a.add_extra_files(i,{'data/private.bin':BytesIO(b'extra data')})
a.dump_metadata(book_ids=(i,))""")

        def metadata():
            return json.loads(
                ref("""import json
m=a.get_metadata(1);print(json.dumps([m.uuid,m.title,m.authors,m.series,m.series_index,sorted(m.tags),m.identifiers,m.get('#owned'),sorted(m.get('#shelves')),m.languages,m.rating,m.publisher,sorted(a.formats(1)),str(m.timestamp)]))""")
            )

        def files():
            with sqlite3.connect(lib / "metadata.db") as db:
                path = db.execute("SELECT path FROM books WHERE id=1").fetchone()[0]
            return {
                str(p.relative_to(lib / path)): hashlib.sha256(p.read_bytes()).hexdigest()
                for p in (lib / path).rglob("*")
                if p.is_file() and p.name != "metadata.opf"
            }

        expected = metadata()
        original = files()

        def check():
            assert metadata() == expected and files() == original
            assert json.loads(native("trash")) == []

        ref("a.remove_books({1})")
        assert json.loads(native("trash")) == [1]
        native("restore", "1")
        check()
        native("remove", "1")
        ref("a.move_book_from_trash(1)")
        check()
        # If stock restores a native trash entry, then changes and re-removes
        # it, its new OPF must win over the old native SQLite snapshot.
        ref("a.set_field('title',{1:'Tide at Dawn'});a.dump_metadata(book_ids=(1,))")
        expected = metadata()
        original = files()
        ref("a.remove_books({1})")
        native("restore", "1")
        check()
        native("remove", "1")
        target = lib / ".caltrash/b/1/metadata.opf"
        previous = target.read_bytes()
        target.write_bytes(b"broken")
        native("restore", "1", ok=False)
        assert target.read_bytes() == b"broken"
        assert json.loads(native("list", "--for-machine")) == []
        target.write_bytes(previous)
        native("restore", "1")
        check()
        # Removing the last live use of a shared tag/author in stock can prune its
        # dictionary row while the native trash copy still exists.
        ref("""from calibre.ebooks.metadata.book.base import Metadata
m=a.get_metadata(1)
item=Metadata('Temporary extra copy',m.authors);item.tags=m.tags;item.series=m.series
second=a.create_book_entry(item);a.set_field('#shelves',{second:m.get('#shelves')})""")
        native("remove", "1")
        ref("a.remove_books({2}, permanent=True)")
        native("restore", "1")
        check()
        print(
            "Stock and native trash restored UUID, title, authors, series, tags, identifiers, timestamp, languages, rating, publisher, both custom fields, both formats, cover and extra file. Changed sidecars, damaged sidecars and pruned dictionary rows were handled."
        )


if __name__ == "__main__":
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("stock_debug", type=Path)
    args.add_argument("cli", type=Path)
    opts = args.parse_args()
    verify(opts.stock_debug.resolve(), opts.cli.resolve())
