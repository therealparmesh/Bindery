//! Book merging, cross-library copying, category rename/delete, and duplicate scanning.
use super::*;

#[derive(Debug, Clone, Default)]
pub struct MergeReport {
    pub merged_books: usize,
    pub added_formats: usize,
    pub removed_books: usize,
}

#[derive(Default)]
struct MergedMetadata {
    fields: BTreeMap<String, String>,
    series_indices: BTreeMap<String, String>,
    identifiers: BTreeMap<String, String>,
    tags: Vec<String>,
    lists: BTreeMap<String, Vec<String>>,
}

fn strings(value: &Value) -> impl Iterator<Item = &str> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

// Preserve the target's order and spelling, then append only new values.
fn append_distinct(list: &mut Vec<String>, value: &Value) {
    let mut seen: BTreeSet<_> = list.iter().map(|s| s.to_lowercase()).collect();
    for item in strings(value).map(str::trim) {
        if !item.is_empty() && seen.insert(item.to_lowercase()) {
            list.push(item.to_owned());
        }
    }
}

fn identifiers(meta: &Value) -> impl Iterator<Item = (String, String)> {
    meta["identifiers"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| {
            let value = value.as_str()?.trim();
            (!value.is_empty()).then(|| (key.to_lowercase(), value.to_owned()))
        })
}

impl MergedMetadata {
    fn new(target: &Value, columns: &[crate::custom::Column]) -> Self {
        let mut merged = Self {
            tags: strings(&target["tags"]).map(str::to_owned).collect(),
            identifiers: identifiers(target).collect(),
            ..Self::default()
        };
        for col in columns.iter().filter(|c| c.multiple) {
            merged.lists.insert(
                col.key.clone(),
                strings(&target[&col.key]).map(str::to_owned).collect(),
            );
        }
        merged.fill_fields(target, columns);
        merged
    }

    fn add_source(&mut self, source: &Value, columns: &[crate::custom::Column]) {
        append_distinct(&mut self.tags, &source["tags"]);
        for (key, list) in &mut self.lists {
            append_distinct(list, &source[key]);
        }
        for (key, value) in identifiers(source) {
            self.identifiers.entry(key).or_insert(value);
        }
        self.fill_fields(source, columns);
    }

    fn append_comment(&mut self, key: &str, text: String) {
        if text.trim().is_empty() {
            return;
        }
        let entry = self.fields.entry(key.to_owned()).or_default();
        if !entry.contains(text.trim()) {
            if !entry.is_empty() {
                entry.push_str("\n\n");
            }
            entry.push_str(&text);
        }
    }

    // Visit the target first. A series and its index come from the same book.
    fn fill_fields(&mut self, meta: &Value, columns: &[crate::custom::Column]) {
        self.append_comment("comments", read_field_text(meta, "comments"));
        for key in ["publisher", "languages", "pubdate", "series"] {
            if self.fields.contains_key(key) {
                continue;
            }
            let value = read_field_text(meta, key);
            if value.trim().is_empty() || (key == "pubdate" && crate::is_undefined_datetime(&value))
            {
                continue;
            }
            self.fields.insert(key.into(), value);
            if key == "series" {
                self.series_index(meta, key);
            }
        }
        if !self.fields.contains_key("rating")
            && let Some(rating) = meta["rating"].as_f64().filter(|&n| n > 0.0)
        {
            self.fields.insert("rating".into(), rating.to_string());
        }
        for col in columns.iter().filter(|c| !c.multiple) {
            let value = col.text(&meta[&col.key]);
            if col.kind == "comments" {
                self.append_comment(&col.key, value);
            } else if !value.trim().is_empty()
                && !(col.kind == "datetime" && crate::is_undefined_datetime(&value))
                && !self.fields.contains_key(&col.key)
            {
                self.fields.insert(col.key.clone(), value);
                if col.kind == "series" {
                    self.series_index(meta, &col.key);
                }
            }
        }
    }

    fn series_index(&mut self, meta: &Value, key: &str) {
        let value = read_field_text(meta, &format!("{key}_index"));
        if !value.trim().is_empty() {
            self.series_indices.insert(key.to_owned(), value);
        }
    }

    fn finish(
        mut self,
        target: &Value,
        columns: &[crate::custom::Column],
    ) -> (BTreeMap<String, String>, BTreeMap<String, String>) {
        if self.fields.contains_key("series") && !self.series_indices.contains_key("series") {
            self.series_index(target, "series");
        }
        if let Some(index) = self.series_indices.remove("series") {
            self.fields.insert("series_index".into(), index);
        }
        self.fields.insert("tags".into(), self.tags.join(", "));
        // A custom column can itself be named "#foo_index". Apply generated
        // index keys in the same column order as the other merged values.
        let mut custom = BTreeMap::new();
        for col in columns {
            if let Some(list) = self.lists.remove(&col.key) {
                if !list.is_empty() {
                    custom.insert(col.key.clone(), col.text(&Value::from(list)));
                }
            } else if let Some(value) = self.fields.remove(&col.key) {
                custom.insert(col.key.clone(), value);
                if let Some(index) = self.series_indices.remove(&col.key) {
                    custom.insert(format!("{}_index", col.key), index);
                }
            }
        }
        self.fields.append(&mut custom);
        (self.fields, self.identifiers)
    }
}

