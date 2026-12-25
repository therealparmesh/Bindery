//! Catalogue writes use the calibre on-disk schema and a recoverable book-directory swap.
#![forbid(unsafe_code)]
pub mod annotations;
mod author_order;
pub mod automerge;
pub mod bulk;
pub mod catalog;
pub mod check;
mod composite;
pub mod conversion;
pub mod conversion_preferences;
pub mod custom;
pub mod data_files;
pub mod export;
pub mod full_text;
mod journal;
pub mod plugboard;
mod schema;
pub mod template;
mod title_order;
use bindery_formats::languages;
#[path = "../../shared/config.rs"]
mod config;
pub mod library;
mod links;
mod metadata;
mod opf;
pub mod preferences;
pub mod recovery;
pub mod saved;
pub mod search;
#[path = "../../shared/state.rs"]
mod state;
pub mod wireless_sync;
pub use config::file_manager_metadata;
pub use metadata::{
    Import, UNDEFINED_DATE, add, add_checked, add_unless_same_title, attach_format, display_date,
    edit, edit_checked, import_file, is_undefined_datetime, local_today, normalize_datetime,
    normalize_isbn, normalize_pubdate, read_import, remove, remove_format, removed,
    removed_formats, restore_book, restore_format, same_title_editions, sort_authors,
    split_authors, update_duplicate_with_status,
};
use rusqlite::{Connection, OpenFlags, functions::FunctionFlags};
use std::{fs, path::Path};
use uuid::Uuid;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub(crate) fn destination_parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}
pub fn title_sort(title: &str) -> String {
    title_order::TitleOrder::load().sort(title)
}
pub fn title_sort_for_language(title: &str, language: Option<&str>) -> String {
    title_order::TitleOrder::for_language(language).sort(title)
}
pub fn default_author_sort(authors: &[String]) -> String {
    let rules = author_order::AuthorOrder::load();
    authors
        .iter()
        .map(|name| rules.sort(name))
        .collect::<Vec<_>>()
        .join(" & ")
}
fn configure(db: &Connection) -> Result<()> {
    db.busy_timeout(std::time::Duration::from_secs(10))?;
    db.execute_batch("PRAGMA foreign_keys=ON")?;
    let title_order = title_order::TitleOrder::load();
    db.create_scalar_function(
        "title_sort",
        1,
        FunctionFlags::SQLITE_UTF8
            | FunctionFlags::SQLITE_DETERMINISTIC
            | FunctionFlags::SQLITE_INNOCUOUS,
        move |c| Ok(title_order.sort(&c.get::<String>(0)?)),
    )?;
    let author_order = author_order::AuthorOrder::load();
    db.create_scalar_function(
        "author_to_author_sort",
        1,
        FunctionFlags::SQLITE_UTF8
            | FunctionFlags::SQLITE_DETERMINISTIC
            | FunctionFlags::SQLITE_INNOCUOUS,
        move |c| {
            Ok(author_order.sort(
                &c.get::<Option<String>>(0)?
                    .unwrap_or_default()
                    .replace('|', ","),
            ))
        },
    )?;
    db.create_scalar_function(
        "rune_lower",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| Ok(ctx.get::<String>(0)?.to_lowercase()),
    )?;
    db.create_scalar_function(
        "uuid4",
        0,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_INNOCUOUS,
        |_| Ok(Uuid::new_v4().to_string()),
    )?;
    Ok(())
}
fn connect(root: &Path) -> Result<Connection> {
    let mut db = Connection::open_with_flags(
        journal::path_inside(root, Path::new("metadata.db"))?,
        OpenFlags::SQLITE_OPEN_READ_WRITE,
    )?;
    configure(&db)?;
    schema::upgrade(&mut db)?;
    Ok(db)
}
fn connect_read(root: &Path) -> Result<Connection> {
    let path = journal::path_inside(root, Path::new("metadata.db"))?;
    let open = || -> Result<Connection> {
        let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(std::time::Duration::from_secs(10))?;
        Ok(db)
    };
    let db = open()?;
    if !schema::needs_upgrade(&db)? {
        return Ok(db);
    }
    drop(db);
    {
        let _lock = journal::LibraryLock::take(root)?;
        drop(connect(root)?);
    }
    open()
}

