//! Category notes share the metadata transaction for renames and merges.
//! Calibre's custom FTS tokenizer is unavailable in bundled SQLite. Rebuild
//! those indexes on the first note edit using the built-in unicode61 tokenizer.
use crate::{
    Result,
    custom::Column,
    links::{CategoryTable, ExactField},
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

const NOTES_SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS notes_db.notes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    item INTEGER NOT NULL,
    colname TEXT NOT NULL COLLATE NOCASE,
    doc TEXT NOT NULL DEFAULT '',
    searchable_text TEXT NOT NULL DEFAULT '',
    ctime REAL DEFAULT (unixepoch('subsec')),
    mtime REAL DEFAULT (unixepoch('subsec')),
    UNIQUE(item, colname)
);
CREATE INDEX IF NOT EXISTS notes_db.notes_colname_idx ON notes (colname);
CREATE TABLE IF NOT EXISTS notes_db.resources (
    hash TEXT NOT NULL PRIMARY KEY ON CONFLICT FAIL,
    name TEXT NOT NULL UNIQUE ON CONFLICT FAIL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS notes_db.notes_resources_link (
    id INTEGER PRIMARY KEY,
    note INTEGER NOT NULL,
    resource TEXT NOT NULL,
    FOREIGN KEY(note) REFERENCES notes(id),
    FOREIGN KEY(resource) REFERENCES resources(hash),
    UNIQUE(note, resource)
);
CREATE TRIGGER IF NOT EXISTS notes_db.notes_db_resources_delete_trg BEFORE DELETE ON resources
BEGIN
    DELETE FROM notes_resources_link WHERE resource=OLD.hash;
END;
PRAGMA notes_db.user_version=1;
";

const NOTES_FTS_SQL: &str = "
CREATE VIRTUAL TABLE IF NOT EXISTS notes_db.notes_fts USING fts5(searchable_text, content = 'notes', content_rowid = 'id', tokenize = 'unicode61 remove_diacritics 2');
CREATE VIRTUAL TABLE IF NOT EXISTS notes_db.notes_fts_stemmed USING fts5(searchable_text, content = 'notes', content_rowid = 'id', tokenize = 'unicode61 remove_diacritics 2');
CREATE TRIGGER IF NOT EXISTS notes_db.notes_fts_insert_trg AFTER INSERT ON notes
BEGIN
    INSERT INTO notes_fts(rowid, searchable_text) VALUES (NEW.id, NEW.searchable_text);
    INSERT INTO notes_fts_stemmed(rowid, searchable_text) VALUES (NEW.id, NEW.searchable_text);
END;
CREATE TRIGGER IF NOT EXISTS notes_db.notes_db_notes_delete_trg BEFORE DELETE ON notes
BEGIN
    DELETE FROM notes_resources_link WHERE note=OLD.id;
    INSERT INTO notes_fts(notes_fts, rowid, searchable_text) VALUES('delete', OLD.id, OLD.searchable_text);
    INSERT INTO notes_fts_stemmed(notes_fts_stemmed, rowid, searchable_text) VALUES('delete', OLD.id, OLD.searchable_text);
END;
CREATE TRIGGER IF NOT EXISTS notes_db.notes_fts_update_trg AFTER UPDATE ON notes
BEGIN
    INSERT INTO notes_fts(notes_fts, rowid, searchable_text) VALUES('delete', OLD.id, OLD.searchable_text);
    INSERT INTO notes_fts(rowid, searchable_text) VALUES (NEW.id, NEW.searchable_text);
    INSERT INTO notes_fts_stemmed(notes_fts_stemmed, rowid, searchable_text) VALUES('delete', OLD.id, OLD.searchable_text);
    INSERT INTO notes_fts_stemmed(rowid, searchable_text) VALUES (NEW.id, NEW.searchable_text);
    UPDATE notes SET mtime=unixepoch('subsec') WHERE id = OLD.id;
END;
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategoryNote {
    pub field: String,
    pub value: String,
    pub html: String,
    pub plain_text: String,
}

fn notes_db_path(root: &Path) -> Result<PathBuf> {
    crate::journal::path_inside(root, Path::new(".calnotes/notes.db"))
}

fn open_notes_read(root: &Path) -> Result<Option<Connection>> {
    let path = notes_db_path(root)?;
    if !path.try_exists()? {
        return Ok(None);
    }
    let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    Ok(db.table_exists(None, "notes")?.then_some(db))
}

fn attach_notes(db: &Connection, root: &Path, create: bool) -> Result<bool> {
    let path = notes_db_path(root)?;
    if !path.try_exists()? {
        if !create {
            return Ok(false);
        }
        for sub in ["resources", "backup", "retired"] {
            fs::create_dir_all(crate::journal::path_inside(
                root,
                &Path::new(".calnotes").join(sub),
            )?)?;
        }
        // The metadata connection is opened read-write, without SQLITE_OPEN_CREATE.
        fs::File::create_new(&path)?;
    }
    db.execute(
        "ATTACH DATABASE ?1 AS notes_db",
        [rusqlite::types::ValueRef::Text(
            path.as_os_str().as_encoded_bytes(),
        )],
    )?;
    if !db.table_exists(Some("notes_db"), "notes")? {
        if !create {
            return Ok(false);
        }
        db.execute_batch(NOTES_SCHEMA_SQL)?;
        db.execute_batch(NOTES_FTS_SQL)?;
    }
    Ok(true)
}

fn ensure_writable_fts(db: &Connection) -> Result<()> {
    let compatible: i64 = db.query_row(
        "SELECT count(*) FROM notes_db.sqlite_master WHERE type='table'
         AND name IN ('notes_fts', 'notes_fts_stemmed') AND sql LIKE '%unicode61%'
         AND sql NOT LIKE '%porter%'",
        [],
        |r| r.get(0),
    )?;
    if compatible != 2 {
        db.execute_batch(
            "
            DROP TRIGGER IF EXISTS notes_db.notes_fts_insert_trg;
            DROP TRIGGER IF EXISTS notes_db.notes_db_notes_delete_trg;
            DROP TRIGGER IF EXISTS notes_db.notes_fts_update_trg;
            DROP TABLE IF EXISTS notes_db.notes_fts;
            DROP TABLE IF EXISTS notes_db.notes_fts_stemmed;",
        )?;
        db.execute_batch(NOTES_FTS_SQL)?;
        db.execute_batch(
            "
            INSERT INTO notes_db.notes_fts(notes_fts) VALUES('rebuild');
            INSERT INTO notes_db.notes_fts_stemmed(notes_fts_stemmed) VALUES('rebuild');",
        )?;
    }
    Ok(())
}

/// Extract plain text from an HTML note document for `searchable_text` / plain-text views.
pub(crate) fn html_to_plain_text(html: &str) -> String {
    let doc = scraper::Html::parse_fragment(html);
    let mut out = String::new();
    for text in doc.root_element().text() {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(trimmed);
    }
    out
}

fn read_note(
    root: &Path,
    colname: &str,
    ids: impl IntoIterator<Item = i64>,
) -> Result<Option<(String, String)>> {
    let Some(db) = open_notes_read(root)? else {
        return Ok(None);
    };
    let mut stmt = db.prepare(
        "SELECT doc, searchable_text FROM notes WHERE colname=?1 COLLATE NOCASE AND item=?2 AND doc <> ''",
    )?;
    for id in ids {
        if let Some(note) = stmt
            .query_row(params![colname, id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
        {
            return Ok(Some(note));
        }
    }
    Ok(None)
}

/// Read `(doc, searchable_text)` for `(field, item_value)` with exact canonical field resolution
/// and exact case-sensitive item lookup. Returns `Ok(None)` for known non-category fields and
/// `Err` for unknown field names (including singular/plural aliases). Used by GPM `get_note` / `has_note`.
pub(crate) fn get_for_item_on_db_exact(
    db: &Connection,
    field: &str,
    item_value: &str,
) -> Result<Option<(String, String)>> {
    let ExactField::Category(cat) = CategoryTable::resolve_exact_on_db(db, field)? else {
        return Ok(None);
    };
    let Some(root) = db.path().and_then(|p| Path::new(p).parent()) else {
        return Ok(None);
    };
    read_note(root, &cat.colname, cat.find_item_id_exact(db, item_value)?)
}

/// Return whether `(field, item_value)` has a non-empty note (exact canonical field & case-sensitive
/// item lookup; `Ok(false)` on known non-category field, `Err` on unknown field). Used by GPM `has_note(f, v)`.
pub(crate) fn has_note_on_db(db: &Connection, field: &str, item_value: &str) -> Result<bool> {
    Ok(get_for_item_on_db_exact(db, field, item_value)?.is_some())
}

/// Return the display values on `book_id` in `field` that have non-empty notes in `.calnotes/notes.db`
/// (exact canonical field resolution; `Ok(Vec::new())` on known non-category field, `Err` on unknown field).
/// Used by GPM `has_note(field, '')`.
pub(crate) fn book_values_with_notes_on_db(
    db: &Connection,
    book_id: i64,
    field: &str,
) -> Result<Vec<String>> {
    let ExactField::Category(cat) = CategoryTable::resolve_exact_on_db(db, field)? else {
        return Ok(Vec::new());
    };
    let Some(root) = db.path().and_then(|p| Path::new(p).parent()) else {
        return Ok(Vec::new());
    };
    let Some(notes_db) = open_notes_read(root)? else {
        return Ok(Vec::new());
    };
    let items = cat.book_items(db, book_id)?;
    let mut out = Vec::new();
    for (id, display) in items {
        let has: bool = notes_db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM notes WHERE colname=?1 COLLATE NOCASE AND item=?2 AND doc <> '')",
                params![&cat.colname, id],
                |r| r.get(0),
            )?;
        if has {
            out.push(display);
        }
    }
    Ok(out)
}

/// Load `colname -> book_id -> Vec<display_value>` index of all notes for `has_note:` search.
pub(crate) fn load_notes_index(
    db: &Connection,
    columns: &[Column],
) -> BTreeMap<String, BTreeMap<i64, Vec<String>>> {
    let mut index: BTreeMap<String, BTreeMap<i64, Vec<String>>> = BTreeMap::new();
    let Some(root) = db.path().and_then(|p| Path::new(p).parent()) else {
        return index;
    };
    // A damaged optional notes database must not prevent opening the library.
    let Ok(Some(notes_db)) = open_notes_read(root) else {
        return index;
    };
    let Ok(mut stmt) =
        notes_db.prepare("SELECT colname, item FROM notes WHERE doc IS NOT NULL AND doc <> ''")
    else {
        return index;
    };
    let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))) else {
        return index;
    };
    let mut by_col: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    for row in rows.flatten() {
        by_col
            .entry(CategoryTable::normalize_colname(&row.0))
            .or_default()
            .push(row.1);
    }
    for (col, item_ids) in by_col {
        let Some(cat) = CategoryTable::resolve(columns, &col) else {
            continue;
        };
        let sql = format!(
            "SELECT l.book, CAST(t.{} AS TEXT) FROM {} l JOIN {} t ON t.id = l.{} WHERE l.{} = ?1",
            cat.value_col, cat.link_table, cat.table, cat.fk_col, cat.fk_col
        );
        let Ok(mut link_stmt) = db.prepare(&sql) else {
            continue;
        };
        let entry = index.entry(cat.colname.clone()).or_default();
        for item_id in item_ids {
            if let Ok(book_rows) = link_stmt.query_map([item_id], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            }) {
                for (book_id, raw) in book_rows.flatten() {
                    entry
                        .entry(book_id)
                        .or_default()
                        .push(cat.to_display_value(&raw));
                }
            }
        }
    }
    index
}

