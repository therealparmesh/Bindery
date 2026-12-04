"""Compare calibre's public database upgrades using schemas from tagged upstream releases."""

from pathlib import Path
import argparse
import hashlib
import json
import os
import shutil
import sqlite3
import subprocess
import tempfile
from zipfile import ZipFile
import uuid

# resources/metadata_sqlite.sql at each release tag or full commit in https://github.com/kovidgoyal/calibre
SCHEMAS = {
    "4fbc6e88d289d52c877aa65e00b5ecb86b5bed3b": "ae291c468eb3e2b76f076b2ca328f48d6e2eb28a67a153827b825a6e58a25ab8",
    "df3f850407dcdc62468ea6cb7f3c62da017ddc83": "3a6be696a0cf333ec95aa58bc304d9bcddcaf835ca18ba52a0d71a2b6b78662d",
    "007ad0e7c4bcd4038536c08e4ae36a74316aae1e": "a79016f6c74c896dc38031e1cd7e38192d47959c9f04088c8e0377651fe25439",
    "v2.0.0": "7db5782ff2ea9911ef748a04d4c7eb12630def60fe218b04f7a1bae67f5b0a23",
    "v3.48.0": "922eb71e309569c8fb2ff467ebfceaf2a64f96115ec296b02d6a74e8d27b98ac",
    "v5.44.0": "382ff69b1e78ca3243a7003da5871f28d13de730506284c4fb83357af751f7b7",
    "v7.26.0": "9abcc45ff79e33c082cdd5b4a85d71bb1cf5ca8353de566a441e8e820509c3f0",
    "v9.10.0": "51078b49bb966a21e9d1eb6ad20925650f0ef91b40a50c966f61cf81b6bb3cb7",
}
STOCK = """
from calibre.db.legacy import LibraryDatabase
import sys
db=LibraryDatabase(sys.argv[-1])
print(db.new_api.field_for('title',1))
db.close()
"""


def seed(root, schema):
    root.mkdir()
    payload = root / "Ada" / "Tide (1)"
    payload.mkdir(parents=True)
    (payload / "Tide - Ada.txt").write_text("Old library payload")
    with sqlite3.connect(root / "metadata.db") as db:
        db.create_function("uuid4", 0, lambda: str(uuid.UUID(int=1)))
        db.create_function("title_sort", 1, lambda v: v)
        db.create_function("author_to_author_sort", 1, lambda v: v)
        db.executescript(schema)
        version = db.execute("PRAGMA user_version").fetchone()[0]
        link = ", link TEXT NOT NULL DEFAULT ''" if version >= 26 else ""
        db.execute(
            f"CREATE TABLE custom_column_1(id INTEGER PRIMARY KEY,value TEXT NOT NULL COLLATE NOCASE{link},UNIQUE(value))"
        )
        db.execute(
            "CREATE TABLE books_custom_column_1_link(id INTEGER PRIMARY KEY,book INTEGER NOT NULL,value INTEGER NOT NULL,UNIQUE(book,value))"
        )
        db.execute(
            "INSERT INTO custom_columns(id,label,name,datatype,display,normalized,is_multiple) VALUES (1,'shelf','Shelf','text','{}',1,1)"
        )
        db.execute("INSERT INTO custom_column_1(id,value) VALUES(1,'Pacific')")
        db.execute("INSERT INTO library_id(uuid) VALUES(?)", (str(uuid.UUID(int=23)),))
        db.execute("INSERT INTO books(title,path) VALUES('Tide','Ada/Tide (1)')")
        db.execute("INSERT INTO books_custom_column_1_link(book,value) VALUES(1,1)")
        db.execute("INSERT INTO authors(name) VALUES('Ada')")
        db.execute("INSERT INTO books_authors_link(book,author) VALUES(1,1)")
        db.execute("INSERT INTO tags(name) VALUES('Voyage')")
        db.execute("INSERT INTO books_tags_link(book,tag) VALUES(1,1)")
        db.execute(
            "INSERT INTO data(book,format,name,uncompressed_size) VALUES(1,'TXT','Tide - Ada',19)"
        )
    return version


def observe(root):
    with sqlite3.connect(root / "metadata.db") as db:
        rows = lambda sql: list(db.execute(sql))
        keys = [
            "authors",
            "tags",
            "publishers",
            "series",
            "ratings",
            "languages",
            "books",
            "books_pages_link",
            "book_storage",
            "annotations",
            "last_read_positions",
            "custom_column_1",
        ]
        schema = {
            k: rows(
                f"SELECT name,type,\"notnull\",dflt_value,pk FROM pragma_table_info('{k}')"
            )
            for k in keys
        }
        return {
            "version": rows("pragma user_version"),
            "application": rows("pragma application_id"),
            "schema": schema,
            "books": rows("SELECT title,path,uuid FROM books"),
            "files": rows("SELECT book,format,name,uncompressed_size FROM data"),
            "ids": rows("SELECT uuid FROM library_id"),
            "custom": rows("SELECT value,link FROM custom_column_1"),
            "custom_links": rows("SELECT book,value FROM books_custom_column_1_link"),
            "pages": rows(
                "SELECT book,pages,algorithm,format,needs_scan FROM books_pages_link"
            ),
            "integrity": rows("PRAGMA integrity_check"),
            "fk": rows("PRAGMA foreign_key_check"),
            "bytes": (root / "Ada/Tide (1)/Tide - Ada.txt").read_bytes(),
        }


