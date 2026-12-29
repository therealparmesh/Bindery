//! Rebuild metadata.db from calibre OPF sidecars without moving or rewriting book files.
use crate::{Import, Result, custom, journal, metadata};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};
pub struct Recovery {
    pub books: usize,
    pub problems: Vec<String>,
    pub previous: Option<PathBuf>,
}
struct Book {
    id: i64,
    dir: PathBuf,
    uuid: Option<String>,
    added: Option<String>,
    modified: f64,
    fields: BTreeMap<String, String>,
    identifiers: BTreeMap<String, String>,
    custom: BTreeMap<String, Value>,
    annotations: Vec<Value>,
    links: crate::links::LinkMaps,
    warnings: Vec<String>,
}
fn read_sidecar(root: &Path, dir: PathBuf, id: i64) -> Result<Book> {
    let path = journal::path_inside(root, &dir.join("metadata.opf"))?;
    let file = fs::File::open(&path)?;
    let modified = match file.metadata()?.modified()?.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs_f64(),
        Err(e) => -e.duration().as_secs_f64(),
    };
    let xml = bindery_formats::read_opf_text(file)?;
    let doc = bindery_formats::parse_xml_dtd(&xml)?;
    let mi = doc
        .root_element()
        .children()
        .find(|n| n.tag_name().name() == "metadata")
        .ok_or("Missing OPF metadata")?;
    let mut uuid = None;
    let mut record = None;
    let mut added = None;
    let mut custom = BTreeMap::new();
    let mut annotations = Vec::new();
    let mut links = None;
    let mut author_links = None;
    let mut warnings = Vec::new();
    for node in mi.children().filter(|n| n.is_element()) {
        match node.tag_name().name() {
            "identifier" => {
                let scheme = node
                    .attributes()
                    .find(|a| a.name() == "scheme")
                    .map(|a| a.value())
                    .unwrap_or_default();
                let attr_id = node.attribute("id");
                let v = node.text().unwrap_or_default().trim();
                if scheme.eq_ignore_ascii_case("calibre")
                    || (scheme.is_empty() && attr_id == Some("calibre_id"))
                {
                    let num = v
                        .get(..8)
                        .filter(|p| p.eq_ignore_ascii_case("calibre:"))
                        .map_or(v, |_| v[8..].trim());
                    if attr_id == Some("calibre_id") {
                        record = Some(num.parse::<i64>()?);
                    } else if record.is_none()
                        && let Ok(parsed) = num.parse::<i64>()
                    {
                        record = Some(parsed);
                    }
                }
                let stripped_urn_uuid = v
                    .get(..9)
                    .filter(|p| p.eq_ignore_ascii_case("urn:uuid:"))
                    .map(|_| v[9..].trim());
                let is_uuid_candidate = scheme.eq_ignore_ascii_case("uuid")
                    || attr_id == Some("uuid_id")
                    || stripped_urn_uuid.is_some();
                if is_uuid_candidate
                    && (attr_id == Some("uuid_id") || uuid.is_none())
                    && let Ok(parsed) = uuid::Uuid::parse_str(stripped_urn_uuid.unwrap_or(v))
                {
                    uuid = Some(parsed.to_string());
                }
            }
            "meta" => {
                let name = node.attribute("name").unwrap_or_default();
                let v = node.attribute("content").unwrap_or_default();
                if name == "calibre:link_maps" {
                    links = serde_json::from_str(v).ok();
                } else if name == "calibre:author_link_map" {
                    author_links = serde_json::from_str(v).ok();
                }
                if name == "calibre:timestamp" {
                    added = Some(v.to_owned());
                }
                if let Some(k) = name.strip_prefix("calibre:user_metadata:")
                    && k.starts_with('#')
                {
                    match serde_json::from_str::<Value>(v) {
                        Ok(val) if val.is_object() => {
                            custom.insert(k.to_owned(), val);
                        }
                        Ok(_) => warnings.push(format!(
                            "{}: skipped non-object custom metadata {k}",
                            dir.display()
                        )),
                        Err(e) => warnings.push(format!(
                            "{}: skipped malformed custom metadata {k}: {e}",
                            dir.display()
                        )),
                    }
                }
                if name == "calibre:annotation"
                    && let Ok(val) = serde_json::from_str::<Value>(v)
                    && val.is_object()
                {
                    annotations.push(val);
                }
            }
            _ => (),
        }
    }
    if record != Some(id) {
        return Err(format!("OPF book ID {record:?} differs from the folder ID {id}").into());
    }
    let mut opf_meta = bindery_formats::metadata_from_opf_node(mi);
    let identifiers = std::mem::take(&mut opf_meta.identifiers);
    let (fields, _) = Import::from(opf_meta).into_edit();
    Ok(Book {
        id,
        dir,
        uuid,
        added,
        modified,
        fields,
        identifiers,
        custom,
        annotations,
        links: links.unwrap_or_else(|| {
            author_links
                .map(|values| BTreeMap::from([("authors".into(), values)]))
                .unwrap_or_default()
        }),
        warnings,
    })
}
fn scan(root: &Path, problems: &mut Vec<String>) -> Result<Vec<Book>> {
    let mut books = Vec::new();
    let mut todo = vec![PathBuf::new()];
    while let Some(rel) = todo.pop() {
        for entry in fs::read_dir(root.join(&rel))? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if rel.as_os_str().is_empty()
                && (name.starts_with(".bindery") || matches!(&*name, ".caltrash" | ".calnotes"))
            {
                continue;
            }
            let next = rel.join(&*name);
            let id = (!rel.as_os_str().is_empty())
                .then(|| {
                    name.strip_suffix(')')
                        .and_then(|s| s.rsplit_once(" ("))
                        .filter(|(_, id)| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
                        .and_then(|(_, id)| id.parse::<i64>().ok())
                        .filter(|i| *i > 0)
                })
                .flatten();
            if let Some(id) = id {
                if !root.join(&next).join("metadata.opf").exists() {
                    todo.push(next);
                    continue;
                }
                match read_sidecar(root, next.clone(), id) {
                    Ok(mut book) => {
                        problems.append(&mut book.warnings);
                        books.push(book);
                    }
                    Err(e) => problems.push(format!("{}: {e}", next.display())),
                }
            } else {
                todo.push(next);
            }
        }
    }
    books.sort_by(|a, b| a.modified.total_cmp(&b.modified).then(a.dir.cmp(&b.dir)));
    Ok(books)
}
fn add_columns(stage: &Path, books: &[Book], prefs: &Value, report: &mut Recovery) -> Result<()> {
    let mut defs = BTreeMap::new();
    if let Some(fields) = prefs.get("field_metadata").and_then(Value::as_object) {
        for (k, v) in fields
            .iter()
            .filter(|(k, v)| k.starts_with('#') && v["is_custom"] == true)
        {
            defs.insert(k.clone(), v);
        }
    } else {
        for book in books {
            for (k, v) in &book.custom {
                defs.insert(k.clone(), v);
            }
        }
    }
    for (key, v) in defs {
        let kind = v["datatype"].as_str().unwrap_or_default();
        let display = v
            .get("display")
            .filter(|d| d.is_object())
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        let label = key.trim_start_matches('#');
        let multiple = crate::custom::is_multiple_value(&v["is_multiple"])
            || crate::custom::is_multiple_value(&v["is_multiple2"]);
        match custom::create(
            stage,
            label,
            v["name"].as_str().unwrap_or(label),
            kind,
            multiple,
            display,
        ) {
            Ok(col) if v["is_editable"] == false => {
                crate::connect(stage)?
                    .execute("UPDATE custom_columns SET editable=0 WHERE id=?", [col])?;
            }
            Ok(_) => (),
            Err(e) => report.problems.push(format!("Custom column {key}: {e}")),
        }
    }
    Ok(())
}
fn is_format(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    (metadata::valid_extension(&ext)
        && !matches!(
            ext.as_str(),
            "jpg" | "jpeg" | "gif" | "png" | "bmp" | "opf" | "swp" | "swo"
        ))
    .then_some(ext)
}
pub(crate) fn restore_trash_links(
    root: &Path,
    db: &Connection,
    dir: &Path,
    id: i64,
    restored_custom: &std::collections::HashSet<String>,
    pruned: &mut crate::notes::PrunedItems,
) -> Result<()> {
    let mut book = read_sidecar(root, dir.to_owned(), id)?;
    book.fields.retain(|key, _| {
        matches!(
            key.as_str(),
            "authors" | "tags" | "series" | "publisher" | "rating" | "languages"
        )
    });
    let (title_sort, sort, modified): (Option<String>, Option<String>, Option<String>) = db
        .query_row(
            "SELECT sort,author_sort,last_modified FROM books WHERE id=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
    metadata::apply(db, id, &book.fields, pruned)?;
    let columns = custom::columns(db)?;
    for col in &columns {
        if (col.normalized || !restored_custom.contains(&format!("custom_column_{}", col.id)))
            && let Some(v) = book.custom.get(&col.key)
            && v["datatype"].as_str() == Some(col.kind.as_str())
            && let Ok(deleted) = col.restore(db, id, &v["#value#"], &v["#extra#"])
        {
            pruned.record(&col.key, deleted);
        }
    }
    crate::links::fill_missing(db, &columns, &book.links, true)?;
    db.execute(
        "UPDATE books SET sort=?,author_sort=?,last_modified=? WHERE id=?",
        params![title_sort, sort, modified, id],
    )?;
    Ok(())
}

pub(crate) fn restore_trash_entry(
    root: &Path,
    db: &Connection,
    dir: &Path,
    id: i64,
    pruned: &mut crate::notes::PrunedItems,
) -> Result<PathBuf> {
    let book = read_sidecar(root, dir.to_owned(), id)?;
    let columns = custom::columns(db)?;
    restore_book(root, db, &book, &columns, true, None, pruned)?;
    let title = book
        .fields
        .get("title")
        .map(String::as_str)
        .unwrap_or("Unknown");
    let author=db.query_row("SELECT replace(a.name,'|',',') FROM authors a JOIN books_authors_link l ON a.id=l.author WHERE l.book=? ORDER BY l.id LIMIT 1",[id],|r|r.get::<_,String>(0)).optional()?.unwrap_or_else(||"Unknown".into());
    let dest = metadata::directory(id, title, &author);
    db.execute(
        "UPDATE books SET path=? WHERE id=?",
        params![
            dest.to_str()
                .ok_or("Invalid library path")?
                .replace('\\', "/"),
            id
        ],
    )?;
    Ok(dest)
}

fn restore_book(
    root: &Path,
    db: &Connection,
    book: &Book,
    columns: &[custom::Column],
    from_trash: bool,
    mut problems: Option<&mut Vec<String>>,
    pruned: &mut crate::notes::PrunedItems,
) -> Result<()> {
    let dir = journal::path_inside(root, &book.dir)?;
    let title = book
        .fields
        .get("title")
        .map(String::as_str)
        .unwrap_or("Unknown");
    db.execute(
        "INSERT INTO books(id,title,path,has_cover) VALUES(?,?,?,?)",
        params![
            book.id,
            title,
            book.dir
                .to_str()
                .ok_or("Invalid library path")?
                .replace('\\', "/"),
            dir.join("cover.jpg").is_file()
        ],
    )?;
    let mut fields = book.fields.clone();
    fields
        .entry("authors".into())
        .or_insert_with(|| "Unknown".into());
    metadata::apply(db, book.id, &fields, pruned)?;
    if !book.identifiers.is_empty() {
        metadata::replace_identifiers(db, book.id, &book.identifiers)?;
    }
    let added = book
        .added
        .as_deref()
        .and_then(|s| metadata::normalize_datetime(s).ok());
    db.execute("UPDATE books SET uuid=coalesce(?,uuid),timestamp=coalesce(?,timestamp),last_modified=strftime('%Y-%m-%d %H:%M:%f+00:00',?,'unixepoch') WHERE id=?",params![book.uuid,added,book.modified,book.id])?;
    for col in columns {
        if let Some(v) = book.custom.get(&col.key)
            && v["datatype"].as_str() == Some(col.kind.as_str())
        {
            match col.restore(db, book.id, &v["#value#"], &v["#extra#"]) {
                Ok(deleted) => pruned.record(&col.key, deleted),
                Err(e) => {
                    if let Some(problems) = problems.as_deref_mut() {
                        problems.push(format!("{}: skipped {}: {e}", book.dir.display(), col.key));
                    }
                }
            }
        }
    }
    if from_trash {
        crate::links::fill_missing(db, columns, &book.links, true)?;
    }
    let mut formats = Vec::new();
    for file in fs::read_dir(dir)? {
        let file = file?;
        if !file.file_type()?.is_file() || crate::config::file_manager_metadata(&file.file_name()) {
            continue;
        }
        let path = file.path();
        let ext = if from_trash {
            path.extension()
                .and_then(|x| x.to_str())
                .filter(|ext| {
                    metadata::valid_extension(ext)
                        && path.file_name().is_some_and(|f| {
                            !f.eq_ignore_ascii_case("cover.jpg")
                                && !f.eq_ignore_ascii_case("metadata.opf")
                                && !f.eq_ignore_ascii_case("metadata.json")
                        })
                })
                .map(str::to_ascii_lowercase)
        } else {
            is_format(&path)
        };
        if let Some(ext) = ext {
            let info = file.metadata()?;
            formats.push((info.modified()?, path, ext, i64::try_from(info.len())?));
        }
    }
    formats.sort();
    let mut seen = HashSet::new();
    for (_, path, ext, size) in formats {
        if seen.insert(ext.clone()) {
            db.execute(
                "INSERT INTO data(book,format,name,uncompressed_size) VALUES(?,?,?,?)",
                params![
                    book.id,
                    ext.to_ascii_uppercase(),
                    path.file_stem()
                        .and_then(|v| v.to_str())
                        .ok_or("Invalid filename")?,
                    size
                ],
            )?;
        }
    }
    if !book.annotations.is_empty() {
        crate::annotations::restore_opf_annotations(db, book.id, &book.annotations)?;
    }
    let _ = db.execute(
        "UPDATE books_pages_link SET needs_scan = 1 WHERE book = ?1",
        [book.id],
    );
    db.execute("DELETE FROM metadata_dirtied WHERE book=?", [book.id])?;
    let _ = db.execute("DELETE FROM annotations_dirtied WHERE book=?", [book.id]);
    Ok(())
}
fn previous(root: &Path, live: &Path) -> Result<Option<PathBuf>> {
    if !live.exists() {
        return Ok(None);
    }
    let mut backup = tempfile::NamedTempFile::new_in(root)?;
    io::copy(&mut fs::File::open(live)?, backup.as_file_mut())?;
    backup.as_file().sync_all()?;
    let mut backup = backup;
    for n in 0.. {
        let dest = root.join(if n == 0 {
            "metadata_pre_restore.db".into()
        } else {
            format!("metadata_pre_restore_{n}.db")
        });
        match backup.persist_noclobber(&dest) {
            Ok(_) => return Ok(Some(dest)),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => backup = e.file,
            Err(e) => return Err(e.error.into()),
        }
    }
    unreachable!()
}
// Hold SQLite's writer lock while scanning on-disk files. A genuinely corrupt
// database may have no lockable SQLite header, but must still be recoverable.
fn lock_original(live: &Path) -> Result<Option<Connection>> {
    if !live.is_file() {
        return Ok(None);
    }
    let db = Connection::open_with_flags(live, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.busy_timeout(std::time::Duration::ZERO)?;
    // Flush any pending WAL frames into the main database file before taking
    // the pre-restore backup copy so uncheckpointed writes are not lost.
    match db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i64>(2)?,
        ))
    }) {
        Ok((busy, log, checkpointed)) if busy != 0 || (log > 0 && checkpointed < log) => {
            return Err(
                "Cannot checkpoint the library database WAL for recovery while another reader or writer is active."
                    .into(),
            );
        }
        Ok(_) => {}
        Err(rusqlite::Error::SqliteFailure(e, _))
            if matches!(
                e.code,
                rusqlite::ErrorCode::NotADatabase | rusqlite::ErrorCode::DatabaseCorrupt
            ) =>
        {
            return Ok(None);
        }
        Err(e) => {
            return Err(format!(
                "Cannot checkpoint the existing library database for recovery: {e}"
            )
            .into());
        }
    }
    match db.execute_batch("BEGIN EXCLUSIVE") {
        Ok(()) => Ok(Some(db)),
        Err(rusqlite::Error::SqliteFailure(e, _))
            if matches!(
                e.code,
                rusqlite::ErrorCode::NotADatabase | rusqlite::ErrorCode::DatabaseCorrupt
            ) =>
        {
            Ok(None)
        }
        Err(e) => {
            Err(format!("Cannot lock the existing library database for recovery: {e}").into())
        }
    }
}
pub fn restore(root: &Path) -> Result<Recovery> {
    let root = root.canonicalize()?;
    journal::recover(&root)?;
    let _lock = journal::LibraryLock::take(&root)?;
    let live = journal::path_inside(&root, Path::new("metadata.db"))?;
    let original = lock_original(&live)?;
    let mut report = Recovery {
        books: 0,
        problems: vec![],
        previous: None,
    };
    let books = scan(&root, &mut report.problems)?;
    if books.is_empty() {
        return Err("No recoverable book sidecars found. Existing database preserved.".into());
    }
    let stage = tempfile::Builder::new()
        .prefix(".bindery-restore-")
        .tempdir_in(&root)?;
    crate::create(stage.path())?;
    let prefs = match fs::read(journal::path_inside(
        &root,
        Path::new("metadata_db_prefs_backup.json"),
    )?) {
        Ok(b) => match serde_json::from_slice::<Value>(&b) {
            Ok(value) if value.is_object() => value,
            _ => {
                report
                    .problems
                    .push("Could not read library preferences backup".into());
                Value::Null
            }
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => Value::Null,
        Err(e) => return Err(e.into()),
    };
    add_columns(stage.path(), &books, &prefs, &mut report)?;
    let mut db = crate::connect(stage.path())?;
    {
        let tx = db.transaction()?;
        write_preferences(&tx, &prefs, false)?;
        tx.commit()?;
    }
    if let Some(old) = &original
        && let Ok(Some(uuid)) = old
            .query_row("SELECT uuid FROM library_id LIMIT 1", [], |r| {
                r.get::<_, String>(0)
            })
            .optional()
    {
        db.execute("UPDATE library_id SET uuid=?", [uuid])?;
    }
    let columns = custom::columns(&db)?;
    let mut recovered_links = Vec::new();
    for book in &books {
        let tx = db.transaction()?;
        let mut book_warnings = Vec::new();
        let mut ignored_pruned = crate::notes::PrunedItems::default();
        match restore_book(
            &root,
            &tx,
            book,
            &columns,
            false,
            Some(&mut book_warnings),
            &mut ignored_pruned,
        ) {
            Ok(()) => {
                tx.commit()?;
                report.books += 1;
                report.problems.extend(book_warnings);
                if !book.links.is_empty() {
                    recovered_links.push(book);
                }
            }
            Err(e) => report.problems.push(format!("{}: {e}", book.dir.display())),
        }
    }
    if report.books == 0 {
        return Err(format!("No book could be recovered. {}", report.problems.join("\n")).into());
    }
    // calibre resolves conflicting category links by the book's added date.
    recovered_links.sort_by_cached_key(|book| {
        std::cmp::Reverse(book.added.as_deref().and_then(|s| {
            chrono::DateTime::parse_from_rfc3339(&metadata::normalize_iso_string(s.trim())).ok()
        }))
    });
    let tx = db.transaction()?;
    for book in recovered_links {
        crate::links::fill_missing(&tx, &columns, &book.links, false)?;
    }
    tx.commit()?;
    let rebuilt_notes =
        crate::notes::rebuild_from_backups(&db, &root, stage.path(), &mut report.problems)?;
    let integrity: String = db.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    if integrity != "ok" {
        return Err(integrity.into());
    }
    drop(db);
    let recovered = stage.path().join("metadata.db");
    // Windows requires write access for FlushFileBuffers. Never create or
    // truncate the database that just passed the integrity check.
    fs::File::options()
        .write(true)
        .open(&recovered)?
        .sync_all()?;
    report.previous = previous(&root, &live)?;
    // Release the exclusive handle and remove stale SQLite sidecars from any
    // previous WAL/journal state before atomically swapping the rebuilt database.
    drop(original);
    for sidecar in ["metadata.db-wal", "metadata.db-journal", "metadata.db-shm"] {
        if let Err(e) = fs::remove_file(root.join(sidecar))
            && e.kind() != io::ErrorKind::NotFound
        {
            return Err(e.into());
        }
    }
    fs::rename(recovered, live)?;
    if let Some(rebuilt_notes) = rebuilt_notes {
        rebuilt_notes.commit(&root)?;
    }
    #[cfg(unix)]
    fs::File::open(&root)?.sync_all()?;
    Ok(report)
}

fn write_preferences(
    tx: &Connection,
    prefs: &Value,
    always_write_field_metadata: bool,
) -> Result<()> {
    if let Some(prefs_map) = prefs.as_object() {
        for (k, v) in prefs_map {
            tx.execute(
                "INSERT OR REPLACE INTO preferences(key,val) VALUES(?,?)",
                params![k, v.to_string()],
            )?;
        }
    }
    let rebuilt = rebuild_field_metadata(tx, prefs.get("field_metadata"))?;
    if always_write_field_metadata
        || prefs.get("field_metadata").is_some()
        || rebuilt.as_object().is_some_and(|m| !m.is_empty())
    {
        tx.execute(
            "INSERT OR REPLACE INTO preferences(key,val) VALUES('field_metadata',?)",
            [rebuilt.to_string()],
        )?;
    }
    Ok(())
}

fn rebuild_field_metadata(db: &Connection, existing: Option<&Value>) -> Result<Value> {
    let mut fields = existing
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    fields.retain(|k, _| !k.starts_with('#'));
    for col in custom::columns(db)? {
        if col.kind == "series" {
            let idx_key = format!("{}_index", col.key);
            fields.insert(idx_key.clone(), custom::series_index_metadata(&idx_key));
        }
        fields.insert(col.key.clone(), col.field_metadata());
    }
    Ok(Value::Object(fields))
}

pub(crate) fn settings(db: &Connection) -> Result<Value> {
    let mut prefs = serde_json::Map::new();
    let mut q = db.prepare("SELECT key,val FROM preferences")?;
    for pair in q.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
    })? {
        let (k, v) = pair?;
        let Some(v) = v else {
            continue;
        };
        if v.trim().is_empty() {
            continue;
        }
        let parsed = serde_json::from_str(&v).unwrap_or(Value::String(v));
        prefs.insert(k, parsed);
    }
    let existing = prefs.remove("field_metadata");
    let fields = rebuild_field_metadata(db, existing.as_ref())?;
    prefs.insert("field_metadata".into(), fields);
    Ok(prefs.into())
}