// Calibre rebuilds notes from these files, including links to embedded resources.
// Stage before committing SQLite so a failed write cannot silently leave an old backup.
#[derive(Default)]
pub(crate) struct Backups {
    replacement: Option<(tempfile::NamedTempFile, PathBuf)>,
    removed: Vec<PathBuf>,
}

fn backup_path(root: &Path, colname: &str, id: i64) -> Result<PathBuf> {
    let path = Path::new(".calnotes/backup")
        .join(colname)
        .join(id.to_string());
    let path = crate::journal::path_inside(root, &path)?;
    if path.try_exists()? && !path.is_file() {
        return Err(format!("Invalid category note backup file at {}", path.display()).into());
    }
    Ok(path)
}

impl Backups {
    fn stage(
        &mut self,
        db: &Connection,
        root: &Path,
        field: &str,
        id: i64,
        value: &str,
    ) -> Result<()> {
        let path = backup_path(root, field, id)?;
        let parent = path.parent().ok_or("Invalid note backup path")?;
        fs::create_dir_all(parent)?;
        let data: String = db.query_row(
            "SELECT doc || ?3 || searchable_text || ?3 ||
                coalesce((SELECT group_concat(resource, char(10)) FROM notes_db.notes_resources_link
                       WHERE note=n.id), '') || ?3 || ?4
             FROM notes_db.notes n WHERE colname=?1 AND item=?2",
            params![field, id, "\0\x1c\0", value],
            |r| r.get(0),
        )?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        temp.write_all(data.as_bytes())?;
        temp.as_file().sync_all()?;
        self.replacement = Some((temp, path));
        Ok(())
    }

