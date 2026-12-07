//! Search the contents of library formats with a local, incrementally refreshed FTS5 index.
use crate::{Result, library::Library};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{
    collections::HashSet,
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

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn index_path(root: &Path) -> Result<PathBuf> {
    let canon = root.canonicalize()?;
    let hash = fnv1a64(canon.as_os_str().as_encoded_bytes());
    let base = crate::preferences::config_dir()
        .ok_or("Could not locate calibre preferences")?
        .join("rune-full-text");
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
            if !bindery_formats::INPUT_FORMATS.contains(&ext.as_str()) || ext == "cbz" {
                continue;
            }
            let read = || -> Result<()> {
                let path = book.file(&library.root, format)?;
                let meta = path.metadata()?;
                let mtime_nanos: i128 = match meta.modified()?.duration_since(UNIX_EPOCH) {
                    Ok(d) => i128::try_from(d.as_nanos()).unwrap_or(i128::MAX),
                    Err(e) => -i128::try_from(e.duration().as_nanos()).unwrap_or(i128::MAX),
                };
                let stamp = format!(
                    "{}|{}|{}|{}",
                    book.extra
                        .get("uuid")
                        .and_then(|v| v.first())
                        .map_or("", String::as_str),
                    path.display(),
                    meta.len(),
                    mtime_nanos
                );
                let old = tx
                    .query_row(
                        "SELECT stamp FROM docs WHERE book=? AND format=?",
                        params![book.id, format.name],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()?;
                if old.as_ref() != Some(&stamp) {
                    let text: String = bindery_formats::searchable_text(&path)?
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
            seen.insert((book.id, format.name.clone()));
            if read().is_err() {
                unreadable += 1;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv1a64_is_deterministic_and_transient_read_error_does_not_evict() {
        assert_eq!(fnv1a64(b"/tmp/library"), fnv1a64(b"/tmp/library"));
        assert_ne!(fnv1a64(b"/tmp/library_a"), fnv1a64(b"/tmp/library_b"));

        let child = "BINDERY_FTS_TRANSIENT_CHILD";
        if std::env::var_os(child).is_none() {
            let cfg = tempfile::tempdir().unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "full_text::tests::fnv1a64_is_deterministic_and_transient_read_error_does_not_evict",
                    "--nocapture",
                ])
                .env(child, "1")
                .env("BINDERY_CONFIG_DIRECTORY", cfg.path())
                .status()
                .unwrap();
            assert!(status.success());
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
    }
}
