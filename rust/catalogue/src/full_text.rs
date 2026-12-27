//! Search the contents of library formats with a local, incrementally refreshed FTS5 index.
use crate::{Result, library::Library};
use rusqlite::{Connection, TransactionBehavior, params};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};
use unicode_normalization::UnicodeNormalization;

#[derive(Debug)]
pub struct Hit {
    pub book_id: i64,
    pub format: String,
    pub snippet: String,
}
#[derive(Debug, Default)]
pub struct Results {
    pub hits: Vec<Hit>,
    pub unreadable: usize,
}

fn index_path(root: &Path) -> Result<PathBuf> {
    let canon = root.canonicalize()?;
    let hash = crate::preferences::fnv1a64(canon.as_os_str().as_encoded_bytes());
    let base = crate::preferences::bindery_state_dir().join("rune-full-text");
    fs::create_dir_all(&base)?;
    Ok(base.join(format!("{hash:016x}.sqlite")))
}

pub fn search(root: &Path, query: &str, stem: bool) -> Result<Results> {
    if query.trim().is_empty() {
        return Err("Enter a word or phrase".into());
    }
    let library = Library::open(root)?;
    let mut db = Connection::open(index_path(&library.root)?)?;
    db.busy_timeout(Duration::from_secs(30))?;
    let table = if stem { "stemmed" } else { "words" };
    let query: String = query.nfc().collect();

    // Short initial transaction: ensure schema, validate the query, and snapshot stamps.
    // Release the write lock before performing file I/O / text extraction across the library.
    let mut indexed: HashMap<(i64, String), String> = {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS docs(id INTEGER PRIMARY KEY, book INTEGER NOT NULL, format TEXT NOT NULL, stamp TEXT NOT NULL, searchable_text TEXT NOT NULL, UNIQUE(book,format));
            CREATE VIRTUAL TABLE IF NOT EXISTS words USING fts5(searchable_text, content='docs',content_rowid='id',tokenize='unicode61 remove_diacritics 2');
            CREATE VIRTUAL TABLE IF NOT EXISTS stemmed USING fts5(searchable_text, content='docs',content_rowid='id',tokenize='porter unicode61 remove_diacritics 2');
            CREATE TRIGGER IF NOT EXISTS docs_insert AFTER INSERT ON docs BEGIN INSERT INTO words(rowid,searchable_text) VALUES(new.id,new.searchable_text); INSERT INTO stemmed(rowid,searchable_text) VALUES(new.id,new.searchable_text); END;
            CREATE TRIGGER IF NOT EXISTS docs_delete AFTER DELETE ON docs BEGIN INSERT INTO words(words,rowid,searchable_text) VALUES('delete',old.id,old.searchable_text); INSERT INTO stemmed(stemmed,rowid,searchable_text) VALUES('delete',old.id,old.searchable_text); END;")?;
        tx.query_row(
            &format!("SELECT count(*) FROM {table} WHERE {table} MATCH ?"),
            [&query],
            |r| r.get::<_, i64>(0),
        )
        .map_err(|e| format!("Invalid book text search: {e}"))?;
        let map = tx
            .prepare("SELECT book,format,stamp FROM docs")?
            .query_map([], |r| {
                Ok((
                    (r.get::<_, i64>(0)?, r.get::<_, String>(1)?),
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<HashMap<_, _>>>()?;
        tx.commit()?;
        map
    };

    // Extract changed formats outside any SQLite transaction.
    let mut unreadable = 0;
    let mut updates: Vec<(i64, String, String, String)> = Vec::new();
    for book in &library.books {
        let uuid = book
            .extra
            .get("uuid")
            .and_then(|v| v.first())
            .map_or("", String::as_str);
        for format in &book.formats {
            let ext = format.name.to_ascii_lowercase();
            if !bindery_formats::INPUT_FORMATS.contains(&ext.as_str()) || ext == "cbz" {
                continue;
            }
            let key = (book.id, format.name.clone());
            let old = indexed.get(&key);
            let read = || -> Result<Option<(String, String)>> {
                let path = book.file(&library.root, format)?;
                let meta = path.metadata()?;
                let mtime_nanos = match meta.modified()?.duration_since(UNIX_EPOCH) {
                    Ok(d) => i128::try_from(d.as_nanos())?,
                    Err(e) => -i128::try_from(e.duration().as_nanos())?,
                };
                let stamp = format!("{uuid}|{}|{}|{mtime_nanos}", path.display(), meta.len());
                if old == Some(&stamp) {
                    return Ok(None);
                }
                let text = bindery_formats::searchable_text(&path)?.nfc().collect();
                Ok(Some((stamp, text)))
            };
            match read() {
                Ok(Some((stamp, text))) => {
                    updates.push((book.id, format.name.clone(), stamp, text));
                }
                Ok(None) => {}
                Err(_) => {
                    unreadable += 1;
                    // Keep cached text through a temporary read failure only for the same book.
                    if uuid.is_empty()
                        || old
                            .and_then(|s| s.split_once('|'))
                            .is_none_or(|(id, _)| id != uuid)
                    {
                        continue;
                    }
                }
            }
            indexed.remove(&key);
        }
    }

    // Short write transaction: apply extracted updates, prune stale rows, and query.
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for (book_id, format_name, stamp, text) in updates {
        tx.execute(
            "DELETE FROM docs WHERE book=? AND format=?",
            params![book_id, format_name],
        )?;
        tx.execute(
            "INSERT INTO docs(book,format,stamp,searchable_text) VALUES(?,?,?,?)",
            params![book_id, format_name, stamp, text],
        )?;
    }
    for (book, format) in indexed.into_keys() {
        tx.execute(
            "DELETE FROM docs WHERE book=? AND format=?",
            params![book, format],
        )?;
    }
    let mut stmt=tx.prepare(&format!("SELECT d.book,d.format,snippet({table},0,'','','…',24) FROM {table} JOIN docs d ON d.id={table}.rowid WHERE {table} MATCH ? ORDER BY {table}.rank,d.book,d.format"))?;
    let hits = stmt
        .query_map([query], |r| {
            Ok(Hit {
                book_id: r.get(0)?,
                format: r.get(1)?,
                snippet: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    tx.commit()?;
    Ok(Results { hits, unreadable })
}

const CALIBRE_FTS_SQL: &str = "
CREATE VIRTUAL TABLE IF NOT EXISTS books_fts USING fts5(searchable_text, content = 'books_text', content_rowid = 'id', tokenize = 'unicode61 remove_diacritics 2');
CREATE VIRTUAL TABLE IF NOT EXISTS books_fts_stemmed USING fts5(searchable_text, content = 'books_text', content_rowid = 'id', tokenize = 'porter unicode61 remove_diacritics 2');
CREATE TRIGGER IF NOT EXISTS books_fts_insert_trg AFTER INSERT ON books_text
BEGIN
    INSERT INTO books_fts(rowid, searchable_text) VALUES (NEW.id, NEW.searchable_text);
    INSERT INTO books_fts_stemmed(rowid, searchable_text) VALUES (NEW.id, NEW.searchable_text);
    DELETE FROM dirtied_formats WHERE book=NEW.book AND format=NEW.format;
END;
CREATE TRIGGER IF NOT EXISTS books_fts_delete_trg AFTER DELETE ON books_text
BEGIN
    INSERT INTO books_fts(books_fts, rowid, searchable_text) VALUES('delete', OLD.id, OLD.searchable_text);
    INSERT INTO books_fts_stemmed(books_fts_stemmed, rowid, searchable_text) VALUES('delete', OLD.id, OLD.searchable_text);
END;
CREATE TRIGGER IF NOT EXISTS books_fts_update_trg AFTER UPDATE ON books_text
BEGIN
    INSERT INTO books_fts(books_fts, rowid, searchable_text) VALUES('delete', OLD.id, OLD.searchable_text);
    INSERT INTO books_fts(rowid, searchable_text) VALUES (NEW.id, NEW.searchable_text);
    INSERT INTO books_fts_stemmed(books_fts_stemmed, rowid, searchable_text) VALUES('delete', OLD.id, OLD.searchable_text);
    INSERT INTO books_fts_stemmed(rowid, searchable_text) VALUES (NEW.id, NEW.searchable_text);
    DELETE FROM dirtied_formats WHERE book=NEW.book AND format=NEW.format;
END;
";

fn ensure_writable_calibre_fts(tx: &Connection) -> rusqlite::Result<()> {
    let has_fts: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name IN ('books_fts', 'books_fts_stemmed'))",
        [],
        |r| r.get(0),
    )?;
    if !has_fts {
        return Ok(());
    }
    let compatible: bool = tx.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM sqlite_master
            WHERE type='table' AND name='books_fts'
              AND sql LIKE '%unicode61%' AND sql NOT LIKE '%porter%' AND sql NOT LIKE '%calibre%'
        ) AND EXISTS(
            SELECT 1 FROM sqlite_master
            WHERE type='table' AND name='books_fts_stemmed'
              AND sql LIKE '%porter%' AND sql LIKE '%unicode61%' AND sql NOT LIKE '%calibre%'
        )",
        [],
        |r| r.get(0),
    )?;
    if !compatible {
        tx.execute_batch(
            "DROP TRIGGER IF EXISTS books_fts_insert_trg;
             DROP TRIGGER IF EXISTS books_fts_delete_trg;
             DROP TRIGGER IF EXISTS books_fts_update_trg;
             DROP TABLE IF EXISTS books_fts;
             DROP TABLE IF EXISTS books_fts_stemmed;",
        )?;
        tx.execute_batch(CALIBRE_FTS_SQL)?;
        tx.execute_batch(
            "INSERT INTO books_fts(books_fts) VALUES('rebuild');
             INSERT INTO books_fts_stemmed(books_fts_stemmed) VALUES('rebuild');",
        )?;
    }
    Ok(())
}

/// Remove deleted book or format rows from stock Calibre's `<library>/full-text-search.db`
/// (`books_text` and `dirtied_formats`) so deleted books/formats do not leave permanent ghost
/// hits in Calibre FTS. Rebuilds `books_fts` / `books_fts_stemmed` with bundled SQLite FTS5
/// tokenizers if they currently use Calibre's custom tokenizer.
pub(crate) fn remove_from_calibre_fts(root: &Path, book_id: i64, format: Option<&str>) {
    let Ok(path) = crate::journal::path_inside(root, Path::new("full-text-search.db")) else {
        return;
    };
    if !path.is_file() {
        return;
    }
    let Ok(mut db) =
        Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
    else {
        return;
    };
    let _ = db.busy_timeout(Duration::from_secs(2));
    let Ok(tx) = db.transaction_with_behavior(TransactionBehavior::Immediate) else {
        return;
    };
    let has_books_text = tx.table_exists(None, "books_text").unwrap_or(false);
    let has_dirtied = tx.table_exists(None, "dirtied_formats").unwrap_or(false);
    if has_books_text {
        let _ = ensure_writable_calibre_fts(&tx);
        let deleted = match format.map(str::trim).filter(|s| !s.is_empty()) {
            Some(fmt) => tx.execute(
                "DELETE FROM books_text WHERE book = ?1 AND format = ?2 COLLATE NOCASE",
                params![book_id, fmt],
            ),
            None => tx.execute("DELETE FROM books_text WHERE book = ?1", [book_id]),
        };
        if deleted.is_err() {
            drop(tx);
            notify_calibre_fts(root, book_id, format);
            return;
        }
    }
    if has_dirtied {
        let _ = match format.map(str::trim).filter(|s| !s.is_empty()) {
            Some(fmt) => tx.execute(
                "DELETE FROM dirtied_formats WHERE book = ?1 AND format = ?2 COLLATE NOCASE",
                params![book_id, fmt],
            ),
            None => tx.execute("DELETE FROM dirtied_formats WHERE book = ?1", [book_id]),
        };
    }
    let _ = tx.commit();
}

/// Keep stock Calibre's `<library>/full-text-search.db` (if present) in sync when
/// books or formats are added, replaced, or removed.
///
/// Stock Calibre's `books_text` table has `AFTER DELETE` triggers (`books_fts_delete_trg`)
/// referencing Calibre's custom `calibre` FTS5 tokenizer, so direct `DELETE FROM books_text`
/// fails under plain SQLite without that tokenizer. Enqueuing affected `(book, format)` pairs
/// into `dirtied_formats` (a plain table with no FTS5 trigger) lets Calibre re-index or purge
/// them cleanly on next open.
pub(crate) fn notify_calibre_fts(root: &Path, book_id: i64, format: Option<&str>) {
    let Ok(path) = crate::journal::path_inside(root, Path::new("full-text-search.db")) else {
        return;
    };
    if !path.is_file() {
        return;
    }
    let Ok(db) = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
    else {
        return;
    };
    let _ = db.busy_timeout(Duration::from_secs(2));
    if !db.table_exists(None, "dirtied_formats").unwrap_or(false) {
        return;
    }
    let mut formats = Vec::new();
    match format {
        Some(fmt) => {
            let trimmed = fmt.trim();
            if !trimmed.is_empty() {
                formats.push(trimmed.to_ascii_uppercase());
            }
        }
        None => {
            if db.table_exists(None, "books_text").unwrap_or(false)
                && let Ok(mut stmt) = db.prepare("SELECT format FROM books_text WHERE book = ?1")
                && let Ok(rows) = stmt.query_map([book_id], |r| r.get::<_, String>(0))
            {
                for fmt in rows.flatten() {
                    let trimmed = fmt.trim();
                    if !trimmed.is_empty() {
                        formats.push(trimmed.to_ascii_uppercase());
                    }
                }
            }
        }
    }
    for fmt in formats {
        let _ = db.execute(
            "INSERT OR IGNORE INTO dirtied_formats (book, format) VALUES (?1, ?2)",
            params![book_id, fmt],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_preserves_only_matching_cached_books_and_reports_index_errors() {
        if !crate::run_with_isolated_config(
            "full_text::tests::search_preserves_only_matching_cached_books_and_reports_index_errors",
            "BINDERY_FTS_TRANSIENT_CHILD",
        ) {
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("fts_lib");
        crate::create(&lib).unwrap();
        let src = dir.path().join("sample.txt");
        fs::write(&src, "Unique telescope discovery in Andromeda").unwrap();
        let id = crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "Stars".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
        )
        .unwrap();

        let res1 = search(&lib, "Andromeda", false).unwrap();
        assert_eq!(res1.hits.len(), 1);
        assert_eq!(res1.hits[0].book_id, id);
        assert_eq!(res1.unreadable, 0);

        // Temporarily remove the format file to simulate a transient read error
        let opened = Library::open(&lib).unwrap();
        let book_file = opened.books[0]
            .file(&lib, &opened.books[0].formats[0])
            .unwrap();
        fs::remove_file(&book_file).unwrap();

        // Book is still registered in the library, so transient read error increments `unreadable`
        // without evicting the previously indexed document.
        let res2 = search(&lib, "Andromeda", false).unwrap();
        assert_eq!(res2.unreadable, 1);
        assert_eq!(res2.hits.len(), 1);
        assert_eq!(res2.hits[0].book_id, id);

        // A restored or replaced library can reuse the same numeric id.
        crate::connect(&lib)
            .unwrap()
            .execute("UPDATE books SET uuid=uuid4() WHERE id=?", [id])
            .unwrap();
        let replaced = search(&lib, "Andromeda", false).unwrap();
        assert_eq!(replaced.unreadable, 1);
        assert!(
            replaced.hits.is_empty(),
            "matched a different book's cached text"
        );

        fs::write(&book_file, "A different book about Vega").unwrap();
        let index = Connection::open(index_path(&lib).unwrap()).unwrap();
        index.execute_batch(
            "CREATE TRIGGER block_insert BEFORE INSERT ON docs BEGIN SELECT RAISE(ABORT, 'index write failed'); END;",
        ).unwrap();
        let error = search(&lib, "Vega", false).unwrap_err();
        assert!(error.to_string().contains("index write failed"));
    }

    #[test]
    fn notify_calibre_fts_enqueues_dirtied_formats_without_deleting_books_text() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("fts_notify_lib");
        fs::create_dir_all(&lib).unwrap();
        let fts_path = lib.join("full-text-search.db");
        {
            let fts = Connection::open(&fts_path).unwrap();
            fts.execute_batch(
                "CREATE TABLE books_text(id INTEGER PRIMARY KEY, book INTEGER NOT NULL, format TEXT NOT NULL COLLATE NOCASE, format_hash TEXT, searchable_text TEXT);
                 CREATE TRIGGER books_fts_delete_trg BEFORE DELETE ON books_text BEGIN
                     SELECT RAISE(ABORT, 'no such tokenizer: calibre');
                 END;
                 CREATE TABLE dirtied_formats(book INTEGER NOT NULL, format TEXT NOT NULL, UNIQUE(book, format));
                 INSERT INTO books_text(book, format, format_hash, searchable_text) VALUES
                     (1, 'epub', 'h1', 'one'),
                     (2, 'txt', 'h2', 'two'),
                     (2, 'pdf', 'h3', 'three');",
            )
            .unwrap();
        }

        notify_calibre_fts(&lib, 1, Some("epub"));
        notify_calibre_fts(&lib, 2, None);
        notify_calibre_fts(&lib, 99, None);

        let fts = Connection::open(&fts_path).unwrap();
        let books_text_count: i64 = fts
            .query_row("SELECT COUNT(*) FROM books_text", [], |r| r.get(0))
            .unwrap();
        assert_eq!(books_text_count, 3);
        let mut stmt = fts
            .prepare("SELECT book, format FROM dirtied_formats ORDER BY book, format")
            .unwrap();
        let rows: Vec<(i64, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            rows,
            vec![(1, "EPUB".into()), (2, "PDF".into()), (2, "TXT".into()),]
        );
    }

    #[test]
    fn remove_from_calibre_fts_deletes_books_text_and_dirtied_even_with_custom_fts5() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("fts_remove_lib");
        fs::create_dir_all(&lib).unwrap();
        let fts_path = lib.join("full-text-search.db");
        {
            let fts = Connection::open(&fts_path).unwrap();
            fts.execute_batch(
                "CREATE TABLE books_text(id INTEGER PRIMARY KEY, book INTEGER NOT NULL, format TEXT NOT NULL COLLATE NOCASE, format_hash TEXT, searchable_text TEXT);
                 CREATE VIRTUAL TABLE books_fts USING fts5(searchable_text, content = 'books_text', content_rowid = 'id', tokenize = 'unicode61 remove_diacritics 2');
                 CREATE VIRTUAL TABLE books_fts_stemmed USING fts5(searchable_text, content = 'books_text', content_rowid = 'id', tokenize = 'unicode61 remove_diacritics 2');
                 CREATE TRIGGER books_fts_delete_trg AFTER DELETE ON books_text BEGIN
                     INSERT INTO books_fts(books_fts, rowid, searchable_text) VALUES('delete', OLD.id, OLD.searchable_text);
                     INSERT INTO books_fts_stemmed(books_fts_stemmed, rowid, searchable_text) VALUES('delete', OLD.id, OLD.searchable_text);
                 END;
                 CREATE TABLE dirtied_formats(book INTEGER NOT NULL, format TEXT NOT NULL, UNIQUE(book, format));
                 INSERT INTO books_text(book, format, format_hash, searchable_text) VALUES
                     (1, 'EPUB', 'h1', 'galaxy one'),
                     (1, 'TXT', 'h2', 'nebula two'),
                     (2, 'PDF', 'h3', 'quasar three');
                 INSERT INTO books_fts(books_fts) VALUES('rebuild');
                 INSERT INTO books_fts_stemmed(books_fts_stemmed) VALUES('rebuild');
                 INSERT INTO dirtied_formats(book, format) VALUES (1, 'EPUB'), (1, 'TXT'), (2, 'PDF');",
            )
            .unwrap();
        }

        // Removing one format removes only that format row and dirtied entry.
        remove_from_calibre_fts(&lib, 1, Some("epub"));
        // Removing a whole book removes all rows for that book.
        remove_from_calibre_fts(&lib, 2, None);

        let fts = Connection::open(&fts_path).unwrap();
        let remaining: Vec<(i64, String)> = fts
            .prepare("SELECT book, format FROM books_text ORDER BY book, format")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(remaining, vec![(1, "TXT".into())]);
        let dirtied: Vec<(i64, String)> = fts
            .prepare("SELECT book, format FROM dirtied_formats ORDER BY book, format")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(dirtied, vec![(1, "TXT".into())]);
        // Rebuilt FTS5 tables pass integrity check and have no ghost hits.
        let ghost: i64 = fts
            .query_row(
                "SELECT COUNT(*) FROM books_fts WHERE books_fts MATCH 'galaxy'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(ghost, 0);
        let live: i64 = fts
            .query_row(
                "SELECT COUNT(*) FROM books_fts WHERE books_fts MATCH 'nebula'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(live, 1);
    }
}