    pub(crate) fn publish(self) -> Result<()> {
        if let Some((file, path)) = self.replacement {
            file.persist(path)?;
        }
        for path in self.removed {
            if let Err(e) = fs::remove_file(path)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                return Err(e.into());
            }
        }
        Ok(())
    }
}

fn item_name(db: &Connection, cat: &CategoryTable, id: i64) -> Result<String> {
    let name = db.query_row(
        &format!(
            "SELECT CAST({} AS TEXT) FROM {} WHERE id=?1",
            cat.value_col, cat.table
        ),
        [id],
        |r| r.get::<_, String>(0),
    )?;
    Ok(cat.to_display_value(&name))
}

/// A merge keeps the destination note if present and otherwise moves the first
/// source note. Preserve its row id so links to embedded resources stay valid.
pub(crate) fn change_category(
    db: &Connection,
    root: &Path,
    cat: &CategoryTable,
    sources: &[i64],
    target: Option<i64>,
) -> Result<Backups> {
    let mut backups = Backups::default();
    if !attach_notes(db, root, false)? {
        return Ok(backups);
    }
    let field = &cat.colname;
    let mut destination = if let Some(id) = target {
        let occupied: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM notes_db.notes WHERE colname=?1 AND item=?2 AND doc <> '')",
            params![field, id],
            |r| r.get(0),
        )?;
        (!occupied || sources.contains(&id)).then_some(id)
    } else {
        None
    };
    for &src in sources {
        let Some((doc, text)) = db
            .query_row(
                "SELECT doc, searchable_text FROM notes_db.notes WHERE colname=?1 AND item=?2",
                params![field, src],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?
        else {
            continue;
        };
        ensure_writable_fts(db)?;
        if Some(src) != target {
            backups.removed.push(backup_path(root, field, src)?);
        }
        if !doc.is_empty()
            && let Some(id) = destination.take()
        {
            let name = item_name(db, cat, id)?;
            let body = text
                .split_once('\n')
                .map_or(text.as_str(), |(_, body)| body);
            if src != id {
                db.execute(
                    "DELETE FROM notes_db.notes WHERE colname=?1 AND item=?2 AND doc=''",
                    params![field, id],
                )?;
            }
            db.execute(
                "UPDATE notes_db.notes SET item=?1, searchable_text=?2 WHERE colname=?3 AND item=?4",
                params![id, format!("{name}\n{body}"), field, src],
            )?;
            backups.stage(db, root, field, id, &name)?;
        } else {
            db.execute(
                "DELETE FROM notes_db.notes WHERE colname=?1 AND item=?2",
                params![field, src],
            )?;
        }
    }
    Ok(backups)
}