/// Merge `source_ids` into `target_id` with full Calibre 9.21 `MergeMode` control:
/// - `DeleteOthers`: merges metadata, cover, formats, extras, annotations, then trashes sources.
/// - `KeepOthers`: same merge, keeping source books intact.
/// - `OnlyFormatsDeleteOthers`: attaches only missing formats & extras into target without
///   altering target metadata/cover, then trashes sources.
pub fn merge_books_with_mode(
    root: &Path,
    target_id: i64,
    source_ids: &[i64],
    mode: MergeMode,
) -> Result<MergeReport> {
    let delete_others = matches!(
        mode,
        MergeMode::DeleteOthers | MergeMode::OnlyFormatsDeleteOthers
    );
    let merge_metadata = !matches!(mode, MergeMode::OnlyFormatsDeleteOthers);
    let mut seen = std::collections::BTreeSet::new();
    let sources: Vec<i64> = source_ids
        .iter()
        .copied()
        .filter(|&id| id != target_id && seen.insert(id))
        .collect();
    if sources.is_empty() {
        return Err("Select at least two distinct books to merge.".into());
    }

    let lib = crate::library::Library::open(root)?;
    let target_book = lib
        .books
        .iter()
        .find(|b| b.id == target_id)
        .ok_or("Target book not found in library")?;
    let target_meta = metadata(root, target_id)?;
    let custom_cols: Vec<crate::custom::Column> = if merge_metadata {
        let db = crate::connect_read(root)?;
        crate::custom::columns(&db)?
            .into_iter()
            .filter(|c| c.editable)
            .collect()
    } else {
        Vec::new()
    };
    let mut merged = merge_metadata.then(|| MergedMetadata::new(&target_meta, &custom_cols));
    let mut existing_formats: BTreeSet<String> = target_book
        .formats
        .iter()
        .map(|f| f.name.to_ascii_uppercase())
        .collect();
    let mut cover_bytes: Option<Vec<u8>> = None;
    let target_has_cover = target_book.cover(root).is_some();

    let mut formats_to_attach = Vec::new();
    let mut attached_format_names = Vec::new();
    let mut extras = Vec::new();
    let mut report = MergeReport::default();

    for &src_id in &sources {
        let src_book = lib
            .books
            .iter()
            .find(|b| b.id == src_id)
            .ok_or("Source book not found in library")?;
        report.merged_books += 1;

        if let Some(ref mut m) = merged {
            let src_meta = metadata(root, src_id)?;
            m.add_source(&src_meta, &custom_cols);
            if !target_has_cover
                && cover_bytes.is_none()
                && let Some(cpath) = src_book.cover(root)
            {
                cover_bytes = Some(std::fs::read(cpath)?);
            }
        }
        let dir = crate::journal::path_inside(root, &src_book.directory)?;
        let mut managed = Vec::with_capacity(src_book.formats.len());
        for fmt in &src_book.formats {
            let path = src_book.file(root, fmt)?;
            let upper = fmt.name.to_ascii_uppercase();
            if existing_formats.insert(upper.clone()) {
                formats_to_attach.push(path.clone());
                attached_format_names.push(upper);
            } else if delete_others
                && let Some(kept) = target_book
                    .formats
                    .iter()
                    .find(|f| f.name.eq_ignore_ascii_case(&fmt.name))
            {
                // A missing target format must not send its only usable copy to trash.
                target_book.file(root, kept)?;
            }
            managed.push(path);
        }
        extras.push((dir, managed));
    }

    let (fields, ids_map) = match merged {
        Some(m) => {
            let (f, ids) = m.finish(&target_meta, &custom_cols);
            (f, Some(ids))
        }
        None => (BTreeMap::new(), None),
    };
    let cover_opt = cover_bytes.as_deref().map(Some);
    // Commit the full target before any source can be trashed. Staging once also
    // avoids a temporary spool and one rewrite per attached format.
    crate::metadata::edit_validated(
        root,
        target_id,
        &fields,
        cover_opt,
        |_, _| Ok(()),
        |db, next| {
            if let Some(ref ids) = ids_map {
                crate::metadata::replace_identifiers(db, target_id, ids)?;
            }
            crate::metadata::insert_formats(
                db,
                target_id,
                next,
                formats_to_attach.iter().map(|p| p.as_path()),
            )?;
            for (dir, managed) in extras {
                if dir.try_exists()? {
                    copy_extras(&dir, next, &managed, true)?;
                }
            }
            if merge_metadata {
                for &src_id in &sources {
                    crate::annotations::copy_into(db, src_id, db, target_id)?;
                    copy_book_auxiliary_rows(db, src_id, db, target_id)?;
                }
            }
            Ok(())
        },
    )?;
    report.added_formats = formats_to_attach.len();
    for fmt in &attached_format_names {
        crate::full_text::notify_calibre_fts(root, target_id, Some(fmt));
    }

    if delete_others {
        for &src_id in &sources {
            crate::remove(root, src_id)?;
            report.removed_books += 1;
        }
    }

    Ok(report)
}

#[derive(Debug, Clone, Default)]
pub struct EmbedReport {
    pub updated_formats: usize,
    pub skipped_formats: usize,
    pub errors: Vec<String>,
}