pub(crate) fn write_settings_backup(root: &Path, snapshot: &Value) -> Result<()> {
    use std::io::Write;
    let destination = journal::path_inside(root, Path::new("metadata_db_prefs_backup.json"))?;
    let mut backup = tempfile::NamedTempFile::new_in(root)?;
    serde_json::to_writer_pretty(backup.as_file_mut(), snapshot)?;
    backup.flush()?;
    backup.as_file().sync_all()?;
    backup.persist(destination)?;
    Ok(())
}

pub(crate) fn backup_settings(db: &Connection, root: &Path) -> Result<()> {
    write_settings_backup(root, &settings(db)?)
}

/// Create a new library with matching preferences and custom columns.
pub fn clone_settings(source: &Path, dest: &Path) -> Result<()> {
    let source = source.canonicalize()?;
    fs::create_dir_all(dest)?;
    let dest = dest.canonicalize()?;
    if source == dest {
        return Err("Choose a different folder for the cloned library".into());
    }
    let _lock = journal::LibraryLock::take(&dest)?;
    crate::require_empty_library_folder(&dest)?;
    journal::recover(&source)?;
    let mut source_db = crate::connect_read(&source)?;
    let snapshot = source_db.transaction()?;
    let preferences = settings(&snapshot)?;
    snapshot.commit()?;
    let stage = tempfile::tempdir_in(&dest)?;
    crate::create(stage.path())?;
    let mut report = Recovery {
        books: 0,
        problems: Vec::new(),
        previous: None,
    };
    add_columns(stage.path(), &[], &preferences, &mut report)?;
    if !report.problems.is_empty() {
        return Err(report.problems.join("\n").into());
    }
    let mut out = crate::connect(stage.path())?;
    let tx = out.transaction()?;
    write_preferences(&tx, &preferences, true)?;
    tx.commit()?;
    drop(out);
    let mut file = tempfile::NamedTempFile::new_in(&dest)?;
    io::copy(
        &mut fs::File::open(stage.path().join("metadata.db"))?,
        file.as_file_mut(),
    )?;
    file.as_file().sync_all()?;
    file.persist_noclobber(dest.join("metadata.db"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn restore_from_trash_preserves_custom_column_category_links() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let col_id = custom::create(&root, "shelf", "Shelf", "text", false, json!({})).unwrap();
        let src = dir.path().join("book.txt");
        fs::write(&src, b"body").unwrap();
        let id = crate::add(
            &root,
            &src,
            &Import {
                title: "Linked".into(),
                authors: vec!["Author".into()],
                fields: BTreeMap::from([("#shelf".into(), "Rare".into())]),
                ..Default::default()
            },
        )
        .unwrap();

        {
            let db = crate::connect(&root).unwrap();
            db.execute(
                &format!(
                    "UPDATE custom_column_{col_id} SET link='https://example.com/rare' WHERE value='Rare'"
                ),
                [],
            )
            .unwrap();
        }
        crate::remove(&root, id).unwrap();
        {
            let db = crate::connect(&root).unwrap();
            db.execute(
                &format!("DELETE FROM custom_column_{col_id} WHERE value='Rare'"),
                [],
            )
            .unwrap();
        }

        crate::restore_book(&root, id).unwrap();
        let db = crate::connect_read(&root).unwrap();
        let link: String = db
            .query_row(
                &format!("SELECT link FROM custom_column_{col_id} WHERE value='Rare'"),
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(link, "https://example.com/rare");
    }

    #[test]
    fn trash_restore_and_recovery_handle_custom_column_type_and_cardinality_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        custom::create(&root, "genre", "Genre", "text", true, json!({})).unwrap();
        custom::create(&root, "code", "Code", "text", false, json!({})).unwrap();
        custom::create(&root, "notes", "Notes", "comments", false, json!({})).unwrap();
        custom::create(&root, "count", "Count", "int", false, json!({})).unwrap();
        let src = dir.path().join("book.txt");
        fs::write(&src, b"body").unwrap();
        let id = crate::add(
            &root,
            &src,
            &Import {
                title: "Shifted".into(),
                authors: vec!["Author".into()],
                fields: BTreeMap::from([
                    ("#genre".into(), "Fantasy, Sci-Fi".into()),
                    ("#code".into(), "ABC".into()),
                    ("#notes".into(), "Important note".into()),
                    ("#count".into(), "42".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();

        crate::remove(&root, id).unwrap();
        custom::delete(&root, "genre").unwrap();
        custom::create(&root, "genre", "Genre", "text", false, json!({})).unwrap();
        custom::delete(&root, "code").unwrap();
        custom::create(&root, "code", "Code", "rating", false, json!({})).unwrap();
        custom::delete(&root, "notes").unwrap();
        custom::create(&root, "notes", "Notes", "comments", false, json!({})).unwrap();
        custom::delete(&root, "count").unwrap();
        custom::create(&root, "count", "Count", "int", false, json!({})).unwrap();

        crate::restore_book(&root, id).unwrap();
        let meta = crate::metadata(&root, id).unwrap();
        assert_eq!(meta["#genre"], "Fantasy, Sci-Fi");
        assert!(meta["#code"].is_null());
        assert_eq!(meta["#notes"], "Important note");
        assert_eq!(meta["#count"], 42);
        {
            let db = crate::connect_read(&root).unwrap();
            let genre_id: i64 = db
                .query_row(
                    "SELECT id FROM custom_columns WHERE label='genre'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let count: i64 = db
                .query_row(
                    &format!(
                        "SELECT COUNT(*) FROM books_custom_column_{genre_id}_link WHERE book=?"
                    ),
                    [id],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(count, 1);
        }

        let report = restore(&root).unwrap();
        assert_eq!(report.books, 1);
        assert!(report.problems.is_empty(), "{:?}", report.problems);
        let recovered = crate::metadata(&root, id).unwrap();
        assert_eq!(recovered["#genre"], "Fantasy, Sci-Fi");
        assert!(recovered["#code"].is_null());
        assert_eq!(recovered["#notes"], "Important note");
        assert_eq!(recovered["#count"], 42);
    }

    #[test]
    fn trash_fallback_restore_ignores_mixed_case_sidecars_and_invalid_extensions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        fs::write(&src, b"body").unwrap();
        let id = crate::add(
            &root,
            &src,
            &Import {
                title: "Fallback".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
        )
        .unwrap();

        crate::remove(&root, id).unwrap();
        {
            let db = crate::connect(&root).unwrap();
            db.execute("DELETE FROM rune_trash WHERE id=?", [id])
                .unwrap();
        }
        let trash_dir = root.join(format!(".caltrash/b/{id}"));
        fs::write(trash_dir.join("Metadata.JSON"), br#"{"title":"Fallback"}"#).unwrap();
        fs::write(trash_dir.join("COVER.JPG"), b"jpg").unwrap();
        fs::write(trash_dir.join("extra.bad-ext"), b"bad").unwrap();
        fs::write(trash_dir.join(format!("extra.{}", "a".repeat(33))), b"long").unwrap();
        fs::write(trash_dir.join("Fallback - Author.kfx-zip"), b"kfx").unwrap();

        crate::restore_book(&root, id).unwrap();
        let meta = crate::metadata(&root, id).unwrap();
        assert_eq!(meta["formats"], json!(["KFX-ZIP", "TXT"]));
    }

    #[test]
    fn recovery_restore_skips_overlong_format_extensions() {
        let ok_ext = "a".repeat(32);
        let too_long = "a".repeat(33);
        assert_eq!(
            is_format(Path::new(&format!("book.{ok_ext}"))),
            Some(ok_ext)
        );
        assert_eq!(is_format(Path::new(&format!("book.{too_long}"))), None);

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        fs::write(&src, b"body").unwrap();
        let id = crate::add(
            &root,
            &src,
            &Import {
                title: "Recovered".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let book_dir = root.join(
            crate::metadata(&root, id).unwrap()["path"]
                .as_str()
                .unwrap(),
        );
        fs::write(book_dir.join(format!("extra.{too_long}")), b"long").unwrap();

        let report = restore(&root).unwrap();
        assert_eq!(report.books, 1);
        assert!(report.problems.is_empty(), "{:?}", report.problems);
        let meta = crate::metadata(&root, id).unwrap();
        assert_eq!(meta["formats"], json!(["TXT"]));
    }

    #[test]
    fn backup_settings_and_clone_tolerate_empty_and_non_json_preference_values() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        let cloned = dir.path().join("Cloned");
        crate::create(&root).unwrap();
        {
            let db = crate::connect(&root).unwrap();
            db.execute(
                "INSERT OR REPLACE INTO preferences(key,val) VALUES('empty_legacy','')",
                [],
            )
            .unwrap();
            db.execute(
                "INSERT OR REPLACE INTO preferences(key,val) VALUES('raw_legacy','NaN')",
                [],
            )
            .unwrap();
            backup_settings(&db, &root).unwrap();
        }
        let backup: Value =
            serde_json::from_slice(&fs::read(root.join("metadata_db_prefs_backup.json")).unwrap())
                .unwrap();
        assert!(backup.get("empty_legacy").is_none());
        assert_eq!(backup["raw_legacy"], "NaN");

        clone_settings(&root, &cloned).unwrap();
        assert!(cloned.join("metadata.db").is_file());
    }

    #[test]
    fn restore_handles_opf3_uuid_null_display_is_multiple2_floats_and_warns_on_bad_custom_values() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        let book_dir = root.join("Author").join("Legacy Book (7)");
        fs::create_dir_all(&book_dir).unwrap();
        fs::write(book_dir.join("Legacy Book - Author.txt"), b"body").unwrap();

        let expected_uuid = "12345678-1234-4234-8234-123456789abc";
        let tags2_meta = json!({
            "datatype": "text",
            "name": "Tags 2",
            "label": "tags2",
            "is_multiple": null,
            "is_multiple2": {"cache_to_list": "|", "list_to_ui": ", ", "ui_to_list": ","},
            "display": null,
            "#value#": ["Alpha", "Beta"],
            "#extra#": null
        });
        let score_meta = json!({
            "datatype": "int",
            "name": "Score",
            "label": "score",
            "is_multiple": false,
            "display": {},
            "#value#": 8.0,
            "#extra#": null
        });
        let stars_meta = json!({
            "datatype": "rating",
            "name": "Stars",
            "label": "stars",
            "is_multiple": false,
            "display": {},
            "#value#": 6.0,
            "#extra#": null
        });
        let status_meta = json!({
            "datatype": "enumeration",
            "name": "Status",
            "label": "status",
            "is_multiple": false,
            "display": {"enum_values": ["Read", "Unread"]},
            "#value#": "LegacyRemovedValue",
            "#extra#": null
        });
        let esc = bindery_formats::escape_xml_text;
        let opf = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" unique-identifier="uuid_id" version="3.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:identifier opf:scheme="calibre" id="calibre_id">7</dc:identifier>
    <dc:identifier id="uuid_id">urn:uuid:{expected_uuid}</dc:identifier>
    <dc:title>Legacy Book</dc:title>
    <dc:creator>Author</dc:creator>
    <meta name="calibre:user_metadata:#tags2" content="{}"/>
    <meta name="calibre:user_metadata:#score" content="{}"/>
    <meta name="calibre:user_metadata:#stars" content="{}"/>
    <meta name="calibre:user_metadata:#status" content="{}"/>
    <meta name="calibre:user_metadata:#broken" content="{{not valid json"/>
  </metadata>
</package>"#,
            esc(&tags2_meta.to_string()),
            esc(&score_meta.to_string()),
            esc(&stars_meta.to_string()),
            esc(&status_meta.to_string()),
        );
        fs::write(book_dir.join("metadata.opf"), opf).unwrap();

        let report = restore(&root).unwrap();
        assert_eq!(report.books, 1);
        assert!(
            report.problems.iter().any(|p| p.contains("#broken")),
            "{:?}",
            report.problems
        );
        assert!(
            report.problems.iter().any(|p| p.contains("#status")),
            "{:?}",
            report.problems
        );

        let meta = crate::metadata(&root, 7).unwrap();
        assert_eq!(meta["uuid"], expected_uuid);
        assert_eq!(meta["#tags2"], json!(["Alpha", "Beta"]));
        assert_eq!(meta["#score"], 8);
        assert_eq!(meta["#stars"], 6);
        assert!(meta["#status"].is_null());
    }
}