/// Read the category note for `(field, value)` from `.calnotes/notes.db`.
pub fn get(root: &Path, field: &str, value: &str) -> Result<Option<CategoryNote>> {
    crate::journal::recover(root)?;
    let db = crate::connect_read(root)?;
    let Some(cat) = CategoryTable::resolve_on_db(&db, field)? else {
        return Ok(None);
    };
    let Some((html, searchable)) = read_note(root, &cat.colname, cat.find_item_ids(&db, value)?)?
    else {
        return Ok(None);
    };
    let plain_text = if searchable.trim().is_empty() {
        html_to_plain_text(&html)
    } else {
        searchable
    };
    Ok(Some(CategoryNote {
        field: cat.colname,
        value: value.trim().to_owned(),
        html,
        plain_text,
    }))
}

/// Create, update, or delete (when `html` is blank) the category note for `(field, value)`.
/// Returns `Ok(true)` if the category item existed and the note was saved/deleted,
/// `Ok(false)` if the category item was not found.
pub fn set(
    root: &Path,
    field: &str,
    value: &str,
    html: &str,
    plain_text: Option<&str>,
) -> Result<bool> {
    let trimmed_val = value.trim();
    if trimmed_val.is_empty() {
        return Ok(false);
    }
    crate::journal::recover(root)?;
    let _lock = crate::journal::LibraryLock::take(root)?;
    let mut db = crate::connect(root)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some(cat) = CategoryTable::resolve_on_db(&tx, field)? else {
        return Err(format!("Unsupported category field: {field}").into());
    };
    let ids = cat.find_item_ids(&tx, trimmed_val)?;
    let Some(&item_id) = ids.first() else {
        return Ok(false);
    };
    let trimmed_html = html.trim();
    if trimmed_html.is_empty() {
        let backups = change_category(&tx, root, &cat, &[item_id], None)?;
        tx.commit()?;
        backups.publish()?;
        return Ok(true);
    }
    attach_notes(&tx, root, true)?;
    let name = item_name(&tx, &cat, item_id)?;
    let searchable = match plain_text {
        Some(p) if !p.trim().is_empty() => {
            let trimmed_p = p.trim();
            let already_prefixed = trimmed_p
                .split_once('\n')
                .is_some_and(|(first, _)| first.trim().to_lowercase() == name.to_lowercase());
            if already_prefixed {
                trimmed_p.to_owned()
            } else {
                format!("{name}\n{trimmed_p}")
            }
        }
        _ => {
            let body = html_to_plain_text(trimmed_html);
            if body.is_empty() {
                name.clone()
            } else {
                format!("{name}\n{body}")
            }
        }
    };
    ensure_writable_fts(&tx)?;
    tx.execute(
        "INSERT INTO notes_db.notes(item, colname, doc, searchable_text)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(item, colname) DO UPDATE SET
           doc = excluded.doc,
           searchable_text = excluded.searchable_text",
        params![item_id, &cat.colname, trimmed_html, searchable],
    )?;
    let mut backups = Backups::default();
    backups.stage(&tx, root, &cat.colname, item_id, &name)?;
    tx.commit()?;
    backups.publish()?;
    Ok(true)
}