/// Write each book's current library metadata and cover directly into its stored writable formats
/// (matching calibre's Embed Metadata action) via crash-safe journaled replacement.
pub fn embed_metadata(root: &Path, ids: &[i64]) -> Result<EmbedReport> {
    let lib = crate::library::Library::open(root)?;
    let mut report = EmbedReport::default();
    let temp = tempfile::tempdir()?;

    for &id in ids {
        let Some(book) = lib.books.iter().find(|b| b.id == id) else {
            report
                .errors
                .push(format!("Book #{id} is no longer in the library."));
            continue;
        };
        for fmt in &book.formats {
            let src = match book.file(root, fmt) {
                Ok(src) => src,
                Err(e) => {
                    report
                        .errors
                        .push(format!("Book #{id} ({}): {e}", fmt.name));
                    continue;
                }
            };
            if !crate::conversion::can_embed(&src) {
                report.skipped_formats += 1;
                continue;
            }
            let ext = fmt.name.to_ascii_lowercase();
            let staged = temp.path().join(format!("embed-{id}-{ext}.{ext}"));
            if let Err(e) = std::fs::copy(&src, &staged) {
                report
                    .errors
                    .push(format!("Book #{id} ({}): {e}", fmt.name));
                continue;
            }
            match crate::conversion::embed(root, id, &staged)
                .and_then(|()| crate::attach_format(root, id, &staged, true))
            {
                Ok(()) => report.updated_formats += 1,
                Err(e) => report
                    .errors
                    .push(format!("Book #{id} ({}): {e}", fmt.name)),
            }
            let _ = std::fs::remove_file(&staged);
        }
    }
    Ok(report)
}

#[derive(Debug, Clone, Default)]
pub struct CopyReport {
    pub copied_books: usize,
    pub deleted_books: usize,
    pub errors: Vec<String>,
}

/// Copy (or move when `delete_after` is true) books with all formats, metadata, and cover art
/// from `src_root` into another existing calibre library at `dst_root`.
pub fn copy_to_library(
    src_root: &Path,
    dst_root: &Path,
    ids: &[i64],
    delete_after: bool,
) -> Result<CopyReport> {
    let src_canon = src_root.canonicalize()?;
    let dst_canon = dst_root.canonicalize()?;
    if src_canon == dst_canon {
        return Err("Choose a different calibre library folder as the destination.".into());
    }
    if !dst_canon.join("metadata.db").is_file() {
        return Err("Destination folder is not a calibre library (missing metadata.db).".into());
    }

    // Validate both databases before starting a batch. Read only the selected
    // books below, without evaluating every composite field in both libraries.
    for root in [&src_canon, &dst_canon] {
        crate::journal::recover(root)?;
        drop(crate::connect_read(root)?);
    }
    let mut report = CopyReport::default();
    for &id in ids {
        let lock = match copy_book(&src_canon, &dst_canon, id, delete_after) {
            Ok(lock) => lock,
            Err(e) => {
                report.errors.push(format!("Book #{id}: {e}"));
                continue;
            }
        };
        report.copied_books += 1;
        if delete_after {
            match crate::metadata::remove_locked(&src_canon, id, lock) {
                Ok(()) => report.deleted_books += 1,
                Err(e) => report
                    .errors
                    .push(format!("Book #{id} copied, source removal failed: {e}")),
            }
        }
    }
    Ok(report)
}

