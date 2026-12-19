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
    // Load each stamp once. Entries left over after the scan are no longer in the library.
    let mut indexed = tx
        .prepare("SELECT book,format,stamp FROM docs")?
        .query_map([], |r| {
            Ok((
                (r.get::<_, i64>(0)?, r.get::<_, String>(1)?),
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<HashMap<_, _>>>()?;
    let mut unreadable = 0;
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
                let text = bindery_formats::searchable_text(&path)?
                    .nfc()
                    .filter(|c| *c != '\u{ad}')
                    .collect();
                Ok(Some((stamp, text)))
            };
            match read() {
                Ok(Some((stamp, text))) => {
                    tx.execute(
                        "DELETE FROM docs WHERE book=? AND format=?",
                        params![book.id, format.name],
                    )?;
                    tx.execute(
                        "INSERT INTO docs(book,format,stamp,searchable_text) VALUES(?,?,?,?)",
                        params![book.id, format.name, stamp, text],
                    )?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_preserves_only_matching_cached_books_and_reports_index_errors() {
        let child = "BINDERY_FTS_TRANSIENT_CHILD";
        if std::env::var_os(child).is_none() {
            let cfg = tempfile::tempdir().unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "full_text::tests::search_preserves_only_matching_cached_books_and_reports_index_errors",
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
}