def test(stock, cli):
    with (
        ZipFile(Path(__file__).with_name("fixtures") / "library-schemas.zip") as files,
        tempfile.TemporaryDirectory() as w,
    ):
        home = Path(w)
        env = dict(
            os.environ,
            CALIBRE_CONFIG_DIRECTORY=str(home / "config"),
            CALIBRE_CACHE_DIRECTORY=str(home / "cache"),
        )
        for i, tag in enumerate(
            [
                "007ad0e7c4bcd4038536c08e4ae36a74316aae1e",
                "v2.0.0",
                "df3f850407dcdc62468ea6cb7f3c62da017ddc83",
                "v3.48.0",
                "4fbc6e88d289d52c877aa65e00b5ecb86b5bed3b",
                "v5.44.0",
                "v7.26.0",
                "v9.10.0",
            ]
        ):
            raw = files.read(tag + ".sql")
            assert hashlib.sha256(raw).hexdigest() == SCHEMAS[tag]
            a, b = home / f"Stock{i}", home / f"Rune{i}"
            v = seed(a, raw.decode())
            shutil.copytree(a, b)
            subprocess.run(
                [stock, "-c", STOCK, "--", a],
                env=env,
                check=True,
                stdout=subprocess.DEVNULL,
            )
            args = [cli, "calibredb", "list", "--with-library", b]
            result = subprocess.check_output(args, env=env, text=True)
            assert "Tide" in result, result
            left, right = observe(a), observe(b)
            assert left == right, {
                k: (left[k], right[k]) for k in left if left[k] != right[k]
            }
            assert (
                right["version"] == [(28,)]
                and right["fk"] == []
                and right["integrity"] == [("ok",)]
            )
            subprocess.run(args, env=env, check=True, stdout=subprocess.DEVNULL)
            assert right == observe(b)
            assert right["custom"] == [("Pacific", "")] and right["custom_links"] == [
                (1, 1)
            ]
            print(
                f"Schema {v} from {tag[:12]} matched stock; repeat open preserved rows and files.",
                flush=True,
            )

        src = home / "interrupted"
        seed(src, files.read("v5.44.0.sql").decode())
        with sqlite3.connect(src / "metadata.db") as db:
            db.execute(
                "INSERT INTO custom_columns(id,label,name,datatype,display,normalized) VALUES(2,'bad','Bad','text','{}',1)"
            )
        failed = subprocess.run(
            [cli, "calibredb", "list", "--with-library", src],
            env=env,
            capture_output=True,
        )
        assert failed.returncode != 0
        with sqlite3.connect(src / "metadata.db") as db:
            assert db.execute("PRAGMA user_version").fetchone() == (25,)
            assert "link" not in {
                r[1] for r in db.execute("PRAGMA table_info(custom_column_1)")
            }
            assert db.execute("SELECT value FROM custom_column_1").fetchone() == (
                "Pacific",
            )
        concurrent = home / "concurrent"
        seed(concurrent, files.read("v3.48.0.sql").decode())
        both = [
            subprocess.Popen(
                [cli, "calibredb", "list", "--with-library", concurrent],
                env=env,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            for _ in range(2)
        ]
        for proc in both:
            stdout, stderr = proc.communicate(timeout=30)
            assert proc.returncode == 0 and b"Tide" in stdout, stderr
        assert observe(concurrent)["version"] == [(28,)]
        for schema in ("v2.0.0", "v9.10.0", "current"):
            b = home / ("no-id-" + schema)
            a = home / ("stock-no-id-" + schema)
            if schema == "current":
                shutil.copytree(concurrent, b)
            else:
                seed(b, files.read(schema + ".sql").decode())
            with sqlite3.connect(b / "metadata.db") as db:
                db.execute("DELETE FROM library_id")
            shutil.copytree(b, a)
            for root, command in (
                (a, [stock, "-c", STOCK, "--", a]),
                (b, [cli, "calibredb", "list", "--with-library", b]),
            ):
                subprocess.run(command, env=env, check=True, stdout=subprocess.DEVNULL)
                with sqlite3.connect(root / "metadata.db") as db:
                    [(assigned,)] = db.execute("SELECT uuid FROM library_id")
                    assert uuid.UUID(assigned).version == 4
                subprocess.run(command, env=env, check=True, stdout=subprocess.DEVNULL)
                with sqlite3.connect(root / "metadata.db") as db:
                    assert db.execute("SELECT uuid FROM library_id").fetchall() == [
                        (assigned,)
                    ]
        print(
            "Historical and current libraries with an empty identity table received a stable wireless library UUID."
        )
        print(
            "Failed upgrade rolled back earlier changes; simultaneous opens migrated exactly once."
        )


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("stock", type=Path)
    p.add_argument("cli", type=Path)
    a = p.parse_args()
    test(a.stock.resolve(), a.cli.resolve())
