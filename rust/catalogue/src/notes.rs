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
    collections::{BTreeMap, BTreeSet},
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
CREATE VIRTUAL TABLE IF NOT EXISTS notes_db.notes_fts_stemmed USING fts5(searchable_text, content = 'notes', content_rowid = 'id', tokenize = 'porter unicode61 remove_diacritics 2');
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
    db.busy_timeout(std::time::Duration::from_secs(5))?;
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

fn ensure_writable_fts_in(db: &Connection, prefix: &str) -> Result<()> {
    let compatible: bool = db.query_row(
        &format!(
            "SELECT EXISTS(
                SELECT 1 FROM {prefix}sqlite_master
                WHERE type='table' AND name='notes_fts'
                  AND sql LIKE '%unicode61%' AND sql NOT LIKE '%porter%' AND sql NOT LIKE '%calibre%'
            ) AND EXISTS(
                SELECT 1 FROM {prefix}sqlite_master
                WHERE type='table' AND name='notes_fts_stemmed'
                  AND sql LIKE '%porter%' AND sql LIKE '%unicode61%' AND sql NOT LIKE '%calibre%'
            )"
        ),
        [],
        |r| r.get(0),
    )?;
    if !compatible {
        db.execute_batch(&format!(
            "
            DROP TRIGGER IF EXISTS {prefix}notes_fts_insert_trg;
            DROP TRIGGER IF EXISTS {prefix}notes_db_notes_delete_trg;
            DROP TRIGGER IF EXISTS {prefix}notes_fts_update_trg;
            DROP TABLE IF EXISTS {prefix}notes_fts;
            DROP TABLE IF EXISTS {prefix}notes_fts_stemmed;"
        ))?;
        let fts_sql = if prefix == "notes_db." {
            NOTES_FTS_SQL.to_owned()
        } else {
            NOTES_FTS_SQL.replace("notes_db.", prefix)
        };
        db.execute_batch(&fts_sql)?;
        db.execute_batch(&format!(
            "
            INSERT INTO {prefix}notes_fts(notes_fts) VALUES('rebuild');
            INSERT INTO {prefix}notes_fts_stemmed(notes_fts_stemmed) VALUES('rebuild');"
        ))?;
    }
    Ok(())
}

fn ensure_writable_fts(db: &Connection) -> Result<()> {
    ensure_writable_fts_in(db, "notes_db.")
}

fn collect_plain_text(el_ref: scraper::ElementRef<'_>, out: &mut String) {
    if matches!(
        el_ref.value().name().to_ascii_lowercase().as_str(),
        "head" | "title" | "style" | "script"
    ) {
        return;
    }
    for child in el_ref.children() {
        match child.value() {
            scraper::Node::Text(text) => {
                let trimmed = text.text.trim();
                if !trimmed.is_empty() {
                    if !out.is_empty() {
                        out.push(' ');
                    }
                    out.push_str(trimmed);
                }
            }
            scraper::Node::Element(_) => {
                if let Some(child_el) = scraper::ElementRef::wrap(child) {
                    collect_plain_text(child_el, out);
                }
            }
            _ => {}
        }
    }
}

/// Extract plain text from an HTML note document for `searchable_text` / plain-text views,
/// excluding `<head>`, `<title>`, `<style>`, and `<script>` content.
pub(crate) fn html_to_plain_text(html: &str) -> String {
    let doc = scraper::Html::parse_fragment(html);
    let mut out = String::new();
    collect_plain_text(doc.root_element(), &mut out);
    out
}

fn parse_calres_hash(url: &str) -> Option<String> {
    let trimmed = url.trim();
    let rest = trimmed
        .get(..9)
        .filter(|p| p.eq_ignore_ascii_case("calres://"))
        .map(|_| &trimmed[9..])?;
    let core = rest.split(['?', '#']).next().unwrap_or(rest);
    if let Some((alg, digest)) = core.split_once('/') {
        let alg = alg.trim();
        let digest = digest.trim().trim_matches('/');
        if !alg.is_empty() && !digest.is_empty() {
            return Some(format!("{alg}:{digest}"));
        }
    } else if let Some((alg, digest)) = core.split_once(':') {
        let alg = alg.trim();
        let digest = digest.trim();
        if !alg.is_empty() && !digest.is_empty() {
            return Some(format!("{alg}:{digest}"));
        }
    }
    None
}

fn extract_calres_hashes(html: &str) -> BTreeSet<String> {
    let doc = scraper::Html::parse_fragment(html);
    let mut hashes = BTreeSet::new();
    for node in doc.tree.nodes() {
        if let scraper::Node::Element(el) = node.value() {
            for (_, val) in el.attrs() {
                if let Some(hash) = parse_calres_hash(val) {
                    hashes.insert(hash);
                }
            }
        }
    }
    hashes
}

fn reconcile_note_resources(
    db: &Connection,
    note_id: i64,
    old_html: Option<&str>,
    new_html: &str,
) -> Result<()> {
    let old_referenced = old_html.map(extract_calres_hashes).unwrap_or_default();
    let referenced = extract_calres_hashes(new_html);
    // Only unlink resources that were referenced inline in `old_html` via `calres://`
    // and removed in `new_html`; preserve external attachments Calibre linked directly
    // via `set_notes_for(..., resource_hashes=...)` that do not appear in the HTML.
    for resource in old_referenced {
        if !referenced.contains(&resource) {
            db.execute(
                "DELETE FROM notes_db.notes_resources_link WHERE note = ?1 AND resource = ?2",
                params![note_id, resource],
            )?;
        }
    }
    for hash in referenced {
        let exists: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM notes_db.resources WHERE hash = ?1)",
            [&hash],
            |r| r.get(0),
        )?;
        if exists {
            db.execute(
                "INSERT OR IGNORE INTO notes_db.notes_resources_link(note, resource) VALUES (?1, ?2)",
                params![note_id, hash],
            )?;
        }
    }
    Ok(())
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
    if cat.is_rating {
        return Ok(None);
    }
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
    if cat.is_rating {
        return Ok(Vec::new());
    }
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
        let Some(cat) = CategoryTable::resolve(columns, &col).filter(|c| !c.is_rating) else {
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

fn resource_paths(root: &Path, hash: &str) -> Option<(PathBuf, PathBuf)> {
    let (alg, digest) = hash.split_once(':')?;
    let alg = alg.trim();
    let digest = digest.trim();
    if alg.is_empty() || digest.len() < 2 {
        return None;
    }
    let prefix: String = digest.chars().take(2).collect();
    let base = Path::new(".calnotes/resources").join(&prefix);
    let data_path =
        crate::journal::path_inside(root, &base.join(format!("{alg}-{digest}"))).ok()?;
    let meta_path =
        crate::journal::path_inside(root, &base.join(format!("{alg}-{digest}.metadata"))).ok()?;
    Some((data_path, meta_path))
}

fn remove_file_if_exists(path: &Path) -> Result<()> {
    if let Err(e) = fs::remove_file(path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(e.into());
    }
    Ok(())
}

fn remove_dir_if_exists(path: &Path) -> Result<()> {
    if let Err(e) = fs::remove_dir_all(path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(e.into());
    }
    Ok(())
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
            remove_file_if_exists(&path)?;
        }
        Ok(())
    }
}