/// Delete the category note for `(field, value)`.
/// Returns `Ok(true)` if the category item existed, `Ok(false)` otherwise.
pub fn delete(root: &Path, field: &str, value: &str) -> Result<bool> {
    set(root, field, value, "", None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn notes_and_links_crud_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();
        let src = dir.path().join("book.txt");
        fs::write(&src, b"body").unwrap();
        crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "Solaris".into(),
                authors: vec!["Stanisław Lem".into()],
                fields: BTreeMap::from([("tags".into(), "SciFi, Classic".into())]),
                ..Default::default()
            },
        )
        .unwrap();

        // Links CRUD
        assert_eq!(crate::links::get(&lib, "tags", "SciFi").unwrap(), None);
        assert!(crate::links::set(&lib, "tags", "SciFi", "https://example.org/scifi").unwrap());
        assert_eq!(
            crate::links::get(&lib, "tags", "SciFi").unwrap().as_deref(),
            Some("https://example.org/scifi")
        );

        // Notes CRUD (creates .calnotes/notes.db cleanly with unicode61 FTS5)
        assert_eq!(get(&lib, "tags", "SciFi").unwrap(), None);
        assert!(set(&lib, "tags", "SciFi", "<p>Great <b>genre</b></p>", None).unwrap());
        let note = get(&lib, "tags", "SciFi").unwrap().unwrap();
        assert_eq!(note.html, "<p>Great <b>genre</b></p>");
        assert_eq!(note.plain_text, "SciFi\nGreat genre");

        // Verify FTS5 schema uses unicode61 (not porter) and passes integrity-check(1)
        {
            let notes_db = Connection::open(notes_db_path(&lib).unwrap()).unwrap();
            let stemmed_sql: String = notes_db
                .query_row(
                    "SELECT sql FROM sqlite_master WHERE type='table' AND name='notes_fts_stemmed'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(
                stemmed_sql.contains("unicode61 remove_diacritics 2")
                    && !stemmed_sql.to_ascii_lowercase().contains("porter"),
                "{stemmed_sql}"
            );
            notes_db
                .execute(
                    "INSERT INTO notes_fts_stemmed(notes_fts_stemmed, rank) VALUES('integrity-check', 1)",
                    [],
                )
                .unwrap();
            notes_db
                .execute(
                    "INSERT INTO notes_fts(notes_fts, rank) VALUES('integrity-check', 1)",
                    [],
                )
                .unwrap();
        }

        // Update with explicit plain_text prepends "{item}\n" unless already prefixed
        assert!(
            set(
                &lib,
                "tags",
                "SciFi",
                "<p>Updated</p>",
                Some("Updated plain")
            )
            .unwrap()
        );
        let updated = get(&lib, "tags", "SciFi").unwrap().unwrap();
        assert_eq!(updated.html, "<p>Updated</p>");
        assert_eq!(updated.plain_text, "SciFi\nUpdated plain");

        assert!(
            set(
                &lib,
                "tags",
                "SciFi",
                "<p>Prefixed</p>",
                Some("SciFi\nAlready prefixed")
            )
            .unwrap()
        );
        let prefixed = get(&lib, "tags", "SciFi").unwrap().unwrap();
        assert_eq!(prefixed.plain_text, "SciFi\nAlready prefixed");

        // Legacy porter-tokenized notes_fts_stemmed migrates cleanly to unicode61 on next write
        {
            let notes_db = Connection::open(notes_db_path(&lib).unwrap()).unwrap();
            notes_db
                .execute_batch(
                    "DROP TRIGGER IF EXISTS notes_fts_insert_trg;
                     DROP TRIGGER IF EXISTS notes_db_notes_delete_trg;
                     DROP TRIGGER IF EXISTS notes_fts_update_trg;
                     DROP TABLE IF EXISTS notes_fts_stemmed;
                     CREATE VIRTUAL TABLE notes_fts_stemmed USING fts5(searchable_text, content = 'notes', content_rowid = 'id', tokenize = 'porter unicode61 remove_diacritics 2');
                     INSERT INTO notes_fts_stemmed(notes_fts_stemmed) VALUES('rebuild');",
                )
                .unwrap();
        }
        assert!(set(&lib, "tags", "SciFi", "<p>Healed</p>", Some("Healed body")).unwrap());
        {
            let notes_db = Connection::open(notes_db_path(&lib).unwrap()).unwrap();
            let stemmed_sql: String = notes_db
                .query_row(
                    "SELECT sql FROM sqlite_master WHERE type='table' AND name='notes_fts_stemmed'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(
                !stemmed_sql.to_ascii_lowercase().contains("porter"),
                "{stemmed_sql}"
            );
            notes_db
                .execute(
                    "INSERT INTO notes_fts_stemmed(notes_fts_stemmed, rank) VALUES('integrity-check', 1)",
                    [],
                )
                .unwrap();
        }

        // Delete
        assert!(delete(&lib, "tags", "SciFi").unwrap());
        assert_eq!(get(&lib, "tags", "SciFi").unwrap(), None);
        let meta_db = crate::connect_read(&lib).unwrap();
        assert!(!has_note_on_db(&meta_db, "tags", "SciFi").unwrap());

        // A failed read must not open a blank editor for an existing note.
        fs::write(notes_db_path(&lib).unwrap(), b"damaged database").unwrap();
        assert!(get(&lib, "tags", "SciFi").is_err());
        assert!(has_note_on_db(&meta_db, "tags", "SciFi").is_err());
        assert!(crate::library::Library::open(&lib).is_ok());
    }
}
