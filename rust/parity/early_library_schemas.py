"""Compare stock calibre 9.20 and Rune when opening 19 versions of a calibre library.

Set CALIBRE_DEBUG to the stock calibre-debug executable and NATIVE_CALIBRE_CLI to the
native multicall binary. Set RUST_ANYTHING when its CLI is outside PATH. Run prepare,
replay, and transactions with the same new scratch directory. All opens use copies.
The fixture contains the untouched original calibre metadata_sqlite.sql at ORIGIN.
"""

from pathlib import Path
import hashlib
import json
import os
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import uuid
from zipfile import ZipFile

ORIGIN = "f2cc9ebf0b18fa5bdb3dd0d80ca92f45f0c353d5"
DIGEST = "046be7e1d78105f431b006aeb6fd805b636a470a4528afa74957968484d7c8a1"
CUSTOM = """
CREATE TABLE custom_column_1(id INTEGER PRIMARY KEY,value TEXT NOT NULL COLLATE NOCASE,UNIQUE(value));
CREATE TABLE books_custom_column_1_link(id INTEGER PRIMARY KEY,book INTEGER NOT NULL,value INTEGER NOT NULL,UNIQUE(book,value));
INSERT INTO custom_columns(id,label,name,datatype,normalized) VALUES (1,'collection','Collection','text',1);
INSERT INTO custom_column_1(id,value) VALUES(1,'West shelf');
INSERT INTO books_custom_column_1_link(book,value) VALUES(1,1);
"""
STOCK = """from calibre.db.legacy import LibraryDatabase
import sys
lib=LibraryDatabase(sys.argv[-1]); lib.new_api.field_for('title',1); lib.close()
"""


def seed(lib):
    lib.mkdir()
    with ZipFile(
        Path(__file__).with_name("fixtures") / "early-library-schema.zip"
    ) as archive:
        raw = archive.read(ORIGIN + ".sql")
    assert hashlib.sha256(raw).hexdigest() == DIGEST
    with sqlite3.connect(lib / "metadata.db") as db:
        db.create_function("title_sort", 1, lambda s: s)
        db.executescript(raw.decode())
        db.executescript("""
        PRAGMA user_version=1;
        INSERT INTO feeds VALUES (7,'Old navigation feed','untouched historical source');
        INSERT INTO authors(id,name) VALUES(1,'Ada Reader'),(2,'Unused author');
        INSERT INTO books(id,title,author_sort,timestamp,isbn,path) VALUES
        (1,'The Atlas','Reader, Ada','2004-03-20 10:11:12','9780743273565','Ada/Atlas (1)'),
        (2,'Open Sea','Reader, Ada','2000-01-02 00:00:00','','Ada/Sea (2)');
        INSERT INTO books_authors_link(book,author) VALUES(1,1),(2,1);
        INSERT INTO data(book,format,name,uncompressed_size) VALUES(1,'TXT','Atlas - Ada',4),(2,'TXT','Sea - Ada',3);
        INSERT INTO comments(book,text) VALUES(1,'A note about the old edition');
        INSERT INTO tags(id,name) VALUES(1,'Ports, Bays'),(2,'Ports; Bays'),(3,'Ports;; Bays');
        INSERT INTO books_tags_link(book,tag) VALUES(1,1),(1,2),(2,3);
        INSERT INTO series(id,name) VALUES(1,'Voyages');
        INSERT INTO books_series_link(book,series) VALUES(1,1);
        CREATE TABLE reader_private_state (id INTEGER PRIMARY KEY, value BLOB);
        INSERT INTO reader_private_state VALUES(5,x'01ff');
        """)
    data = lib / "Ada" / "Atlas (1)"
    data.mkdir(parents=True)
    (data / "Atlas - Ada.txt").write_bytes(b"Book")
    (data / "cover.jpg").write_bytes(b"publisher cover fixture")
    data = lib / "Ada" / "Sea (2)"
    data.mkdir()
    (data / "Sea - Ada.txt").write_bytes(b"Sea")