/// Category item IDs deleted during a `metadata.db` write transaction whose
/// `.calnotes/notes.db` rows and `.calnotes/backup/` files must be removed
/// once the transaction commits.
#[derive(Default, Debug)]
pub(crate) struct PrunedItems(BTreeMap<String, BTreeSet<i64>>);

impl PrunedItems {
    pub(crate) fn record(&mut self, colname: &str, ids: impl IntoIterator<Item = i64>) {
        let mut iter = ids.into_iter().peekable();
        if iter.peek().is_some() {
            self.0
                .entry(CategoryTable::normalize_colname(colname))
                .or_default()
                .extend(iter);
        }
    }

    pub(crate) fn cleanup_locked(
        self,
        root: &Path,
        lock: &crate::journal::LibraryLock,
    ) -> Result<()> {
        if self.0.is_empty() {
            return Ok(());
        }
        delete_items_map_locked(root, &self.0, lock)
    }
}

fn delete_note_ids_in_tx(
    tx: &Connection,
    root: &Path,
    note_ids: &[i64],
    removed_files: &mut Vec<PathBuf>,
) -> Result<()> {
    if note_ids.is_empty() {
        return Ok(());
    }
    ensure_writable_fts_in(tx, "")?;
    let has_links = tx.table_exists(None, "notes_resources_link")?;
    let has_resources = tx.table_exists(None, "resources")?;
    let mut old_resources = BTreeSet::new();
    if has_links {
        let mut res_stmt =
            tx.prepare("SELECT resource FROM notes_resources_link WHERE note = ?1")?;
        for &note_id in note_ids {
            for r in res_stmt.query_map([note_id], |row| row.get::<_, String>(0))? {
                old_resources.insert(r?);
            }
        }
        let mut del_link = tx.prepare("DELETE FROM notes_resources_link WHERE note = ?1")?;
        for &note_id in note_ids {
            del_link.execute([note_id])?;
        }
    }
    {
        let mut del_note = tx.prepare("DELETE FROM notes WHERE id = ?1")?;
        for &note_id in note_ids {
            del_note.execute([note_id])?;
        }
    }
    if has_links && has_resources && !old_resources.is_empty() {
        let mut still_used =
            tx.prepare("SELECT EXISTS(SELECT 1 FROM notes_resources_link WHERE resource = ?1)")?;
        let mut del_res = tx.prepare("DELETE FROM resources WHERE hash = ?1")?;
        for hash in old_resources {
            let referenced: bool = still_used.query_row([&hash], |r| r.get(0))?;
            if !referenced {
                del_res.execute([&hash])?;
                if let Some((data_path, meta_path)) = resource_paths(root, &hash) {
                    removed_files.push(data_path);
                    removed_files.push(meta_path);
                }
            }
        }
    }
    Ok(())
}

fn delete_items_map_locked(
    root: &Path,
    pruned: &BTreeMap<String, BTreeSet<i64>>,
    _lock: &crate::journal::LibraryLock,
) -> Result<()> {
    if pruned.is_empty() {
        return Ok(());
    }
    let calnotes = crate::journal::path_inside(root, Path::new(".calnotes"))?;
    if !calnotes.try_exists()? {
        return Ok(());
    }
    let mut removed_files = Vec::new();
    let db_path = notes_db_path(root)?;
    if db_path.try_exists()? {
        let mut db = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.table_exists(None, "notes")? {
            let mut note_ids = Vec::new();
            {
                let mut find = tx.prepare(
                    "SELECT id FROM notes WHERE colname = ?1 COLLATE NOCASE AND item = ?2",
                )?;
                for (colname, ids) in pruned {
                    for &id in ids {
                        if let Some(note_id) = find
                            .query_row(params![colname, id], |r| r.get(0))
                            .optional()?
                        {
                            note_ids.push(note_id);
                        }
                    }
                }
            }
            delete_note_ids_in_tx(&tx, root, &note_ids, &mut removed_files)?;
            tx.commit()?;
        }
    }
    for (colname, ids) in pruned {
        for &id in ids {
            let path = backup_path(root, colname, id)?;
            remove_file_if_exists(&path)?;
        }
    }
    for path in removed_files {
        remove_file_if_exists(&path)?;
    }
    Ok(())
}

/// Remove orphaned category notes and backup files for deleted item IDs in `field`
/// while holding the same `LibraryLock` that guarded the `metadata.db` commit.
/// Never creates `.calnotes/`.
pub(crate) fn delete_items_locked(
    root: &Path,
    field: &str,
    ids: &[i64],
    lock: &crate::journal::LibraryLock,
) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let mut pruned = PrunedItems::default();
    pruned.record(field, ids.iter().copied());
    pruned.cleanup_locked(root, lock)
}