// Keep the source locked until a move has also committed its trash entry.
fn copy_book(
    src_root: &Path,
    dst_root: &Path,
    id: i64,
    preserve_uuid: bool,
) -> Result<crate::journal::LibraryLock> {
    use crate::journal::LibraryLock;
    // Opposite-direction copies must acquire both library locks in the same order.
    let source_first = (src_root < dst_root)
        .then(|| LibraryLock::take(src_root))
        .transpose()?;
    let (lock, new_id, copied_formats) =
        crate::journal::write_book(dst_root, |db, next, pruned| {
            let lock = match source_first {
                Some(lock) => lock,
                None => LibraryLock::take(src_root)?,
            };
            let mut source = crate::connect_read(src_root)?;
            let source = source.transaction()?;
            let meta = crate::read_metadata(&source, id)?;
            let directory = Path::new(meta["path"].as_str().ok_or("Missing book path")?);
            let title = meta["title"].as_str().ok_or("Missing book title")?;
            let mut formats = Vec::new();
            let mut copied_formats = Vec::new();
            let mut stmt = source.prepare("SELECT format,name FROM data WHERE book=?")?;
            for row in stmt.query_map([id], |row| {
                Ok(crate::library::Format {
                    name: row.get(0)?,
                    stem: row.get(1)?,
                })
            })? {
                let fmt = row?;
                formats.push(crate::library::format_file(
                    src_root, directory, title, &fmt,
                )?);
                copied_formats.push(fmt.name);
            }
            let dir = crate::journal::path_inside(src_root, directory)?;
            if dst_root.starts_with(&dir) {
                return Err("Destination library is inside the source book folder".into());
            }
            let import = copy_metadata(&dir, title, &meta)?;
            let authors = new_author_sorts(&source, db, id)?;
            let (new_id, dest) = crate::metadata::insert_book(
                db,
                next,
                &import.title,
                &import,
                formats.iter().map(|p| p.as_path()),
                pruned,
            )?;
            if preserve_uuid && let Some(uuid) = meta["uuid"].as_str().filter(|s| !s.is_empty()) {
                // Never create duplicate UUIDs in the destination (e.g. move -> restore from
                // source trash -> move again), which would make wireless/device UUID sync ambiguous.
                let already_taken: bool = db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM books WHERE uuid=? COLLATE NOCASE AND id<>?)",
                    rusqlite::params![uuid, new_id],
                    |r| r.get(0),
                )?;
                if !already_taken {
                    db.execute(
                        "UPDATE books SET uuid=? WHERE id=?",
                        rusqlite::params![uuid, new_id],
                    )?;
                }
            }
            if let Some(ts) = meta["timestamp"]
                .as_str()
                .filter(|ts| !crate::is_undefined_datetime(ts))
            {
                db.execute(
                    "UPDATE books SET timestamp=? WHERE id=?",
                    rusqlite::params![ts, new_id],
                )?;
            }
            let identifiers = serde_json::from_value(meta["identifiers"].clone())?;
            crate::metadata::replace_identifiers(db, new_id, &identifiers)?;
            for (name, sort) in authors {
                db.execute(
                    "UPDATE authors SET sort=? WHERE name=?",
                    rusqlite::params![sort, name],
                )?;
            }
            let src_columns = crate::custom::columns(&source)?;
            let mut dst_columns = crate::custom::columns(db)?;
            // Apply the same compatibility rules to values and their category URLs.
            dst_columns.retain(|col| {
                col.editable
                    && src_columns
                        .iter()
                        .any(|sc| sc.key == col.key && sc.kind == col.kind)
            });
            for col in &dst_columns {
                let deleted = col.restore(
                    db,
                    new_id,
                    &meta[&col.key],
                    &meta[format!("{}_index", col.key)],
                )?;
                pruned.record(&col.key, deleted);
            }
            let maps = crate::links::read(&source, id, &src_columns)?;
            crate::links::fill_missing(db, &dst_columns, &maps, true)?;
            if dir.try_exists()? {
                copy_extras(&dir, next, &formats, true)?;
            }
            crate::annotations::copy_into(&source, id, db, new_id)?;
            copy_book_settings(&source, id, db, new_id)?;
            crate::opf::save(db, new_id, next)?;
            Ok(((lock, new_id, copied_formats), None, dest))
        })?;
    for fmt in &copied_formats {
        crate::full_text::notify_calibre_fts(dst_root, new_id, Some(fmt));
    }
    Ok(lock)
}

fn copy_metadata(dir: &Path, title: &str, meta: &serde_json::Value) -> Result<crate::Import> {
    let mut fields = BTreeMap::new();
    for key in [
        "publisher",
        "series",
        "series_index",
        "comments",
        "title_sort",
        "author_sort",
        "tags",
        "languages",
        "pubdate",
    ] {
        let v = read_field_text(meta, key);
        if key == "pubdate" && crate::is_undefined_datetime(&v) {
            fields.insert(key.into(), crate::UNDEFINED_DATE.into());
        } else if !v.trim().is_empty() {
            fields.insert(key.into(), v);
        }
    }
    if let Some(r) = meta["rating"].as_f64().filter(|&v| v > 0.0) {
        fields.insert("rating".into(), r.to_string());
    }
    let cover_path = crate::journal::path_inside(dir, Path::new("cover.jpg"))?;
    let cover = match std::fs::read(cover_path) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && meta["has_cover"] != true => None,
        Err(e) => return Err(format!("Cannot copy cover.jpg for {title}: {e}").into()),
    };
    Ok(crate::Import {
        title: title.to_owned(),
        authors: serde_json::from_value(meta["authors"].clone())?,
        fields,
        cover,
    })
}

// calibre includes arbitrary supplementary files, even outside data/. Never
// share writable hard links across libraries or overwrite a renamed format.
fn copy_extras(
    dir: &Path,
    next: &Path,
    managed: &[std::path::PathBuf],
    book_root: bool,
) -> Result<()> {
    use std::fs;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if managed
            .iter()
            .any(|m| m == &path || same_file::is_same_file(m, &path).unwrap_or(false))
        {
            continue;
        }
        let name = entry.file_name();
        let ty = entry.file_type()?;
        if ty.is_file()
            && (crate::config::file_manager_metadata(&name)
                || (book_root
                    && (name.eq_ignore_ascii_case("cover.jpg")
                        || name.eq_ignore_ascii_case("metadata.opf"))))
        {
            continue;
        }
        let dst = next.join(&name);
        if ty.is_dir() {
            fs::create_dir_all(&dst)?;
            copy_extras(&path, &dst, &[], false)?;
        } else if ty.is_file() {
            let mut target = dst;
            let mut n = 0;
            while target.try_exists()? {
                let conflict = if n == 0 {
                    "merge conflict".to_owned()
                } else {
                    format!("merge conflict {n}")
                };
                target = next.join(conflict).join(&name);
                n += 1;
            }
            fs::create_dir_all(target.parent().ok_or("Invalid supplement path")?)?;
            fs::copy(&path, target)?;
        } else {
            return Err(format!("Cannot safely copy {}", path.display()).into());
        }
    }
    Ok(())
}

fn new_author_sorts(
    source: &rusqlite::Connection,
    db: &rusqlite::Connection,
    id: i64,
) -> Result<Vec<(String, String)>> {
    let mut stmt = source.prepare("SELECT a.name, a.sort FROM authors a JOIN books_authors_link l ON a.id=l.author WHERE l.book=? AND a.sort<>''")?;
    let mut exists = db.prepare("SELECT EXISTS(SELECT 1 FROM authors WHERE name=?)")?;
    let mut sorts = Vec::new();
    for row in stmt.query_map([id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })? {
        let (name, sort) = row?;
        if !exists.query_row([&name], |r| r.get::<_, bool>(0))? {
            sorts.push((name, sort));
        }
    }
    Ok(sorts)
}