def snapshot_steps(root):
    from calibre.db.backend import DB
    from calibre.db.schema_upgrades import SchemaUpgrade

    # Capture the actual serialized connection just before each original migration is run.
    # SQLite serialization includes the current state of the stock exclusive transaction.
    for step in range(1, 20):
        name = f"upgrade_version_{step}"
        fn = getattr(SchemaUpgrade, name)

        def capture(self, step=step, fn=fn):
            if step == 10:
                self.db.execute(CUSTOM)
            (root / f"{step}.db").write_bytes(self.db.conn.serialize("main"))
            return fn(self)

        setattr(SchemaUpgrade, name, capture)
    DB(str(root / "source")).close()


def snapshot(lib):
    with sqlite3.connect(lib / "metadata.db") as db:

        def rows(sql):
            return list(db.execute(sql))

        keys = [
            "books",
            "authors",
            "books_authors_link",
            "series",
            "tags",
            "books_tags_link",
            "feeds",
            "identifiers",
            "library_id",
            "languages",
            "book_storage",
            "reader_private_state",
            "custom_columns",
            "custom_column_1",
            "books_custom_column_1_link",
        ]
        tables = [
            s for (s,) in rows("select name from sqlite_master where type='table'")
        ]

        def normalized_sql(s):
            return re.sub(r"\s+", " ", s or "").strip().lower()

        data = {
            "integrity": rows("pragma integrity_check"),
            "foreign_keys": rows("pragma foreign_key_check"),
            "version": rows("pragma user_version"),
            "application_id": rows("pragma application_id"),
            "columns": {
                k: rows(
                    f'select name,type,"notnull",dflt_value,pk from pragma_table_info("{k}")'
                )
                for k in keys
                if k in tables
            },
            "views": [
                (n, normalized_sql(s))
                for n, s in rows(
                    "select name,sql from sqlite_master where name like 'tag_browser_%' order by name"
                )
            ],
            "books": rows(
                "select id,title,sort,timestamp,pubdate,author_sort,series_index,path,has_cover,last_modified from books order by id"
            ),
            "authors": rows("select id,name,sort from authors order by id"),
            "tags": rows("select id,name from tags order by id"),
            "identifiers": rows(
                "select book,type,val from identifiers order by book,type"
            ),
            "feeds": rows("select id,title,script from feeds order by id"),
            "unknown": rows("select id,hex(value) from reader_private_state"),
            "formats": rows(
                "select book,format,name,uncompressed_size from data order by book"
            ),
            "custom": rows("select value,link from custom_column_1")
            if "custom_column_1" in tables
            else [],
            "custom_link": rows("select book,value from books_custom_column_1_link")
            if "custom_column_1" in tables
            else [],
            "bytes": {
                str(p.relative_to(lib)): hashlib.sha256(p.read_bytes()).hexdigest()
                for p in sorted((lib / "Ada").rglob("*"))
                if p.is_file()
            },
        }
        ids = [
            v
            for (v,) in rows("select uuid from books order by id")
            + rows("select uuid from library_id")
        ]
        assert len(set(ids)) == 3 and all(uuid.UUID(v).version == 4 for v in ids), ids
        return data, ids


def run_one(root, mode, step):
    with tempfile.TemporaryDirectory() as d:
        t = Path(d)
        lib = t / "Library"
        lib.mkdir()
        shutil.copytree(root / "source" / "Ada", lib / "Ada")
        shutil.copy2(root / f"{step}.db", lib / "metadata.db")
        env = dict(
            os.environ,
            CALIBRE_CONFIG_DIRECTORY=str(t / "config"),
            CALIBRE_CACHE_DIRECTORY=str(t / "cache"),
        )
        with sqlite3.connect(lib / "metadata.db") as db:
            assert db.execute("pragma user_version").fetchone()[0] == step
            before = (
                [r[0] for r in db.execute("select uuid from books order by id")]
                if step >= 8
                else []
            )
        cmd = (
            [os.environ["CALIBRE_DEBUG"], "-c", STOCK, "--", str(lib)]
            if mode == "stock"
            else [
                os.environ["NATIVE_CALIBRE_CLI"],
                "calibredb",
                "list",
                "--for-machine",
                "--with-library",
                str(lib),
            ]
        )

        def open_once():
            res = subprocess.run(cmd, env=env, capture_output=True, text=True)
            if res.returncode:
                raise RuntimeError(res.stderr + res.stdout)
            return snapshot(lib)

        data, ids = open_once()
        if before:
            assert ids[: len(before)] == before
        again, again_ids = open_once()
        assert again == data and again_ids == ids
        return data


