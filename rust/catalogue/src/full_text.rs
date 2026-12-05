//! Search the contents of library formats with a local, incrementally refreshed FTS5 index.
use crate::{Result, library::Library};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{
    collections::HashSet,
    fs,
    hash::{DefaultHasher, Hash, Hasher},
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
    let mut hash = DefaultHasher::new();
    root.canonicalize()?.hash(&mut hash);
    let base = crate::preferences::config_dir()
        .ok_or("Could not locate calibre preferences")?
        .join("rune-full-text");
    fs::create_dir_all(&base)?;
    Ok(base.join(format!("{:016x}.sqlite", hash.finish())))
}

pub fn search(root: &Path, query: &str, stem: bool) -> Result<Results> {
    if query.trim().is_empty() {
        return Err("Enter a word or phrase".into());
    }
    let library = Library::open(root)?;
    let mut db = Connection::open(index_path(&library.root)?)?;
    db.busy_timeout(Duration::from_secs(30))?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch("CREATE TABLE IF NOT EXISTS docs(id INTEGER PRIMARY KEY, book INTEGER NOT NULL, format TEXT NOT NULL, stamp TEXT NOT NULL, searchable_text TEXT NOT NULL, UNIQUE(book,format));
        CREATE VIRTUAL TABLE IF NOT EXISTS words USING fts5(searchable_text, content='docs',content_rowid='id',tokenize='unicode61 remove_diacritics 2');
        CREATE VIRTUAL TABLE IF NOT EXISTS stemmed USING fts5(searchable_text, content='docs',content_rowid='id',tokenize='porter unicode61 remove_diacritics 2');
        CREATE TRIGGER IF NOT EXISTS docs_insert AFTER INSERT ON docs BEGIN INSERT INTO words(rowid,searchable_text) VALUES(new.id,new.searchable_text); INSERT INTO stemmed(rowid,searchable_text) VALUES(new.id,new.searchable_text); END;
        CREATE TRIGGER IF NOT EXISTS docs_delete AFTER DELETE ON docs BEGIN INSERT INTO words(words,rowid,searchable_text) VALUES('delete',old.id,old.searchable_text); INSERT INTO stemmed(stemmed,rowid,searchable_text) VALUES('delete',old.id,old.searchable_text); END;")?;
    let table = if stem { "stemmed" } else { "words" };
    let query: String = query.nfc().collect();
    // Validate the user's expression before spending time extracting changed books.
    tx.query_row(
        &format!("SELECT count(*) FROM {table} WHERE {table} MATCH ?"),
        [&query],
        |r| r.get::<_, i64>(0),
    )
    .map_err(|e| format!("Invalid book text search: {e}"))?;
    let mut seen = HashSet::new();
    let mut unreadable = 0;
    for book in &library.books {
        for format in &book.formats {
            let ext = format.name.to_ascii_lowercase();
            if !calibre_formats::INPUT_FORMATS.contains(&ext.as_str())
                || matches!(ext.as_str(), "cbz" | "cb7" | "cbc" | "cbr")
            {
                continue;
            }
            let read = || -> Result<()> {
                let path = book.file(&library.root, format)?;
                let meta = path.metadata()?;
                let stamp = format!(
                    "{}|{}|{}|{}",
                    book.extra
                        .get("uuid")
                        .and_then(|v| v.first())
                        .map_or("", String::as_str),
                    path.display(),
                    meta.len(),
                    meta.modified()?.duration_since(UNIX_EPOCH)?.as_nanos()
                );
                let old = tx
                    .query_row(
                        "SELECT stamp FROM docs WHERE book=? AND format=?",
                        params![book.id, format.name],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()?;
                if old.as_ref() != Some(&stamp) {
                    let text: String = calibre_formats::searchable_text(&path)?
                        .nfc()
                        .filter(|c| *c != '\u{ad}')
                        .collect();
                    tx.execute(
                        "DELETE FROM docs WHERE book=? AND format=?",
                        params![book.id, format.name],
                    )?;
                    tx.execute(
                        "INSERT INTO docs(book,format,stamp,searchable_text) VALUES(?,?,?,?)",
                        params![book.id, format.name, stamp, text],
                    )?;
                }
                Ok(())
            };
            if read().is_ok() {
                seen.insert((book.id, format.name.clone()));
            } else {
                unreadable += 1
            }
        }
    }
    let mut stmt = tx.prepare("SELECT id,book,format FROM docs")?;
    let stale = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    for (id, book, fmt) in stale {
        if !seen.contains(&(book, fmt)) {
            tx.execute("DELETE FROM docs WHERE id=?", [id])?;
        }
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