const AUX_TABLES: &[(&str, &[&str])] = &[
    ("conversion_options", &["format", "data"]),
    (
        "last_read_positions",
        &["format", "user", "device", "cfi", "epoch", "pos_frac"],
    ),
    (
        "book_storage",
        &["format", "user_type", "user", "timestamp", "data"],
    ),
    ("books_plugin_data", &["name", "val"]),
];

/// Copy per-book auxiliary tables (`conversion_options`, `last_read_positions`,
/// `book_storage`, `books_plugin_data`) as opaque SQLite values using
/// `INSERT OR IGNORE` so existing target rows take precedence during merges.
fn copy_book_auxiliary_rows(
    source: &rusqlite::Connection,
    src_id: i64,
    db: &rusqlite::Connection,
    dst_id: i64,
) -> Result<()> {
    for &(table, cols) in AUX_TABLES {
        if !source.table_exists(None, table)? || !db.table_exists(None, table)? {
            continue;
        }
        let cols_csv = cols.join(", ");
        let mut stmt = source.prepare(&format!("SELECT {cols_csv} FROM {table} WHERE book=?"))?;
        let rows: Vec<Vec<rusqlite::types::Value>> = stmt
            .query_map([src_id], |r| {
                let mut row = Vec::with_capacity(cols.len() + 1);
                row.push(rusqlite::types::Value::Integer(dst_id));
                for i in 0..cols.len() {
                    row.push(r.get::<_, rusqlite::types::Value>(i)?);
                }
                Ok(row)
            })?
            .collect::<rusqlite::Result<_>>()?;
        let placeholders = vec!["?"; cols.len() + 1].join(", ");
        let insert_sql =
            format!("INSERT OR IGNORE INTO {table}(book, {cols_csv}) VALUES({placeholders})");
        for row in rows {
            db.execute(&insert_sql, rusqlite::params_from_iter(row))?;
        }
    }
    Ok(())
}

fn copy_book_settings(
    source: &rusqlite::Connection,
    id: i64,
    db: &rusqlite::Connection,
    new_id: i64,
) -> Result<()> {
    use rusqlite::{OptionalExtension, params};
    let pages = source.query_row(
        "SELECT pages, algorithm, format, format_size, needs_scan FROM books_pages_link WHERE book=?",
        [id],
        |row| Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, bool>(4)?,
        )),
    ).optional()?;
    if let Some((count, algorithm, format, size, scan)) = pages {
        db.execute(
            "UPDATE books_pages_link SET pages=?, algorithm=?, format=?, format_size=?, needs_scan=? WHERE book=?",
            params![count, algorithm, format, size, scan, new_id],
        )?;
    }
    copy_book_auxiliary_rows(source, id, db, new_id)
}

fn update_user_categories_on_rename(
    tx: &rusqlite::Connection,
    colname: &str,
    old_val: &str,
    new_val: Option<&str>,
) -> Result<bool> {
    let raw: Option<String> = rusqlite::OptionalExtension::optional(tx.query_row(
        "SELECT val FROM preferences WHERE key = 'user_categories'",
        [],
        |r| r.get(0),
    ))?;
    let Some(raw_str) = raw else {
        return Ok(false);
    };
    let Ok(mut val) = serde_json::from_str::<Value>(&raw_str) else {
        return Ok(false);
    };
    let Some(obj) = val.as_object_mut() else {
        return Ok(false);
    };
    let old_lower = old_val.to_lowercase();
    let new_lower = new_val.map(str::to_lowercase);
    let mut changed = false;
    for entries in obj.values_mut() {
        let Some(arr) = entries.as_array_mut() else {
            continue;
        };
        let mut rebuilt = Vec::with_capacity(arr.len());
        let mut seen = BTreeSet::new();
        for item in arr.iter() {
            let Some(tuple) = item.as_array() else {
                rebuilt.push(item.clone());
                continue;
            };
            if tuple.len() >= 2
                && let (Some(name), Some(cat)) = (tuple[0].as_str(), tuple[1].as_str())
                && crate::links::CategoryTable::normalize_colname(cat) == colname
                && name.to_lowercase() == old_lower
            {
                changed = true;
                if let Some(rep) = new_val {
                    let key = (
                        new_lower.as_deref().unwrap_or_default().to_owned(),
                        colname.to_owned(),
                    );
                    if seen.insert(key) {
                        let mut updated_tuple = tuple.clone();
                        updated_tuple[0] = Value::String(rep.to_owned());
                        rebuilt.push(Value::Array(updated_tuple));
                    }
                }
                continue;
            }
            if tuple.len() >= 2
                && let (Some(name), Some(cat)) = (tuple[0].as_str(), tuple[1].as_str())
            {
                let norm_cat = crate::links::CategoryTable::normalize_colname(cat);
                if !seen.insert((name.to_lowercase(), norm_cat)) {
                    changed = true;
                    continue;
                }
            }
            rebuilt.push(item.clone());
        }
        *arr = rebuilt;
    }
    if changed {
        tx.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES ('user_categories', ?1)",
            [serde_json::to_string(&val)?],
        )?;
    }
    Ok(changed)
}