fn require_empty_library_folder(root: &Path) -> Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        if !entry.file_type()?.is_file() || !file_manager_metadata(&name) {
            return Err("Choose an empty folder for the new library.".into());
        }
    }
    Ok(())
}

pub fn create(root: &Path) -> Result<()> {
    fs::create_dir_all(root)?;
    let _lock = journal::LibraryLock::take(root)?;
    require_empty_library_folder(root)?;
    let temp = tempfile::NamedTempFile::new_in(root)?;
    let mut db = Connection::open(temp.path())?;
    configure(&db)?;
    let tx = db.transaction()?;
    tx.execute_batch(include_str!("../assets/metadata_sqlite.sql"))?;
    tx.execute(
        "INSERT INTO library_id(uuid) VALUES (?)",
        [Uuid::new_v4().to_string()],
    )?;
    tx.commit()?;
    drop(db);
    temp.persist_noclobber(root.join("metadata.db"))?;
    Ok(())
}

pub fn metadata(root: &Path, id: i64) -> Result<serde_json::Value> {
    metadata_with_definitions(root, id, false)
}

pub fn metadata_with_definitions(
    root: &Path,
    id: i64,
    definitions: bool,
) -> Result<serde_json::Value> {
    journal::recover(root)?;
    let mut db = crate::connect_read(root)?;
    let tx = db.transaction()?;
    let result = read_metadata_fields(&tx, id, definitions)?;
    tx.commit()?;
    Ok(result)
}
pub(crate) fn read_metadata(db: &Connection, id: i64) -> Result<serde_json::Value> {
    read_metadata_fields(db, id, false)
}