/// Remove all category notes, unreferenced resources, and backup files for a deleted field
/// (e.g. a deleted custom column `#genre`) while holding the same `LibraryLock` that guarded
/// the `metadata.db` commit. Never creates `.calnotes/`.
pub(crate) fn delete_field_locked(
    root: &Path,
    field: &str,
    _lock: &crate::journal::LibraryLock,
) -> Result<()> {
    let colname = CategoryTable::normalize_colname(field);
    if colname.is_empty() {
        return Ok(());
    }
    let calnotes = crate::journal::path_inside(root, Path::new(".calnotes"))?;
    if !calnotes.try_exists()? {
        return Ok(());
    }
    let mut removed_files = Vec::new();
    let db_path = notes_db_path(root)?;
    if db_path.try_exists()? {
        let mut db = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.table_exists(None, "notes")? {
            let note_ids: Vec<i64> = {
                let mut find =
                    tx.prepare("SELECT id FROM notes WHERE colname = ?1 COLLATE NOCASE")?;
                find.query_map([&colname], |r| r.get(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?
            };
            delete_note_ids_in_tx(&tx, root, &note_ids, &mut removed_files)?;
            tx.commit()?;
        }
    }
    let backup_dir =
        crate::journal::path_inside(root, &Path::new(".calnotes/backup").join(&colname))?;
    if backup_dir.try_exists()? {
        if backup_dir.is_dir() {
            remove_dir_if_exists(&backup_dir)?;
        } else {
            remove_file_if_exists(&backup_dir)?;
        }
    }
    for path in removed_files {
        remove_file_if_exists(&path)?;
    }
    Ok(())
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
    let field = &cat.colname;
    let backup_root = crate::journal::path_inside(root, Path::new(".calnotes/backup"))?;
    let has_backup_root = backup_root.try_exists()?;
    if !attach_notes(db, root, false)? {
        if has_backup_root {
            for &src in sources {
                if Some(src) != target {
                    backups.removed.push(backup_path(root, field, src)?);
                }
            }
        }
        return Ok(backups);
    }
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
    let mut deleted_resources = BTreeSet::new();
    for &src in sources {
        if Some(src) != target && has_backup_root {
            backups.removed.push(backup_path(root, field, src)?);
        }
        let Some((note_id, doc, text)) = db
            .query_row(
                "SELECT id, doc, searchable_text FROM notes_db.notes WHERE colname=?1 AND item=?2",
                params![field, src],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?
        else {
            continue;
        };
        ensure_writable_fts(db)?;
        if !doc.is_empty()
            && let Some(id) = destination.take()
        {
            let name = item_name(db, cat, id)?;
            let body = match text.split_once('\n') {
                Some((_, body)) => body.to_owned(),
                None => html_to_plain_text(&doc),
            };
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
            if db.table_exists(Some("notes_db"), "notes_resources_link")? {
                let mut res_stmt = db.prepare(
                    "SELECT resource FROM notes_db.notes_resources_link WHERE note = ?1",
                )?;
                for r in res_stmt.query_map([note_id], |row| row.get::<_, String>(0))? {
                    deleted_resources.insert(r?);
                }
            }
            db.execute(
                "DELETE FROM notes_db.notes WHERE colname=?1 AND item=?2",
                params![field, src],
            )?;
        }
    }
    if !deleted_resources.is_empty()
        && db.table_exists(Some("notes_db"), "notes_resources_link")?
        && db.table_exists(Some("notes_db"), "resources")?
    {
        let mut still_used = db.prepare(
            "SELECT EXISTS(SELECT 1 FROM notes_db.notes_resources_link WHERE resource = ?1)",
        )?;
        let mut del_res = db.prepare("DELETE FROM notes_db.resources WHERE hash = ?1")?;
        for hash in deleted_resources {
            let referenced: bool = still_used.query_row([&hash], |r| r.get(0))?;
            if !referenced {
                del_res.execute([&hash])?;
                if let Some((data_path, meta_path)) = resource_paths(root, &hash) {
                    backups.removed.push(data_path);
                    backups.removed.push(meta_path);
                }
            }
        }
    }
    Ok(backups)
}

/// Resolve a category item's display value from its database row ID, returning `Ok(None)`
/// if `field` is unsupported/rating or `item_id` does not exist.
pub fn item_value(root: &Path, field: &str, item_id: i64) -> Result<Option<String>> {
    crate::journal::recover(root)?;
    let db = crate::connect_read(root)?;
    let Some(cat) = CategoryTable::resolve_on_db(&db, field)?.filter(|c| !c.is_rating) else {
        return Ok(None);
    };
    match item_name(&db, &cat, item_id) {
        Ok(name) => Ok(Some(name)),
        Err(e)
            if e.downcast_ref::<rusqlite::Error>()
                .is_some_and(|re| matches!(re, rusqlite::Error::QueryReturnedNoRows)) =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// Read the category note for `(field, value)` from `.calnotes/notes.db`.
pub fn get(root: &Path, field: &str, value: &str) -> Result<Option<CategoryNote>> {
    crate::journal::recover(root)?;
    let db = crate::connect_read(root)?;
    let Some(cat) = CategoryTable::resolve_on_db(&db, field)?.filter(|c| !c.is_rating) else {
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
    if cat.is_rating {
        return Err(format!("Category {field} does not support notes").into());
    }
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
        _ => format!("{name}\n{}", html_to_plain_text(trimmed_html)),
    };
    ensure_writable_fts(&tx)?;
    let old_doc: Option<String> = tx
        .query_row(
            "SELECT doc FROM notes_db.notes WHERE colname = ?1 AND item = ?2",
            params![&cat.colname, item_id],
            |r| r.get(0),
        )
        .optional()?;
    tx.execute(
        "INSERT INTO notes_db.notes(item, colname, doc, searchable_text)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(item, colname) DO UPDATE SET
           doc = excluded.doc,
           searchable_text = excluded.searchable_text",
        params![item_id, &cat.colname, trimmed_html, searchable],
    )?;
    let note_id: i64 = tx.query_row(
        "SELECT id FROM notes_db.notes WHERE colname = ?1 AND item = ?2",
        params![&cat.colname, item_id],
        |r| r.get(0),
    )?;
    reconcile_note_resources(&tx, note_id, old_doc.as_deref(), trimmed_html)?;
    let mut backups = Backups::default();
    backups.stage(&tx, root, &cat.colname, item_id, &name)?;
    tx.commit()?;
    backups.publish()?;
    Ok(true)
}

/// Staged `.calnotes/notes.db` rebuild produced during library recovery.
pub(crate) struct RebuiltNotes {
    staged_db: PathBuf,
    backup_rewrites: std::collections::BTreeMap<PathBuf, Vec<u8>>,
    stale_backups: Vec<PathBuf>,
}

impl RebuiltNotes {
    /// Atomically swap the rebuilt `notes.db` into `<root>/.calnotes/notes.db`,
    /// removing any stale SQLite sidecars and updating `.calnotes/backup/` IDs.
    pub(crate) fn commit(self, root: &Path) -> Result<()> {
        let dest = notes_db_path(root)?;
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        for suffix in ["-wal", "-journal", "-shm"] {
            let sidecar = PathBuf::from(format!("{}{suffix}", dest.display()));
            if let Err(e) = fs::remove_file(&sidecar)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                return Err(e.into());
            }
        }
        fs::File::options()
            .write(true)
            .open(&self.staged_db)?
            .sync_all()?;
        fs::rename(&self.staged_db, &dest)?;
        let mut rewritten_paths = Vec::with_capacity(self.backup_rewrites.len());
        for (path, data) in self.backup_rewrites {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
                let mut temp = tempfile::NamedTempFile::new_in(parent)?;
                temp.write_all(&data)?;
                temp.as_file().sync_all()?;
                temp.persist(&path)?;
                rewritten_paths.push(path);
            }
        }
        for stale in self.stale_backups {
            // On case-insensitive filesystems (macOS/Windows), a backup discovered
            // under different directory casing (e.g. `Tags/1` vs `tags/1`) can alias
            // a freshly written backup path. Never unlink an active rewritten file.
            if rewritten_paths
                .iter()
                .any(|kept| same_file::is_same_file(kept, &stale).unwrap_or(false))
            {
                continue;
            }
            if let Err(e) = fs::remove_file(&stale)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                return Err(e.into());
            }
        }
        Ok(())
    }
}

/// Rebuild `.calnotes/notes.db` from `.calnotes/backup/` and `.calnotes/resources/`
/// against the newly restored `metadata.db` so category notes re-attach to the
/// newly assigned category item IDs. Returns `Ok(None)` if `.calnotes` is absent.
pub(crate) fn rebuild_from_backups(
    meta_db: &Connection,
    root: &Path,
    stage_dir: &Path,
    problems: &mut Vec<String>,
) -> Result<Option<RebuiltNotes>> {
    let calnotes = crate::journal::path_inside(root, Path::new(".calnotes"))?;
    let backup_dir = calnotes.join("backup");
    if !calnotes.is_dir() || (!backup_dir.is_dir() && !calnotes.join("notes.db").is_file()) {
        return Ok(None);
    }

    let staged_db = stage_dir.join("notes.db");
    fs::File::create_new(&staged_db)?;
    let mut notes_conn = Connection::open(&staged_db)?;
    notes_conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    {
        let tx = notes_conn.transaction()?;
        tx.execute_batch(&NOTES_SCHEMA_SQL.replace("notes_db.", ""))?;
        tx.execute_batch(&NOTES_FTS_SQL.replace("notes_db.", ""))?;

        // Populate resources from `.calnotes/resources/<prefix>/<alg>-<hex>` (matching Calibre's
        // `Notes.restore`, which iterates resource data files directly and falls back to "unnamed"
        // when the optional `.metadata` sidecar is missing).
        let mut known_resources = BTreeSet::new();
        let mut used_names = BTreeSet::new();
        let res_root = calnotes.join("resources");
        if res_root.is_dir() {
            let mut subdirs: Vec<PathBuf> = fs::read_dir(&res_root)?
                .filter_map(|e| e.ok())
                .filter(|e| {
                    e.file_type().is_ok_and(|ft| ft.is_dir())
                        && !crate::config::file_manager_metadata(&e.file_name())
                        && e.file_name().to_str().is_some_and(|n| !n.starts_with('.'))
                })
                .map(|e| e.path())
                .collect();
            subdirs.sort();
            for sub_path in subdirs {
                let mut entries: Vec<PathBuf> = fs::read_dir(&sub_path)?
                    .filter_map(|e| e.ok())
                    .filter(|e| e.file_type().is_ok_and(|ft| ft.is_file()))
                    .map(|e| e.path())
                    .collect();
                entries.sort();
                for entry_path in entries {
                    let Some(fname_str) = entry_path.file_name().and_then(|f| f.to_str()) else {
                        continue;
                    };
                    if fname_str.starts_with('.')
                        || crate::config::file_manager_metadata(std::ffi::OsStr::new(fname_str))
                        || fname_str.ends_with(".metadata")
                    {
                        continue;
                    }
                    let Some((alg, digest)) = fname_str.split_once('-') else {
                        continue;
                    };
                    if alg.is_empty() || digest.is_empty() {
                        continue;
                    }
                    let hash = format!("{alg}:{digest}");
                    if known_resources.contains(&hash) {
                        continue;
                    }
                    let meta_path = sub_path.join(format!("{fname_str}.metadata"));
                    let raw_name = fs::read(&meta_path)
                        .ok()
                        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                        .and_then(|v| v.get("name")?.as_str().map(str::to_owned))
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "unnamed".to_owned());
                    let unique_name = if used_names.insert(raw_name.clone()) {
                        raw_name
                    } else {
                        let short: String = digest.chars().take(8).collect();
                        let candidate = match raw_name.rsplit_once('.') {
                            Some((base, ext)) if !base.is_empty() && !ext.is_empty() => {
                                format!("{base}-{short}.{ext}")
                            }
                            _ => format!("{raw_name}-{short}"),
                        };
                        if used_names.insert(candidate.clone()) {
                            candidate
                        } else {
                            let mut suffix = 2u32;
                            loop {
                                let alt = format!("{candidate}-{suffix}");
                                if used_names.insert(alt.clone()) {
                                    break alt;
                                }
                                suffix += 1;
                            }
                        }
                    };
                    if tx
                        .execute(
                            "INSERT OR IGNORE INTO resources(hash, name) VALUES (?1, ?2)",
                            params![&hash, &unique_name],
                        )
                        .is_ok_and(|rows| rows > 0)
                    {
                        known_resources.insert(hash);
                    }
                }
            }
        }

        let mut backup_rewrites = std::collections::BTreeMap::new();
        let mut kept_backups = BTreeSet::new();
        let mut migrated_backups = Vec::new();

        if backup_dir.is_dir() {
            let mut col_dirs: Vec<(String, PathBuf)> = Vec::new();
            for entry in fs::read_dir(&backup_dir)? {
                let entry = entry?;
                let os_name = entry.file_name();
                let name = os_name.to_string_lossy().into_owned();
                if entry.file_type()?.is_dir()
                    && !name.starts_with('.')
                    && !crate::config::file_manager_metadata(&os_name)
                {
                    col_dirs.push((name, entry.path()));
                }
            }
            col_dirs.sort_by(|a, b| a.0.cmp(&b.0));

            for (raw_col, col_path) in col_dirs {
                let mut files: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
                for entry in fs::read_dir(&col_path)? {
                    let entry = entry?;
                    let os_name = entry.file_name();
                    let name = os_name.to_string_lossy();
                    if entry.file_type()?.is_file()
                        && !name.starts_with('.')
                        && !crate::config::file_manager_metadata(&os_name)
                    {
                        let mtime = entry
                            .metadata()
                            .ok()
                            .and_then(|m| m.modified().ok())
                            .unwrap_or(std::time::UNIX_EPOCH);
                        files.push((mtime, entry.path()));
                    }
                }
                files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                let Some(cat) =
                    CategoryTable::resolve_on_db(meta_db, &raw_col)?.filter(|c| !c.is_rating)
                else {
                    continue;
                };
                for (_, file) in files {
                    let raw = match fs::read_to_string(&file) {
                        Ok(s) => s,
                        Err(e) => {
                            problems.push(format!("Note backup {}: {e}", file.display()));
                            continue;
                        }
                    };
                    let mut parts = raw.splitn(4, "\0\x1c\0");
                    let (Some(doc), Some(old_searchable), Some(res_lines), maybe_item_val) =
                        (parts.next(), parts.next(), parts.next(), parts.next())
                    else {
                        problems.push(format!(
                            "Note backup {}: unrecognized format",
                            file.display()
                        ));
                        continue;
                    };
                    let item_val = maybe_item_val
                        .unwrap_or_else(|| old_searchable.split('\n').next().unwrap_or(""));
                    if item_val.is_empty() {
                        continue;
                    }
                    let trimmed_doc = doc.trim();
                    if trimmed_doc.is_empty() {
                        continue;
                    }
                    let new_id = match cat.find_item_id_exact(meta_db, item_val)? {
                        Some(id) => Some(id),
                        None => cat.find_item_ids(meta_db, item_val)?.first().copied(),
                    };
                    let Some(new_id) = new_id else {
                        continue;
                    };
                    let display_name = item_name(meta_db, &cat, new_id)?;
                    let body = match old_searchable.split_once('\n') {
                        Some((_, b)) => b.to_owned(),
                        None => html_to_plain_text(trimmed_doc),
                    };
                    let searchable = format!("{display_name}\n{body}");
                    tx.execute(
                        "INSERT INTO notes(item, colname, doc, searchable_text)
                         VALUES (?1, ?2, ?3, ?4)
                         ON CONFLICT(item, colname) DO UPDATE SET
                           doc = excluded.doc,
                           searchable_text = excluded.searchable_text",
                        params![new_id, &cat.colname, trimmed_doc, &searchable],
                    )?;
                    let note_id: i64 = tx.query_row(
                        "SELECT id FROM notes WHERE colname = ?1 AND item = ?2",
                        params![&cat.colname, new_id],
                        |r| r.get(0),
                    )?;
                    let mut linked = BTreeSet::new();
                    for line in res_lines.lines() {
                        let h = line.trim();
                        if !h.is_empty() && known_resources.contains(h) {
                            linked.insert(h.to_owned());
                        }
                    }
                    for h in extract_calres_hashes(trimmed_doc) {
                        if known_resources.contains(&h) {
                            linked.insert(h);
                        }
                    }
                    tx.execute(
                        "DELETE FROM notes_resources_link WHERE note = ?1",
                        [note_id],
                    )?;
                    for h in &linked {
                        tx.execute(
                            "INSERT OR IGNORE INTO notes_resources_link(note, resource) VALUES (?1, ?2)",
                            params![note_id, h],
                        )?;
                    }
                    let new_backup = backup_path(root, &cat.colname, new_id)?;
                    let res_joined = linked.into_iter().collect::<Vec<_>>().join("\n");
                    let backup_data = format!(
                        "{trimmed_doc}\0\x1c\0{searchable}\0\x1c\0{res_joined}\0\x1c\0{display_name}"
                    );
                    migrated_backups.push(file);
                    kept_backups.insert(new_backup.clone());
                    backup_rewrites.insert(new_backup, backup_data.into_bytes());
                }
            }
        }

        let stale_backups: Vec<PathBuf> = migrated_backups
            .into_iter()
            .filter(|p| !kept_backups.contains(p))
            .collect();

        tx.commit()?;
        let integrity: String = notes_conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        if integrity != "ok" {
            return Err(
                format!("Rebuilt notes database integrity check failed: {integrity}").into(),
            );
        }
        let fk_violation: Option<String> = notes_conn
            .query_row("PRAGMA foreign_key_check", [], |r| r.get::<_, String>(0))
            .optional()?;
        if let Some(table) = fk_violation {
            return Err(
                format!("Rebuilt notes database foreign key check failed on {table}").into(),
            );
        }
        drop(notes_conn);
        Ok(Some(RebuiltNotes {
            staged_db,
            backup_rewrites,
            stale_backups,
        }))
    }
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

        // Verify FTS5 schema uses porter unicode61 on notes_fts_stemmed and passes integrity-check(1)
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
                stemmed_sql.contains("porter unicode61 remove_diacritics 2"),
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

        // Legacy non-porter notes_fts_stemmed heals cleanly to porter unicode61 on next write
        {
            let notes_db = Connection::open(notes_db_path(&lib).unwrap()).unwrap();
            notes_db
                .execute_batch(
                    "DROP TRIGGER IF EXISTS notes_fts_insert_trg;
                     DROP TRIGGER IF EXISTS notes_db_notes_delete_trg;
                     DROP TRIGGER IF EXISTS notes_fts_update_trg;
                     DROP TABLE IF EXISTS notes_fts_stemmed;
                     CREATE VIRTUAL TABLE notes_fts_stemmed USING fts5(searchable_text, content = 'notes', content_rowid = 'id', tokenize = 'unicode61 remove_diacritics 2');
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
                stemmed_sql.contains("porter unicode61 remove_diacritics 2"),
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

    #[test]
    fn rebuild_from_backups_orders_by_mtime_supports_legacy_3_part_and_preserves_unmigrated() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();
        let src = dir.path().join("book.txt");
        fs::write(&src, b"body").unwrap();
        crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "Dune".into(),
                authors: vec!["Frank Herbert".into()],
                fields: BTreeMap::from([("tags".into(), "SciFi, Classic".into())]),
                ..Default::default()
            },
        )
        .unwrap();

        let backup_tags = lib.join(".calnotes").join("backup").join("tags");
        fs::create_dir_all(&backup_tags).unwrap();

        // Two backups for "SciFi" with different mtimes: path "100" is NEWER than path "999"
        // (lexicographically earlier, so mtime ordering must beat path ordering).
        let newer_scifi = backup_tags.join("100");
        let older_scifi = backup_tags.join("999");
        fs::write(
            &older_scifi,
            "<p>Older note</p>\0\x1c\0SciFi\nOlder body\0\x1c\0\0\x1c\0SciFi",
        )
        .unwrap();
        fs::write(
            &newer_scifi,
            "<p>Newer note</p>\0\x1c\0SciFi\nNewer body\0\x1c\0\0\x1c\0SciFi",
        )
        .unwrap();
        let t_old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let t_new = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_600);
        fs::File::options()
            .write(true)
            .open(&older_scifi)
            .unwrap()
            .set_modified(t_old)
            .unwrap();
        fs::File::options()
            .write(true)
            .open(&newer_scifi)
            .unwrap()
            .set_modified(t_new)
            .unwrap();

        // Legacy 3-part backup for "Classic" (item name on first line of searchable_text).
        let legacy_classic = backup_tags.join("777");
        fs::write(
            &legacy_classic,
            "<p>Legacy classic</p>\0\x1c\0Classic\nLegacy body\0\x1c\0",
        )
        .unwrap();

        // Unattached backup (tag not in library) and unreadable/invalid UTF-8 backup must NOT be deleted.
        let unattached = backup_tags.join("888");
        fs::write(
            &unattached,
            "<p>Orphan</p>\0\x1c\0MissingTag\nOrphan\0\x1c\0\0\x1c\0MissingTag",
        )
        .unwrap();
        let corrupt = backup_tags.join("666");
        fs::write(&corrupt, [0xff, 0xfe, 0x00]).unwrap();

        let stage = tempfile::tempdir().unwrap();
        let mut problems = Vec::new();
        let meta_db = crate::connect_read(&lib).unwrap();
        let rebuilt = rebuild_from_backups(&meta_db, &lib, stage.path(), &mut problems)
            .unwrap()
            .expect("rebuilt notes");
        drop(meta_db);
        rebuilt.commit(&lib).unwrap();

        let scifi = get(&lib, "tags", "SciFi").unwrap().unwrap();
        assert_eq!(scifi.html, "<p>Newer note</p>");
        let classic = get(&lib, "tags", "Classic").unwrap().unwrap();
        assert_eq!(classic.html, "<p>Legacy classic</p>");

        // Migrated old ID paths removed; unattached & corrupt backups preserved intact.
        assert!(!older_scifi.exists());
        assert!(!newer_scifi.exists());
        assert!(!legacy_classic.exists());
        assert!(unattached.exists());
        assert!(corrupt.exists());
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn item_value_resolves_by_id_and_handles_missing_or_unsupported() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();
        let src = dir.path().join("book.txt");
        fs::write(&src, b"body").unwrap();
        crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "Dune".into(),
                authors: vec!["Herbert, Frank".into()],
                fields: BTreeMap::from([
                    ("tags".into(), "SciFi".into()),
                    ("rating".into(), "4".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();

        let db = crate::connect_read(&lib).unwrap();
        let tag_id: i64 = db
            .query_row("SELECT id FROM tags WHERE name = 'SciFi'", [], |r| r.get(0))
            .unwrap();
        let author_id: i64 = db
            .query_row("SELECT id FROM authors LIMIT 1", [], |r| r.get(0))
            .unwrap();
        let rating_id: i64 = db
            .query_row("SELECT id FROM ratings LIMIT 1", [], |r| r.get(0))
            .unwrap();
        drop(db);

        assert_eq!(
            item_value(&lib, "tags", tag_id).unwrap().as_deref(),
            Some("SciFi")
        );
        assert_eq!(
            item_value(&lib, "authors", author_id).unwrap().as_deref(),
            Some("Herbert, Frank")
        );
        assert_eq!(item_value(&lib, "tags", 999_999).unwrap(), None);
        assert_eq!(item_value(&lib, "rating", rating_id).unwrap(), None);
        assert_eq!(item_value(&lib, "title", 1).unwrap(), None);
        assert_eq!(item_value(&lib, "nonexistent", 1).unwrap(), None);
    }

    #[test]
    fn deleted_category_item_does_not_leak_note_on_rowid_reuse() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();
        let src = dir.path().join("book.txt");
        fs::write(&src, b"body").unwrap();

        // Removing a book from a library without `.calnotes/` must never create `.calnotes/`.
        let temp_id = crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "NoNotes".into(),
                authors: vec!["Author".into()],
                fields: BTreeMap::from([("tags".into(), "TempTag".into())]),
                ..Default::default()
            },
        )
        .unwrap();
        crate::remove(&lib, temp_id).unwrap();
        assert!(!lib.join(".calnotes").exists());

        // Add book with tag "SciFi" (tags.id = 1) and attach a note.
        let id1 = crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "Dune".into(),
                authors: vec!["Frank Herbert".into()],
                fields: BTreeMap::from([("tags".into(), "SciFi".into())]),
                ..Default::default()
            },
        )
        .unwrap();
        {
            let db = crate::connect_read(&lib).unwrap();
            let tag_id: i64 = db
                .query_row("SELECT id FROM tags WHERE name = 'SciFi'", [], |r| r.get(0))
                .unwrap();
            assert_eq!(tag_id, 1);
        }
        assert!(set(&lib, "tags", "SciFi", "<p>SciFi notes</p>", None).unwrap());
        let backup1 = lib.join(".calnotes/backup/tags/1");
        assert!(backup1.is_file());

        // A failing edit that prunes "SciFi" before rolling back must NOT delete the note.
        let bad_fields = BTreeMap::from([
            ("tags".to_owned(), String::new()),
            ("series_index".to_owned(), "not-a-number".to_owned()),
        ]);
        assert!(crate::edit(&lib, id1, &bad_fields, None).is_err());
        assert_eq!(
            get(&lib, "tags", "SciFi").unwrap().unwrap().html,
            "<p>SciFi notes</p>"
        );
        assert!(backup1.is_file());

        // Deleting the last book with tag "SciFi" must purge its note and backup.
        crate::remove(&lib, id1).unwrap();
        assert!(!backup1.exists());

        // Adding a new book with tag "Cooking" reuses tags.id = 1 and must NOT inherit the note.
        let id2 = crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "Salt Fat Acid Heat".into(),
                authors: vec!["Samin Nosrat".into()],
                fields: BTreeMap::from([("tags".into(), "Cooking".into())]),
                ..Default::default()
            },
        )
        .unwrap();
        {
            let db = crate::connect_read(&lib).unwrap();
            let cooking_id: i64 = db
                .query_row("SELECT id FROM tags WHERE name = 'Cooking'", [], |r| {
                    r.get(0)
                })
                .unwrap();
            assert_eq!(cooking_id, 1);
        }
        assert_eq!(get(&lib, "tags", "Cooking").unwrap(), None);
        assert!(!backup1.exists());
        let opened = crate::library::Library::open(&lib).unwrap();
        let has_note_search = opened.search("has_note:tags");
        assert_eq!(
            opened
                .books
                .iter()
                .filter(|b| has_note_search.matches(b))
                .count(),
            0
        );

        // Editing the last book's tags to clear "Cooking" also purges its note & backup.
        assert!(set(&lib, "tags", "Cooking", "<p>Cooking notes</p>", None).unwrap());
        assert!(backup1.is_file());
        crate::edit(
            &lib,
            id2,
            &BTreeMap::from([("tags".to_owned(), String::new())]),
            None,
        )
        .unwrap();
        assert!(!backup1.exists());
        crate::edit(
            &lib,
            id2,
            &BTreeMap::from([("tags".to_owned(), "Baking".to_owned())]),
            None,
        )
        .unwrap();
        assert_eq!(get(&lib, "tags", "Baking").unwrap(), None);
        let ndb = Connection::open(notes_db_path(&lib).unwrap()).unwrap();
        ndb.execute(
            "INSERT INTO notes_fts(notes_fts, rank) VALUES('integrity-check', 1)",
            [],
        )
        .unwrap();
        ndb.execute(
            "INSERT INTO notes_fts_stemmed(notes_fts_stemmed, rank) VALUES('integrity-check', 1)",
            [],
        )
        .unwrap();
    }

    #[test]
    fn deleted_custom_column_does_not_leak_note_on_recreate_or_purge() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();
        let src = dir.path().join("book.txt");
        fs::write(&src, b"body").unwrap();

        crate::custom::create(&lib, "genre", "Genre", "text", true, serde_json::json!({})).unwrap();
        let id = crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "Dune".into(),
                authors: vec!["Frank Herbert".into()],
                fields: BTreeMap::from([
                    ("tags".into(), "Classic".into()),
                    ("#genre".into(), "SpaceOpera".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();

        assert!(set(&lib, "tags", "Classic", "<p>Keep me</p>", None).unwrap());
        assert!(set(&lib, "#genre", "SpaceOpera", "<p>Old genre note</p>", None).unwrap());
        let genre_backup_dir = lib.join(".calnotes/backup/#genre");
        assert!(genre_backup_dir.join("1").is_file());

        // Seed one resource exclusive to #genre and one shared with tags/Classic.
        {
            let res_dir = lib.join(".calnotes/resources/aa");
            fs::create_dir_all(&res_dir).unwrap();
            fs::write(res_dir.join("xxh64-aa11"), b"only-genre").unwrap();
            fs::write(res_dir.join("xxh64-aa11.metadata"), br#"{"name":"g.png"}"#).unwrap();
            fs::write(res_dir.join("xxh64-aa22"), b"shared").unwrap();
            fs::write(res_dir.join("xxh64-aa22.metadata"), br#"{"name":"s.png"}"#).unwrap();
            let ndb = Connection::open(notes_db_path(&lib).unwrap()).unwrap();
            ndb.execute(
                "INSERT INTO resources(hash, name) VALUES ('xxh64:aa11', 'g.png'), ('xxh64:aa22', 's.png')",
                [],
            )
            .unwrap();
            let genre_note_id: i64 = ndb
                .query_row("SELECT id FROM notes WHERE colname='#genre'", [], |r| {
                    r.get(0)
                })
                .unwrap();
            let tag_note_id: i64 = ndb
                .query_row("SELECT id FROM notes WHERE colname='tags'", [], |r| {
                    r.get(0)
                })
                .unwrap();
            ndb.execute(
                "INSERT INTO notes_resources_link(note, resource) VALUES (?1, 'xxh64:aa11'), (?1, 'xxh64:aa22'), (?2, 'xxh64:aa22')",
                params![genre_note_id, tag_note_id],
            )
            .unwrap();
        }

        // Delete #genre: notes, backup dir, and unreferenced exclusive resource are removed;
        // shared resource and tag note remain intact.
        crate::custom::delete(&lib, "genre").unwrap();
        assert!(!genre_backup_dir.exists());
        assert!(!lib.join(".calnotes/resources/aa/xxh64-aa11").exists());
        assert!(
            !lib.join(".calnotes/resources/aa/xxh64-aa11.metadata")
                .exists()
        );
        assert!(lib.join(".calnotes/resources/aa/xxh64-aa22").is_file());
        assert_eq!(
            get(&lib, "tags", "Classic").unwrap().unwrap().html,
            "<p>Keep me</p>"
        );

        // Recreate #genre and add a new item (reusing item id = 1): must NOT inherit old note.
        crate::custom::create(&lib, "genre", "Genre", "text", true, serde_json::json!({})).unwrap();
        crate::edit(
            &lib,
            id,
            &BTreeMap::from([("#genre".to_owned(), "History".to_owned())]),
            None,
        )
        .unwrap();
        assert_eq!(get(&lib, "#genre", "History").unwrap(), None);
        let opened = crate::library::Library::open(&lib).unwrap();
        let has_note_genre = opened.search("has_note:#genre");
        assert_eq!(
            opened
                .books
                .iter()
                .filter(|b| has_note_genre.matches(b))
                .count(),
            0
        );

        // Purging a `mark_for_delete = 1` custom column inside `custom::create` also purges notes.
        assert!(set(&lib, "#genre", "History", "<p>History note</p>", None).unwrap());
        assert!(genre_backup_dir.join("1").is_file());
        {
            let db = crate::connect(&lib).unwrap();
            db.execute(
                "UPDATE custom_columns SET mark_for_delete = 1 WHERE label = 'genre'",
                [],
            )
            .unwrap();
        }
        crate::custom::create(&lib, "genre", "Genre", "text", true, serde_json::json!({})).unwrap();
        assert!(!genre_backup_dir.exists());
        crate::edit(
            &lib,
            id,
            &BTreeMap::from([("#genre".to_owned(), "Biography".to_owned())]),
            None,
        )
        .unwrap();
        assert_eq!(get(&lib, "#genre", "Biography").unwrap(), None);
    }

    #[test]
    fn pass5_cleanup_locked_runs_inside_held_lock() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();
        let src = dir.path().join("book.txt");
        fs::write(&src, b"body").unwrap();

        crate::custom::create(&lib, "genre", "Genre", "text", true, serde_json::json!({})).unwrap();
        crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "Dune".into(),
                authors: vec!["Frank Herbert".into()],
                fields: BTreeMap::from([
                    ("tags".into(), "Alpha, Beta".into()),
                    ("#genre".into(), "SciFi".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();

        assert!(set(&lib, "tags", "Alpha", "<p>Alpha note</p>", None).unwrap());
        assert!(set(&lib, "tags", "Beta", "<p>Beta note</p>", None).unwrap());
        assert!(set(&lib, "#genre", "SciFi", "<p>Genre note</p>", None).unwrap());

        let (alpha_id, beta_id): (i64, i64) = {
            let db = crate::connect_read(&lib).unwrap();
            let a = db
                .query_row("SELECT id FROM tags WHERE name='Alpha'", [], |r| r.get(0))
                .unwrap();
            let b = db
                .query_row("SELECT id FROM tags WHERE name='Beta'", [], |r| r.get(0))
                .unwrap();
            (a, b)
        };

        // Hold LibraryLock on this thread: any re-acquisition inside cleanup would deadlock.
        let lock = crate::journal::LibraryLock::take(&lib).unwrap();
        let mut pruned = PrunedItems::default();
        pruned.record("tags", [alpha_id]);
        pruned.cleanup_locked(&lib, &lock).unwrap();
        delete_items_locked(&lib, "tags", &[beta_id], &lock).unwrap();
        delete_field_locked(&lib, "#genre", &lock).unwrap();
        drop(lock);

        assert_eq!(get(&lib, "tags", "Alpha").unwrap(), None);
        assert_eq!(get(&lib, "tags", "Beta").unwrap(), None);
        assert_eq!(get(&lib, "#genre", "SciFi").unwrap(), None);
        assert!(
            !lib.join(format!(".calnotes/backup/tags/{alpha_id}"))
                .exists()
        );
        assert!(
            !lib.join(format!(".calnotes/backup/tags/{beta_id}"))
                .exists()
        );
        assert!(!lib.join(".calnotes/backup/#genre").exists());
    }

    #[test]
    fn pass5_open_notes_read_sets_busy_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();
        let src = dir.path().join("book.txt");
        fs::write(&src, b"body").unwrap();
        crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "Dune".into(),
                authors: vec!["Frank Herbert".into()],
                fields: BTreeMap::from([("tags".into(), "SciFi".into())]),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(set(&lib, "tags", "SciFi", "<p>Classic</p>", None).unwrap());

        let conn = open_notes_read(&lib).unwrap().expect("notes db exists");
        let timeout_ms: i64 = conn
            .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
            .unwrap();
        assert!(
            timeout_ms >= 5000,
            "expected busy_timeout >= 5000ms, got {timeout_ms}"
        );
        drop(conn);

        // Verify a reader tolerates a brief exclusive write transaction on notes.db.
        let notes_path = notes_db_path(&lib).unwrap();
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let writer = std::thread::spawn(move || {
            let mut wdb = Connection::open(&notes_path).unwrap();
            let tx = wdb
                .transaction_with_behavior(TransactionBehavior::Exclusive)
                .unwrap();
            tx.execute(
                "UPDATE notes SET doc = '<p>Updated</p>' WHERE colname = 'tags'",
                [],
            )
            .unwrap();
            locked_tx.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(120));
            tx.commit().unwrap();
        });
        locked_rx.recv().unwrap();
        let note = get(&lib, "tags", "SciFi").unwrap().unwrap();
        writer.join().unwrap();
        assert_eq!(note.html, "<p>Updated</p>");
    }

    #[test]
    fn rebuild_from_backups_disambiguates_colliding_resource_names_without_dangling_fks() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();
        let src = dir.path().join("book.txt");
        fs::write(&src, b"body").unwrap();
        crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "Dune".into(),
                authors: vec!["Frank Herbert".into()],
                fields: BTreeMap::from([("tags".into(), "SciFi".into())]),
                ..Default::default()
            },
        )
        .unwrap();

        let h1 = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
        let h2 = "sha256:2222222222222222222222222222222222222222222222222222222222222222";
        let h3 = "sha256:3333333333333333333333333333333333333333333333333333333333333333";
        let res_dir = lib.join(".calnotes/resources/11");
        let res_dir2 = lib.join(".calnotes/resources/22");
        let res_dir3 = lib.join(".calnotes/resources/33");
        fs::create_dir_all(&res_dir).unwrap();
        fs::create_dir_all(&res_dir2).unwrap();
        fs::create_dir_all(&res_dir3).unwrap();
        let stem1 = "sha256-1111111111111111111111111111111111111111111111111111111111111111";
        let stem2 = "sha256-2222222222222222222222222222222222222222222222222222222222222222";
        let stem3 = "sha256-3333333333333333333333333333333333333333333333333333333333333333";
        fs::write(res_dir.join(stem1), b"png-one").unwrap();
        fs::write(
            res_dir.join(format!("{stem1}.metadata")),
            br#"{"name":"diagram.png"}"#,
        )
        .unwrap();
        fs::write(res_dir2.join(stem2), b"png-two").unwrap();
        fs::write(
            res_dir2.join(format!("{stem2}.metadata")),
            br#"{"name":"diagram.png"}"#,
        )
        .unwrap();
        // Resource without .metadata sidecar must still be recovered with fallback name "unnamed",
        // while macOS AppleDouble `._*` and `.DS_Store` files must be ignored.
        fs::write(res_dir3.join(stem3), b"png-three").unwrap();
        fs::write(
            res_dir3.join(format!("._sha256-{}", &h3[7..])),
            b"appledouble",
        )
        .unwrap();
        fs::write(res_dir3.join(".DS_Store"), b"finder").unwrap();
        let backup_tags_dir = lib.join(".calnotes").join("backup").join("tags");
        fs::create_dir_all(&backup_tags_dir).unwrap();
        fs::write(backup_tags_dir.join("._1"), [0xffu8, 0xfe, 0x00]).unwrap();

        let html = format!(
            r#"<p><img src="calres://sha256/{}"> <img src="calres://sha256/{}"> <img src="calres://sha256/{}"></p>"#,
            &h1[7..],
            &h2[7..],
            &h3[7..]
        );
        assert!(set(&lib, "tags", "SciFi", &html, None).unwrap());
        // Write backup referencing all three hashes and rebuild via recovery::restore.
        let stage = dir.path().join("stage");
        fs::create_dir_all(&stage).unwrap();
        let meta_db = crate::connect_read(&lib).unwrap();
        let mut problems = Vec::new();
        let rebuilt = rebuild_from_backups(&meta_db, &lib, &stage, &mut problems)
            .unwrap()
            .expect("rebuilt notes");
        drop(meta_db);
        rebuilt.commit(&lib).unwrap();

        let notes_conn = open_notes_read(&lib).unwrap().unwrap();
        let fk_rows: Vec<String> = notes_conn
            .prepare("PRAGMA foreign_key_check")
            .unwrap()
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert!(fk_rows.is_empty(), "dangling foreign keys: {fk_rows:?}");
        let res_count: i64 = notes_conn
            .query_row("SELECT COUNT(*) FROM resources", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            res_count, 3,
            "both colliding-name resources and metadata-less resource must be preserved"
        );
        let link_count: i64 = notes_conn
            .query_row("SELECT COUNT(*) FROM notes_resources_link", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(
            link_count, 3,
            "all three resources must remain linked to the note"
        );
    }
}