def transaction_checks(root):
    def make(path):
        path.mkdir()
        shutil.copytree(root / "source" / "Ada", path / "Ada")
        shutil.copy2(root / "1.db", path / "metadata.db")

    def connection_dump(path):
        with sqlite3.connect(path / "metadata.db") as conn:
            return conn.execute("pragma user_version").fetchone(), list(conn.iterdump())

    with tempfile.TemporaryDirectory() as folder:
        home = Path(folder)
        env = dict(
            os.environ,
            CALIBRE_CONFIG_DIRECTORY=str(home / "config"),
            CALIBRE_CACHE_DIRECTORY=str(home / "cache"),
        )
        for name in ("stock", "native"):
            path = home / name
            make(path)
            with sqlite3.connect(path / "metadata.db") as db:
                db.execute("create table book_storage(sentinel BLOB)")
                db.execute("insert into book_storage values(x'beef')")
            cmd = (
                [os.environ["CALIBRE_DEBUG"], "-c", STOCK, "--", str(path)]
                if name == "stock"
                else [
                    os.environ["NATIVE_CALIBRE_CLI"],
                    "calibredb",
                    "list",
                    "--for-machine",
                    "--with-library",
                    str(path),
                ]
            )
            before = connection_dump(path)
            failing = subprocess.run(cmd, env=env, capture_output=True)
            if not failing.returncode or b"already exists" not in failing.stderr:
                raise RuntimeError(
                    f"{name}: a final-step table collision should fail: {failing.stderr!r}"
                )
            assert connection_dump(path) == before and before[0] == (1,)
        path = home / "concurrent"
        make(path)
        cmd = [
            os.environ["NATIVE_CALIBRE_CLI"],
            "calibredb",
            "list",
            "--for-machine",
            "--with-library",
            str(path),
        ]
        children = [
            subprocess.Popen(
                cmd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE
            )
            for _ in range(2)
        ]
        for child in children:
            out, err = child.communicate(timeout=30)
            if child.returncode:
                raise RuntimeError(err.decode())
            assert len(json.loads(out)) == 2
        result, _ = snapshot(path)
        assert result["version"] == [(28,)] and result["integrity"] == [("ok",)]
        print(
            "Stock and native rolled back all 27 migrations after a final-step table collision. Concurrent native opens retained both books and a valid catalogue."
        )


def main():
    mode, *args = sys.argv[1:]
    if mode == "snapshots":
        snapshot_steps(Path(args[0]))
    elif mode == "prepare":
        root = Path(args[0])
        root.mkdir(exist_ok=True)
        seed(root / "source")
        env = dict(
            os.environ,
            CALIBRE_CONFIG_DIRECTORY=str(root / "seed-config"),
            CALIBRE_CACHE_DIRECTORY=str(root / "seed-cache"),
        )
        subprocess.run(
            [os.environ["CALIBRE_DEBUG"], "-e", __file__, "--", "snapshots", str(root)],
            env=env,
            check=True,
        )
    elif mode == "transactions":
        transaction_checks(Path(args[0]))
    elif mode == "one":
        print(json.dumps(run_one(Path(args[0]), args[1], int(args[2])), sort_keys=True))
    elif mode == "replay":
        import shlex

        root = Path(args[0]).resolve()
        fixture = root / "inputs.jsonl"
        fixture.write_text(
            "".join(
                json.dumps({"name": f"v{n}", "args": [str(n)]}) + "\n"
                for n in range(1, 20)
            )
        )
        cmd = [sys.executable, str(Path(__file__).resolve()), "one", str(root)]
        tool = os.environ.get("RUST_ANYTHING", "rust-anything")
        subprocess.run(
            [
                tool,
                "app",
                "record",
                root,
                "--name",
                "early-library-schemas",
                "--inputs",
                fixture,
                "--no-traps",
                "--",
                *cmd,
                "stock",
            ],
            check=True,
        )
        for n in range(1, 20):
            assert json.loads(
                (root / "rust" / "app-cases" / f"v{n}.stdout").read_text()
            )["version"] == [[28]]
        subprocess.run(
            [tool, "app", "replay", root, "--build", shlex.join(cmd + ["native"])],
            check=True,
        )


if __name__ in ("site", "__main__"):
    main()