/// Globally rename, merge, or delete (when `new_value` is `None` or blank) a category value
/// across the library (`authors`, `series`, `tags`, `publisher`, or any normalized `#custom`
/// column). Performs SQL-level in-place renames and merges to preserve category IDs, `link`
/// URLs, `.calnotes/notes.db` notes, and `user_categories` references.
pub fn rename_category(
    root: &Path,
    field: &str,
    old_value: &str,
    new_value: Option<&str>,
) -> Result<usize> {
    let old = old_value.trim();
    if old.is_empty() {
        return Err("Choose an existing category value.".into());
    }
    let replacement = new_value.map(str::trim).filter(|s| !s.is_empty());
    if replacement == Some(old) {
        return Ok(0);
    }

    let (affected_ids, is_authors) = {
        crate::journal::recover(root)?;
        let lock = crate::journal::LibraryLock::take(root)?;
        let mut db = crate::connect(root)?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let Some(cat) = crate::links::CategoryTable::resolve_on_db(&tx, field)? else {
            return Err(format!("Unsupported category field: {field}").into());
        };
        if !matches!(
            cat.colname.as_str(),
            "authors" | "series" | "tags" | "publisher"
        ) && (!cat.colname.starts_with('#') || cat.is_rating)
        {
            return Err(format!("Unsupported category field: {field}").into());
        }

        let source_ids = cat.find_item_ids(&tx, old)?;
        if source_ids.is_empty() {
            return Ok(0);
        }

        let mut book_ids = BTreeSet::new();
        for &cat_id in &source_ids {
            let mut q = tx.prepare(&format!(
                "SELECT book FROM {} WHERE {} = ?1",
                cat.link_table, cat.fk_col
            ))?;
            for b in q.query_map([cat_id], |r| r.get::<_, i64>(0))? {
                book_ids.insert(b?);
            }
        }

        let target = if let Some(rep) = replacement {
            let db_new = cat.to_db_value(rep);
            let target_matches = cat.find_item_ids(&tx, rep)?;
            let external_target = target_matches
                .iter()
                .copied()
                .find(|id| !source_ids.contains(id));

            // A new name keeps the original row. Merging into an existing
            // category keeps that row and any link it already has.
            let target_id = external_target.unwrap_or(source_ids[0]);
            let series_updates = if external_target.is_some() && cat.is_series {
                let tweak = crate::metadata::series_index_tweak();
                if tweak.as_str() == Some("no_change") {
                    Vec::new()
                } else {
                    let existing_sql = if cat.colname == "series" {
                        "SELECT b.series_index FROM books b JOIN books_series_link l ON l.book = b.id WHERE l.series = ?1".to_owned()
                    } else {
                        format!("SELECT extra FROM {} WHERE value = ?1", cat.link_table)
                    };
                    let mut existing: Vec<f64> = tx
                        .prepare(&existing_sql)?
                        .query_map([target_id], |r| r.get::<_, Option<f64>>(0))?
                        .collect::<rusqlite::Result<Vec<_>>>()?
                        .into_iter()
                        .flatten()
                        .filter(|v| v.is_finite())
                        .collect();
                    let src_idx_sql = if cat.colname == "series" {
                        "SELECT series_index FROM books WHERE id = ?1".to_owned()
                    } else {
                        format!("SELECT extra FROM {} WHERE book = ?1", cat.link_table)
                    };
                    let mut ordered: Vec<(f64, i64)> = Vec::with_capacity(book_ids.len());
                    for &bid in &book_ids {
                        let cur: f64 = tx
                            .query_row(&src_idx_sql, [bid], |r| r.get::<_, Option<f64>>(0))?
                            .filter(|v| v.is_finite())
                            .unwrap_or(1.0);
                        ordered.push((cur, bid));
                    }
                    ordered.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                    let mut out = Vec::with_capacity(ordered.len());
                    for (_, bid) in ordered {
                        let next = crate::metadata::compute_next_series_index(&existing, &tweak);
                        existing.push(next);
                        out.push((bid, next));
                    }
                    out
                }
            } else {
                Vec::new()
            };

            let supports_links = cat.supports_links(&tx)?;
            let table = &cat.table;
            let links = &cat.link_table;
            let key = cat.fk_col;
            for &src_id in &source_ids {
                if src_id == target_id {
                    continue;
                }
                let ids = rusqlite::params![target_id, src_id];
                if supports_links {
                    tx.execute(
                        &format!(
                            "UPDATE {table} SET link=(SELECT link FROM {table} WHERE id=?2)
                         WHERE id=?1 AND coalesce(link,'')='' AND EXISTS
                         (SELECT 1 FROM {table} WHERE id=?2 AND link<>'')"
                        ),
                        ids,
                    )?;
                }
                if !cat.single_per_book {
                    // The link id orders authors and other multi-valued fields.
                    // Keep the earliest credit if a book has both values.
                    tx.execute(
                        &format!(
                            "DELETE FROM {links} WHERE {key} IN (?1,?2)
                         AND id NOT IN (SELECT min(id) FROM {links}
                                        WHERE {key} IN (?1,?2) GROUP BY book)"
                        ),
                        ids,
                    )?;
                }
                tx.execute(&format!("UPDATE {links} SET {key}=?1 WHERE {key}=?2"), ids)?;
                tx.execute(&format!("DELETE FROM {table} WHERE id=?1"), [src_id])?;
            }
            if external_target.is_none() {
                if cat.colname == "authors" {
                    tx.execute(
                        "UPDATE authors SET name = ?1, sort = CASE WHEN sort IS NULL OR rune_lower(sort) = rune_lower(author_to_author_sort(name)) THEN author_to_author_sort(?1) ELSE sort END WHERE id = ?2",
                        rusqlite::params![db_new, target_id],
                    )?;
                } else {
                    tx.execute(
                        &format!(
                            "UPDATE {} SET {} = ?1 WHERE id = ?2",
                            cat.table, cat.value_col
                        ),
                        rusqlite::params![db_new, target_id],
                    )?;
                }
            }
            for (bid, idx) in series_updates {
                if cat.colname == "series" {
                    tx.execute(
                        "UPDATE books SET series_index = ?1 WHERE id = ?2",
                        rusqlite::params![idx, bid],
                    )?;
                } else {
                    tx.execute(
                        &format!("UPDATE {} SET extra = ?1 WHERE book = ?2", cat.link_table),
                        rusqlite::params![idx, bid],
                    )?;
                }
            }
            Some(target_id)
        } else {
            // Delete category value across all books.
            for &src_id in &source_ids {
                tx.execute(
                    &format!("DELETE FROM {} WHERE {} = ?1", cat.link_table, cat.fk_col),
                    [src_id],
                )?;
                tx.execute(
                    &format!("DELETE FROM {} WHERE id = ?1", cat.table),
                    [src_id],
                )?;
            }
            if cat.colname == "authors" {
                for &bid in &book_ids {
                    let has_any: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM books_authors_link WHERE book = ?1)",
                        [bid],
                        |r| r.get(0),
                    )?;
                    if !has_any {
                        tx.execute(
                            "INSERT OR IGNORE INTO authors(name, sort) VALUES ('Unknown', author_to_author_sort('Unknown'))",
                            [],
                        )?;
                        let unk_id: i64 = tx.query_row(
                            "SELECT id FROM authors WHERE name = 'Unknown' COLLATE NOCASE",
                            [],
                            |r| r.get(0),
                        )?;
                        tx.execute(
                            "INSERT OR IGNORE INTO books_authors_link(book, author) VALUES (?1, ?2)",
                            rusqlite::params![bid, unk_id],
                        )?;
                    }
                }
            }
            None
        };

        for &book_id in &book_ids {
            if cat.colname == "authors" {
                crate::metadata::refresh_author_sort(&tx, book_id)?;
            }
            tx.execute(
                "UPDATE books SET last_modified=strftime('%Y-%m-%d %H:%M:%f+00:00','now') WHERE id=?1",
                [book_id],
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO metadata_dirtied(book) VALUES(?1)",
                [book_id],
            )?;
        }
        let extra_pruned =
            crate::metadata::prune_unreferenced(&tx, &cat.table, &cat.link_table, cat.fk_col)?;
        let mut prefs_changed =
            update_user_categories_on_rename(&tx, &cat.colname, old, replacement)?;
        if let Some(rep) = replacement
            && let Some(label) = cat.colname.strip_prefix('#')
            && let Some((col_id, display_raw)) = {
                use rusqlite::OptionalExtension as _;
                tx.query_row(
                    "SELECT id, display FROM custom_columns WHERE lower(label) = lower(?1) AND datatype = 'enumeration'",
                    [label],
                    |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
                )
                .optional()?
            }
        {
            // When merging into an existing item, keep its canonical spelling from SQLite.
            let canonical_rep = target
                .and_then(|tid| {
                    tx.query_row(
                        &format!("SELECT {} FROM {} WHERE id = ?1", cat.value_col, cat.table),
                        [tid],
                        |r| r.get::<_, String>(0),
                    )
                    .ok()
                })
                .unwrap_or_else(|| rep.to_owned());
            let old_lower = old.to_lowercase();
            let rep_lower = canonical_rep.to_lowercase();
            let mut display: serde_json::Value =
                serde_json::from_str(&display_raw).unwrap_or_else(|_| serde_json::json!({}));
            if let Some(obj) = display.as_object_mut() {
                let mut changed = false;
                let mut appended = false;
                let mut new_len = 0usize;
                if let Some(enum_values) = obj
                    .get_mut("enum_values")
                    .and_then(serde_json::Value::as_array_mut)
                {
                    if old_lower == rep_lower {
                        if let Some(slot) = enum_values
                            .iter_mut()
                            .find(|v| v.as_str().is_some_and(|s| s.to_lowercase() == old_lower))
                        {
                            if slot.as_str() != Some(canonical_rep.as_str()) {
                                *slot = serde_json::Value::String(canonical_rep);
                                changed = true;
                            }
                        } else {
                            enum_values.push(serde_json::Value::String(canonical_rep));
                            changed = true;
                            appended = true;
                        }
                    } else if let Some(slot) = enum_values
                        .iter_mut()
                        .find(|v| v.as_str().is_some_and(|s| s.to_lowercase() == rep_lower))
                    {
                        // When no book held the target in SQLite, `canonical_rep` carries the
                        // newly written casing; keep `enum_values` synced with it so future
                        // case-sensitive enum edits stay valid.
                        if slot.as_str() != Some(canonical_rep.as_str()) {
                            *slot = serde_json::Value::String(canonical_rep);
                            changed = true;
                        }
                    } else {
                        if let Some(slot) = enum_values
                            .iter_mut()
                            .find(|v| v.as_str().is_some_and(|s| s.to_lowercase() == old_lower))
                        {
                            *slot = serde_json::Value::String(canonical_rep);
                        } else {
                            enum_values.push(serde_json::Value::String(canonical_rep));
                            appended = true;
                        }
                        changed = true;
                    }
                    new_len = enum_values.len();
                }
                if appended
                    && let Some(enum_colors) = obj
                        .get_mut("enum_colors")
                        .and_then(serde_json::Value::as_array_mut)
                    && !enum_colors.is_empty()
                {
                    while enum_colors.len() < new_len {
                        enum_colors.push(serde_json::Value::String(String::new()));
                    }
                }
                if changed {
                    let encoded = serde_json::to_string(&display)?;
                    tx.execute(
                        "UPDATE custom_columns SET display = ?1 WHERE id = ?2",
                        rusqlite::params![encoded, col_id],
                    )?;
                    prefs_changed = true;
                }
            }
        }
        let backups = crate::notes::change_category(&tx, root, &cat, &source_ids, target)?;
        tx.commit()?;
        backups.publish()?;
        if prefs_changed {
            crate::recovery::backup_settings(&db, root)?;
        }
        drop(db);
        if !extra_pruned.is_empty() && !cat.is_rating {
            crate::notes::delete_items_locked(root, &cat.colname, &extra_pruned, &lock)?;
        }
        (
            book_ids.into_iter().collect::<Vec<_>>(),
            cat.colname == "authors",
        )
    };

    // Refresh OPF sidecars: author renames move book folders and format stems via `edit()`,
    // while all other category renames only need in-place OPF sidecar updates.
    if is_authors {
        let lib = crate::library::Library::open(root)?;
        for book_id in &affected_ids {
            let mut fields = BTreeMap::<String, String>::new();
            if let Some(book) = lib.books.iter().find(|b| b.id == *book_id) {
                fields.insert(
                    "authors".into(),
                    bindery_formats::join_authors(&book.authors),
                );
            }
            edit(root, *book_id, &fields, None)?;
        }
    } else {
        crate::refresh_opfs_in_place(root, &affected_ids)?;
    }
    Ok(affected_ids.len())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateGroup {
    pub reason: String,
    pub book_ids: Vec<i64>,
}