pub(crate) fn read_metadata_fields(
    db: &Connection,
    id: i64,
    definitions: bool,
) -> Result<serde_json::Value> {
    let mut data=db.query_row("SELECT b.title,b.uuid,b.path,b.author_sort,b.sort,b.series_index,b.timestamp,b.pubdate,b.last_modified,coalesce(b.has_cover,0),coalesce(s.name,''),coalesce(p.name,''),coalesce(c.text,''),coalesce(r.rating,0) FROM books b LEFT JOIN books_series_link bs ON b.id=bs.book LEFT JOIN series s ON s.id=bs.series LEFT JOIN books_publishers_link bp ON bp.book=b.id LEFT JOIN publishers p ON p.id=bp.publisher LEFT JOIN comments c ON c.book=b.id LEFT JOIN books_ratings_link br ON br.book=b.id LEFT JOIN ratings r ON r.id=br.rating WHERE b.id=?", [id], |r|Ok(serde_json::json!({
        "id":id,"title":r.get::<_,String>(0)?,"uuid":r.get::<_,Option<String>>(1)?,"path":r.get::<_,String>(2)?,"author_sort":r.get::<_,Option<String>>(3)?,"title_sort":r.get::<_,Option<String>>(4)?,"series_index":r.get::<_,f64>(5)?,
        "timestamp":r.get::<_,Option<String>>(6)?,"pubdate":r.get::<_,Option<String>>(7)?,"last_modified":r.get::<_,Option<String>>(8)?,"has_cover":r.get::<_,bool>(9)?,"series":r.get::<_,String>(10)?,"publisher":r.get::<_,String>(11)?,"comments":r.get::<_,String>(12)?,"rating":f64::from(r.get::<_,i32>(13)?)/2.
    })))?;
    data["size"] = db
        .query_row(
            "SELECT max(uncompressed_size) FROM data WHERE book=?",
            [id],
            |r| r.get::<_, Option<i64>>(0),
        )?
        .into();
    let series_name = data["series"].as_str().unwrap_or_default().to_owned();
    data["pages"] = serde_json::Value::Null;
    if let Ok(pages) = db.query_row(
        "SELECT pages FROM books_pages_link WHERE book=?",
        [id],
        |r| r.get::<_, i64>(0),
    ) && pages > 0
    {
        data["pages"] = pages.into();
    }
    if let Ok(ann_count) = db.query_row(
        &format!(
            "SELECT COUNT(*) FROM annotations WHERE book=? AND {} AND {}",
            annotations::STANDARD_ANNOT_TYPES_SQL,
            annotations::ACTIVE_ANNOT_SQL
        ),
        [id],
        |r| r.get::<_, i64>(0),
    ) {
        data["annotation_count"] = ann_count.into();
    }
    for (key, sql) in [
        (
            "authors",
            "SELECT replace(a.name,'|',',') FROM authors a JOIN books_authors_link l ON l.author=a.id WHERE l.book=? ORDER BY l.id",
        ),
        (
            "languages",
            "SELECT a.lang_code FROM languages a JOIN books_languages_link l ON l.lang_code=a.id WHERE l.book=? ORDER BY l.item_order",
        ),
        (
            "tags",
            "SELECT a.name FROM tags a JOIN books_tags_link l ON l.tag=a.id WHERE l.book=? ORDER BY l.id",
        ),
        (
            "formats",
            "SELECT format FROM data WHERE book=? ORDER BY format",
        ),
    ] {
        let mut stmt = db.prepare(sql)?;
        data[key] = serde_json::to_value(
            stmt.query_map([id], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?,
        )?;
    }
    let first_lang = data["languages"]
        .as_array()
        .and_then(|a| a.first())
        .and_then(serde_json::Value::as_str);
    data["series_sort"] = if series_name.is_empty() {
        serde_json::Value::String(String::new())
    } else {
        serde_json::Value::String(title_sort_for_language(&series_name, first_lang))
    };
    let mut stmt = db.prepare("SELECT lower(type),val FROM identifiers WHERE book=?")?;
    data["identifiers"] = serde_json::to_value(
        stmt.query_map([id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<std::collections::BTreeMap<_, _>>>()?,
    )?;
    let columns = custom::columns(db)?;
    for col in &columns {
        let (value, index) = if col.kind == "composite" {
            (serde_json::Value::Null, serde_json::Value::Null)
        } else {
            col.read(db, id)?
        };
        if definitions {
            let mut definition = col.opf(value.clone(), index.clone());
            if let Some(fields) = definition.as_object_mut() {
                let multiple = fields.remove("is_multiple2").unwrap_or_default();
                fields.insert("is_multiple".into(), multiple);
            }
            data["user_metadata"][&col.key] = definition;
        }
        if col.kind == "series" {
            data[format!("{}_index", col.key)] = index;
        }
        data[&col.key] = value;
    }
    if columns.iter().any(|c| c.kind == "composite") {
        composite::evaluate(&mut data, &columns, &template::Stored::read(db)?);
    }
    Ok(data)
}

/// Refresh `metadata.opf` sidecars (including stock Calibre `calibre:annotation` backups)
/// under the same writer lock used by native metadata edits.
pub fn backup_metadata(root: &Path, all: bool) -> Result<Vec<(i64, String)>> {
    journal::recover(root)?;
    let _lock = journal::LibraryLock::take(root)?;
    let mut db = connect(root)?;
    let track_annotations: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='annotations_dirtied')",
        [], |r| r.get(0)
    )?;
    let sql = if all {
        "SELECT id FROM books ORDER BY id"
    } else if track_annotations {
        "SELECT id FROM books WHERE id IN (SELECT book FROM metadata_dirtied UNION SELECT book FROM annotations_dirtied) ORDER BY id"
    } else {
        "SELECT b.id FROM books b JOIN metadata_dirtied d ON d.book=b.id ORDER BY b.id"
    };
    let ids = db
        .prepare(sql)?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    let mut saved = Vec::new();
    for id in ids {
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let (dir, title): (String, String) =
            tx.query_row("SELECT path,title FROM books WHERE id=?", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        let dir = journal::path_inside(root, Path::new(&dir))?;
        opf::save(&tx, id, &dir)?;
        #[cfg(unix)]
        fs::File::open(dir)?.sync_all()?;
        tx.execute("DELETE FROM metadata_dirtied WHERE book=?", [id])?;
        if track_annotations {
            tx.execute("DELETE FROM annotations_dirtied WHERE book=?", [id])?;
        }
        tx.commit()?;
        saved.push((id, title));
    }
    // Only clear orphan rows here. A different writer may have dirtied a book
    // again after its individual backup transaction committed.
    if track_annotations {
        db.execute(
            "DELETE FROM annotations_dirtied WHERE book NOT IN (SELECT id FROM books)",
            [],
        )?;
    }
    db.execute(
        "DELETE FROM metadata_dirtied WHERE book NOT IN (SELECT id FROM books)",
        [],
    )?;
    recovery::backup_settings(&db, root)?;
    Ok(saved)
}

pub fn backup_opf(root: &Path, id: i64) -> Result<Vec<u8>> {
    journal::recover(root)?;
    let mut db = crate::connect_read(root)?;
    let db = db.transaction()?;
    let dir: String = db.query_row("SELECT path FROM books WHERE id=?", [id], |r| r.get(0))?;
    opf::bytes(&db, id, &journal::path_inside(root, Path::new(&dir))?)
}

#[cfg(test)]
pub(crate) fn run_with_isolated_config(test_name: &str, child_env: &str) -> bool {
    if std::env::var_os(child_env).is_some() {
        return true;
    }
    let root = tempfile::tempdir().unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test_name, "--nocapture"])
        .env(child_env, "1")
        .env("BINDERY_CONFIG_DIRECTORY", root.path().join("cfg"))
        .status()
        .unwrap();
    assert!(status.success(), "{test_name} failed in isolated child");
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    #[test]
    fn annotation_count_filters_user_types_and_handles_invalid_json() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        create(&root).unwrap();
        let src = dir.path().join("book.txt");
        fs::write(&src, b"body").unwrap();
        let id = add(
            &root,
            &src,
            &Import {
                title: "Notes".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
        )
        .unwrap();

        {
            let db = connect(&root).unwrap();
            for (annot_id, annot_type, annot_data) in [
                ("a1", "highlight", r#"{"removed": false}"#),
                ("a2", "Bookmark", r#"{}"#),
                ("a3", "note", "not-valid-json"),
                ("a4", "underline", r#"{"removed": true}"#),
                ("a5", "last-read", r#"{"cfi": "/2/4"}"#),
            ] {
                db.execute(
                    "INSERT INTO annotations(book, format, user_type, user, timestamp, annot_id, annot_type, annot_data)
                     VALUES(?1, 'TXT', 'local', 'viewer', 1.0, ?2, ?3, ?4)",
                    params![id, annot_id, annot_type, annot_data],
                )
                .unwrap();
            }
        }

        let meta = metadata(&root, id).unwrap();
        assert_eq!(meta["annotation_count"], 3);
    }

    #[test]
    fn metadata_lowercases_mixed_case_identifier_types() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        create(&root).unwrap();
        let src = dir.path().join("book.txt");
        fs::write(&src, b"body").unwrap();
        let id = add(
            &root,
            &src,
            &Import {
                title: "Book".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
        )
        .unwrap();

        {
            let db = connect(&root).unwrap();
            db.execute(
                "INSERT INTO identifiers(book, type, val) VALUES (?1, 'ISBN', '9780140449136'), (?1, 'DOI', '10.1234/abc')",
                [id],
            )
            .unwrap();
        }

        let meta = metadata(&root, id).unwrap();
        assert_eq!(meta["identifiers"]["isbn"], "9780140449136");
        assert_eq!(meta["identifiers"]["doi"], "10.1234/abc");
        assert!(meta["identifiers"].get("ISBN").is_none());
    }

    #[test]
    fn schema_18_migration_keeps_hyphenated_leading_zero_isbns() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE books (id INTEGER PRIMARY KEY, isbn TEXT);
             INSERT INTO books(id, isbn) VALUES
               (1, '0-14-044913-2'),
               (2, '0140449132'),
               (3, '978-0-14-044913-6'),
               (4, ''),
               (5, '   '),
               (6, NULL);",
        )
        .unwrap();
        db.execute_batch(include_str!("schema/18.sql")).unwrap();

        let mut stmt = db
            .prepare("SELECT book, type, val FROM identifiers ORDER BY book")
            .unwrap();
        let rows: Vec<(i64, String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            rows,
            vec![
                (1, "isbn".into(), "0-14-044913-2".into()),
                (2, "isbn".into(), "0140449132".into()),
                (3, "isbn".into(), "978-0-14-044913-6".into()),
            ]
        );
    }
}