/// Scan the library for duplicate book records sharing an ISBN or normalized title + author.
pub fn find_duplicates(lib: &crate::library::Library) -> Vec<DuplicateGroup> {
    let mut by_isbn = BTreeMap::<String, Vec<i64>>::new();
    let mut by_title_author = BTreeMap::<String, (String, Vec<i64>)>::new();
    for book in &lib.books {
        if let Some(isbns) = book.extra.get("isbn") {
            for raw in isbns {
                if let Some(norm) = crate::metadata::isbn_duplicate_key(raw) {
                    by_isbn.entry(norm).or_default().push(book.id);
                }
            }
        }
        let norm_title: String = book
            .title
            .to_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if !norm_title.is_empty() {
            let norm_author: String = book
                .authors
                .iter()
                .map(|a| {
                    a.to_lowercase()
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .collect::<Vec<_>>()
                .join(" & ");
            let key = format!("{norm_title}||{norm_author}");
            let label = if book.authors.is_empty() {
                book.title.clone()
            } else {
                format!("{} — {}", book.title, book.authors.join(" & "))
            };
            by_title_author
                .entry(key)
                .or_insert_with(|| (label, Vec::new()))
                .1
                .push(book.id);
        }
    }
    let mut groups = Vec::new();
    let mut seen_sets = std::collections::BTreeSet::<Vec<i64>>::new();
    for (isbn, mut ids) in by_isbn {
        ids.sort_unstable();
        ids.dedup();
        if ids.len() >= 2 && seen_sets.insert(ids.clone()) {
            groups.push(DuplicateGroup {
                reason: format!("Same ISBN ({isbn})"),
                book_ids: ids,
            });
        }
    }
    for (_, (label, mut ids)) in by_title_author {
        ids.sort_unstable();
        ids.dedup();
        if ids.len() >= 2 && seen_sets.insert(ids.clone()) {
            groups.push(DuplicateGroup {
                reason: format!("Same title & author: {label}"),
                book_ids: ids,
            });
        }
    }
    groups
}

/// Permanently remove all trashed books and formats under `<root>/.caltrash`.
pub fn empty_trash(root: &Path) -> Result<usize> {
    crate::journal::recover(root)?;
    let _lock = crate::journal::LibraryLock::take(root)?;
    let trash = crate::journal::path_inside(root, Path::new(".caltrash"))?;
    let mut removed = 0usize;
    for sub in ["b", "f"] {
        let dir = crate::journal::path_inside(&trash, Path::new(sub))?;
        if !dir.is_dir() {
            continue;
        }
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                std::fs::remove_dir_all(&path)?;
            } else {
                std::fs::remove_file(&path)?;
            }
            removed += 1;
        }
    }
    let db = crate::connect(root)?;
    if db.table_exists(None, "rune_trash")? {
        db.execute("DELETE FROM rune_trash", [])?;
    }
    Ok(removed)
}
