//! Scoped Kobo shelf edits. A content row must already correspond to the selected sideloaded file.
use crate::{
    DeviceBook,
    device_db::{has as contains_column, table_exists},
    folder::{self, Profile, Storage},
    kobo_metadata,
};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, params, types::Value as Sql,
};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    error::Error,
    fs,
    path::{Component, Path},
};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;
#[derive(Clone, Copy)]
pub enum Action {
    Add,
    CreateAndAdd,
    Remove,
    Configured,
}

fn protected(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "shortlist"
            | "wishlist"
            | "im_reading"
            | "read"
            | "closed"
            | "expired"
            | "preview"
            | "recommendation"
    )
}
fn check_name(name: &str) -> Result<()> {
    if name.trim().is_empty() || name.chars().any(char::is_control) || protected(name) {
        return Err(
            "Choose a named user shelf. System shelves and reading status are protected.".into(),
        );
    }
    Ok(())
}

fn parse_ignore_names(prefs: &Value) -> BTreeSet<String> {
    prefs["ignore_collections_names"]
        .as_str()
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn collection_columns(prefs: &Value, legacy: bool) -> &str {
    prefs["collections_columns"]
        .as_str()
        .or_else(|| {
            legacy
                .then(|| prefs["extra_customization"][0].as_str())
                .flatten()
        })
        .unwrap_or_default()
}

fn shelves_for_book(
    prefs: &Value,
    legacy: bool,
    book_meta: &Value,
    stored: Option<&bindery_catalogue::template::Stored>,
    exclude: &BTreeSet<String>,
    strict_columns: bool,
) -> Result<BTreeSet<String>> {
    let use_columns = prefs["use_collections_columns"].as_bool().unwrap_or(true);
    let use_template = prefs["use_collections_template"].as_bool().unwrap_or(false);
    let mut selected = BTreeSet::new();
    if use_columns {
        let columns = collection_columns(prefs, legacy);
        for field in columns.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let val = if let Some(v) = book_meta.get(field) {
                v
            } else if field.starts_with('#') {
                &book_meta["user_metadata"][field]["#value#"]
            } else if strict_columns {
                return Err(format!("No cached collection column named {field}").into());
            } else {
                continue;
            };
            let values = if let Some(list) = val.as_array() {
                list.iter().filter_map(Value::as_str).collect()
            } else {
                val.as_str().into_iter().collect::<Vec<_>>()
            };
            for value in values {
                let v = value.trim();
                if !v.is_empty()
                    && !exclude.iter().any(|e| e.eq_ignore_ascii_case(v))
                    && !protected(v)
                {
                    selected.insert(v.to_owned());
                }
            }
        }
    }
    if use_template {
        let template = prefs["collections_template"].as_str().unwrap_or_default();
        if !template.trim().is_empty() {
            let rendered = kobo_metadata::render_template(template, book_meta, stored)?;
            for value in rendered.split(',') {
                let v = value.trim();
                if !v.is_empty()
                    && !exclude.iter().any(|e| e.eq_ignore_ascii_case(v))
                    && !protected(v)
                {
                    selected.insert(v.to_owned());
                }
            }
        }
    }
    Ok(selected)
}

pub(crate) fn allows_newer_firmware(prefs: &Value, legacy: bool) -> bool {
    if legacy {
        prefs["extra_customization"][6]
            .as_bool()
            .or_else(|| prefs["support_newer_firmware"].as_bool())
            .unwrap_or(false)
    } else {
        prefs["support_newer_firmware"].as_bool().unwrap_or(false)
    }
}

fn active_library_path(explicit: Option<&Path>) -> Option<std::path::PathBuf> {
    if let Some(p) = explicit
        && p.join("metadata.db").is_file()
    {
        return Some(p.to_path_buf());
    }
    let global = folder::config_file("global.py.json").ok()?;
    let path = global["library_path"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(std::path::PathBuf::from)?;
    path.join("metadata.db").is_file().then_some(path)
}

fn configured(
    root: &Path,
    main: &Path,
    profile: &Profile,
    slot: Storage,
    path: &str,
    prefs: &Value,
    library: Option<&Path>,
) -> Result<(BTreeSet<String>, bool)> {
    let legacy = profile.config == "KOBO";
    let use_columns = prefs["use_collections_columns"].as_bool().unwrap_or(true);
    let use_template = prefs["use_collections_template"].as_bool().unwrap_or(false);
    let manage = prefs["manage_collections"].as_bool().unwrap_or(true);
    if !manage || (!use_columns && !use_template) {
        return Err("Collection management is disabled in this device’s settings".into());
    }
    let columns = collection_columns(prefs, legacy);
    let template = prefs["collections_template"].as_str().unwrap_or_default();
    if (!use_columns || columns.trim().is_empty()) && (!use_template || template.trim().is_empty())
    {
        return Err(
            "No collection columns or template are configured. Enter a shelf name to add this book."
                .into(),
        );
    }
    let lib_dir = active_library_path(library);
    let lib_db = lib_dir.as_ref().and_then(|dir| {
        crate::folder::open_sqlite(&dir.join("metadata.db"), OpenFlags::SQLITE_OPEN_READ_ONLY).ok()
    });
    let stored = lib_db
        .as_ref()
        .and_then(|db| bindery_catalogue::template::Stored::read(db).ok());

    let mut cached_entry: Option<Value> = None;
    let cache = root.join(&profile.cache);
    if cache.symlink_metadata().is_ok() {
        if !cache.canonicalize()?.starts_with(root) {
            return Err("Device metadata cache points outside the reader".into());
        }
        if let Ok(raw) = fs::read(&cache)
            && let Ok(rows) = serde_json::from_slice::<Vec<Value>>(&raw)
        {
            cached_entry = rows.into_iter().find(|v| v["lpath"] == path);
        }
    }

    let (book_meta, strict_columns) = if let Some(b) = cached_entry {
        (b, true)
    } else if let (Some(lib_dir), Some(lib_db)) = (lib_dir.as_deref(), lib_db.as_ref()) {
        let mut dev_book = DeviceBook {
            title: Path::new(path)
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            authors: vec![],
            path: path.to_owned(),
            uuid: None,
            application_id: None,
            kobo: None,
            collections: vec![],
        };
        if let Ok(kobo_db) = crate::folder::open_sqlite(
            &main.join(".kobo/KoboReader.sqlite"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        ) {
            let prefix = if slot == Storage::Main {
                "/mnt/onboard/"
            } else {
                "/mnt/sd/"
            };
            let raw_id = format!("{prefix}{path}");
            let url_id = format!("file://{raw_id}");
            if let Ok(Some((title, attr))) = kobo_db
                .query_row(
                    "SELECT Title, Attribution FROM content WHERE BookID IS NULL AND ContentID IN (?,?) LIMIT 1",
                    params![url_id, raw_id],
                    |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?,
                            r.get::<_, Option<String>>(1)?,
                        ))
                    },
                )
                .optional()
            {
                if let Some(t) = title.filter(|s| !s.trim().is_empty()) {
                    dev_book.title = t;
                }
                if let Some(a) = attr.filter(|s| !s.trim().is_empty()) {
                    dev_book.authors = a
                        .split('&')
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .collect();
                }
            }
        } else if let Ok(embedded) = bindery_formats::read_metadata(&root.join(path)) {
            if !embedded.title.trim().is_empty() {
                dev_book.title = embedded.title;
            }
            if !embedded.authors.is_empty() {
                dev_book.authors = embedded.authors;
            }
        }
        let Some((_, meta)) = kobo_metadata::resolve_library_book(lib_db, lib_dir, &dev_book)?
        else {
            return Err(
                "This book has no calibre metadata cache entry. Choose a shelf by name.".into(),
            );
        };
        (meta, false)
    } else {
        return Err(
            "This book has no calibre metadata cache entry. Choose a shelf by name.".into(),
        );
    };
    let exclude = parse_ignore_names(prefs);
    let selected = shelves_for_book(
        prefs,
        legacy,
        &book_meta,
        stored.as_ref(),
        &exclude,
        strict_columns,
    )?;
    Ok((selected, prefs["create_collections"] == true))
}

/// Remove or soft-delete empty Kobo bookshelves, preserving protected/system
/// shelves (`Shortlist`, `Wishlist`, `Type = 'SystemTag'`) and `ignore_names`.
pub fn delete_empty_bookshelves(
    conn: &Connection,
    ignore_names: &BTreeSet<String>,
) -> Result<usize> {
    if !table_exists(conn, "Shelf")? || !table_exists(conn, "ShelfContent")? {
        return Ok(0);
    }
    let has_type = contains_column(conn, "Shelf", "Type")?;
    let has_id = contains_column(conn, "Shelf", "Id")?;
    let has_internal = contains_column(conn, "Shelf", "InternalName")?;
    let has_activity = table_exists(conn, "Activity")?
        && contains_column(conn, "Activity", "Type")?
        && contains_column(conn, "Activity", "Id")?;

    let sql = format!(
        "SELECT s.Name, {}, {}, {}, lower(CAST(COALESCE(s._IsSynced, 'false') AS TEXT)), typeof(s._IsDeleted) \
         FROM Shelf s \
         WHERE lower(CAST(COALESCE(s._IsDeleted, 'false') AS TEXT)) IN ('false', '0') \
           AND NOT EXISTS ( \
               SELECT 1 FROM ShelfContent sc \
               WHERE sc.ShelfName = s.Name \
                 AND lower(CAST(COALESCE(sc._IsDeleted, 'false') AS TEXT)) IN ('false', '0') \
           )",
        if has_internal {
            "coalesce(s.InternalName, '')"
        } else {
            "''"
        },
        if has_type { "s.Type" } else { "NULL" },
        if has_id {
            "coalesce(s.Id, s.Name)"
        } else {
            "s.Name"
        },
    );

    let mut stmt = conn.prepare(&sql)?;
    let candidates: Vec<(String, String, Option<String>, String, String, String)> = stmt
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })?
        .collect::<std::result::Result<_, _>>()?;
    drop(stmt);

    let time = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let mut removed = 0usize;
    for (name, internal, typ, shelf_id, synced, deleted_type) in candidates {
        if protected(&name)
            || protected(&internal)
            || typ
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case("SystemTag"))
            || ignore_names.contains(&name)
            || ignore_names
                .iter()
                .any(|ignored| ignored.eq_ignore_ascii_case(&name))
        {
            continue;
        }
        let is_synced = matches!(synced.as_str(), "true" | "1");
        if is_synced {
            let deleted_val = if deleted_type.eq_ignore_ascii_case("integer") {
                Sql::Integer(1)
            } else {
                Sql::Text("true".into())
            };
            conn.execute(
                "UPDATE Shelf SET _IsDeleted = ?, LastModified = ? WHERE Name = ?",
                params![deleted_val, time, name],
            )?;
        } else {
            conn.execute("DELETE FROM Shelf WHERE Name = ?", [&name])?;
        }
        if has_activity {
            let _ = conn.execute(
                "DELETE FROM Activity WHERE Type = 'Shelf' AND Id = ?",
                [&shelf_id],
            );
        }
        removed += 1;
    }
    Ok(removed)
}

struct ShelfValues {
    version: i64,
    f: Sql,
    t: Sql,
    time: String,
}
fn apply(
    tx: &Transaction<'_>,
    id: &str,
    name: &str,
    action: Action,
    options: &ShelfValues,
) -> Result<bool> {
    let ShelfValues {
        version,
        f,
        t,
        time,
    } = options;
    let version = *version;
    check_name(name)?;
    let row:Option<(String,Option<String>,bool)>=tx.query_row(
        if version>=64 {"SELECT coalesce(InternalName,''), Type, lower(CAST(coalesce(_IsDeleted,'false') AS TEXT)) IN ('true','1') FROM Shelf WHERE Name=?"}
        else{"SELECT coalesce(InternalName,''), NULL, lower(CAST(coalesce(_IsDeleted,'false') AS TEXT)) IN ('true','1') FROM Shelf WHERE Name=?"},
        [name],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
    if row.as_ref().is_some_and(|(internal, typ, _)| {
        protected(internal)
            || typ
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case("SystemTag"))
    }) {
        return Err("The selected shelf is managed by the reader firmware".into());
    }
    if matches!(action, Action::Remove) {
        if row.is_none() {
            return Ok(false);
        }
        let synced: Option<bool> = tx
            .query_row(
                "SELECT lower(CAST(coalesce(_IsSynced,'false') AS TEXT)) IN ('true','1') FROM ShelfContent WHERE ContentId=? AND ShelfName=?",
                params![id, name],
                |r| r.get(0),
            )
            .optional()?;
        let changed = match synced {
            None => false,
            Some(true) => {
                tx.execute(
                    "UPDATE ShelfContent SET _IsDeleted=?, DateModified=? WHERE ContentId=? AND ShelfName=?",
                    params![t, time, id, name],
                )? != 0
            }
            Some(false) => {
                tx.execute(
                    "DELETE FROM ShelfContent WHERE ContentId=? AND ShelfName=?",
                    params![id, name],
                )? != 0
            }
        };
        if changed {
            let _ = tx.execute(
                "UPDATE Shelf SET LastModified=? WHERE Name=?",
                params![time, name],
            );
        }
        return Ok(changed);
    }
    let allow_create = matches!(action, Action::CreateAndAdd);
    match row {
        None if !allow_create => return Ok(false),
        None if version < 64 => {
            tx.execute("INSERT INTO Shelf(CreationDate,InternalName,LastModified,Name,_IsDeleted,_IsVisible,_IsSynced) VALUES(?1,?2,?1,?2,?3,?4,?3)",params![time,name,f,t])?;
        }
        None => {
            tx.execute("INSERT INTO Shelf(CreationDate,InternalName,LastModified,Name,_IsDeleted,_IsVisible,_IsSynced,Id,Type) VALUES(?1,?2,?1,?2,?3,?4,?3,?2,'UserTag')",params![time,name,f,t])?;
        }
        Some((_, _, true)) if allow_create => {
            tx.execute(
                "UPDATE Shelf SET _IsDeleted=?, LastModified=? WHERE Name=?",
                params![f, time, name],
            )?;
        }
        Some((_, _, true)) => return Ok(false),
        Some(_) => {
            let _ = tx.execute(
                "UPDATE Shelf SET LastModified=? WHERE Name=?",
                params![time, name],
            );
        }
    }
    let state: Option<bool> = tx
        .query_row(
            "SELECT lower(CAST(coalesce(_IsDeleted,'false') AS TEXT)) IN ('true','1') FROM ShelfContent WHERE ShelfName=? AND ContentId=?",
            params![name, id],
            |r| r.get(0),
        )
        .optional()?;
    match state {
        None => {
            tx.execute("INSERT INTO ShelfContent(ShelfName,ContentId,DateModified,_IsDeleted,_IsSynced) VALUES(?1,?2,?3,?4,?4)",params![name,id,time,f])?;
        }
        Some(true) => {
            tx.execute(
                "UPDATE ShelfContent SET _IsDeleted=?, DateModified=? WHERE ShelfName=? AND ContentId=?",
                params![f, time, name, id],
            )?;
        }
        Some(false) => (),
    }
    Ok(true)
}

pub fn edit(
    volume: &Path,
    profile: &Profile,
    slot: Storage,
    path: &str,
    name: &str,
    action: Action,
) -> Result<usize> {
    edit_for_library(volume, profile, slot, path, name, action, None)
}

pub fn edit_for_library(
    volume: &Path,
    profile: &Profile,
    slot: Storage,
    path: &str,
    name: &str,
    action: Action,
    library: Option<&Path>,
) -> Result<usize> {
    if !profile.kobo() {
        return Err("Select a Kobo reader".into());
    }
    let volume = volume.canonicalize()?;
    let rel = Path::new(path);
    if !rel
        .components()
        .all(|c| matches!(c,Component::Normal(n) if !n.to_string_lossy().starts_with('.')))
        || path.starts_with("koboExtStorage/")
        || path.contains('\\')
        || !volume
            .join(rel)
            .canonicalize()
            .is_ok_and(|p| p.starts_with(&volume) && p.is_file())
    {
        return Err(
            "Select a sideloaded book on the reader. Store titles and system files are protected."
                .into(),
        );
    }
    let main = if slot == Storage::Main {
        volume.clone()
    } else {
        profile
            .main_storage
            .as_ref()
            .ok_or("Select the main reader volume containing KoboReader.sqlite")?
            .canonicalize()?
    };
    let dbpath = main.join(".kobo/KoboReader.sqlite").canonicalize()?;
    if !dbpath.starts_with(&main) {
        return Err("Kobo database is outside the selected main storage".into());
    }
    let legacy = profile.config == "KOBO";
    let prefs = folder::config_file(&format!("device_drivers_{}.py.json", profile.config))?;
    let (set, create) = if matches!(action, Action::Configured) {
        configured(&volume, &main, profile, slot, path, &prefs, library)?
    } else {
        check_name(name.trim())?;
        (
            [name.trim().to_owned()].into(),
            matches!(action, Action::CreateAndAdd),
        )
    };
    if set.is_empty() {
        return Ok(0);
    }
    let mut db = crate::folder::open_sqlite(&dbpath, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let ver: i64 = tx
        .query_row("SELECT version FROM dbversion LIMIT 1", [], |r| r.get(0))
        .map_err(|_| "Kobo firmware database version is unavailable")?;
    let max = if legacy { 170 } else { 222 };
    let allow_newer = allows_newer_firmware(&prefs, legacy);
    if ver < 53 || (!allow_newer && ver > max) {
        return Err(
            format!("Unsupported Kobo shelf database version {ver} (expected 53–{max})").into(),
        );
    }
    for (table, fields) in [
        ("content", &["ContentID", "BookID"][..]),
        (
            "ShelfContent",
            &[
                "ShelfName",
                "ContentID",
                "DateModified",
                "_IsDeleted",
                "_IsSynced",
            ],
        ),
        (
            "Shelf",
            &[
                "CreationDate",
                "InternalName",
                "LastModified",
                "Name",
                "_IsDeleted",
                "_IsVisible",
                "_IsSynced",
            ],
        ),
    ] {
        for field in fields {
            if !contains_column(&tx, table, field)? {
                return Err(
                    format!("Unsupported Kobo shelf schema: missing {table}.{field}").into(),
                );
            }
        }
    }
    if ver >= 64
        && !(contains_column(&tx, "Shelf", "Type")? && contains_column(&tx, "Shelf", "Id")?)
    {
        return Err("Unsupported Kobo shelf schema: Shelf.Id or Shelf.Type is missing".into());
    }
    let prefix = if slot == Storage::Main {
        "/mnt/onboard/"
    } else {
        "/mnt/sd/"
    };
    let raw = format!("{prefix}{path}");
    let url = format!("file://{raw}");
    let mut find =
        "SELECT ContentID FROM content WHERE BookID IS NULL AND ContentID IN (?,?)".to_owned();
    if contains_column(&tx, "content", "Accessibility")? {
        find.push_str(" AND Accessibility=-1");
    }
    if contains_column(&tx, "content", "IsDownloaded")? {
        find.push_str(" AND IsDownloaded IN ('true',1)");
    }
    let id:String=tx.query_row(&find,params![url,raw],|r|r.get(0)).optional()?.ok_or("Kobo has no indexed, downloaded sideloaded book at this path. Eject and reconnect after transferring a new book.")?;
    let (f, t) = if ver >= 188 && crate::kobo_covers::is_tolino(profile.usb_product, Some(&main)) {
        (Sql::Integer(0), Sql::Integer(1))
    } else {
        (Sql::Text("false".into()), Sql::Text("true".into()))
    };
    let time = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let op = if matches!(action, Action::Remove) {
        Action::Remove
    } else if create {
        Action::CreateAndAdd
    } else {
        Action::Add
    };
    let options = ShelfValues {
        version: ver,
        f,
        t,
        time,
    };
    let mut count = 0;
    for shelf in set {
        let ok = apply(&tx, &id, &shelf, op, &options)?;
        if !ok && !matches!(action, Action::Configured | Action::Remove) {
            return Err(
                "That Kobo shelf does not exist. Use Create and add to make a new shelf.".into(),
            );
        }
        count += usize::from(ok);
    }
    tx.commit()?;
    Ok(count)
}

fn is_firmware_shelf(
    tx: &Transaction<'_>,
    name: &str,
    has_internal: bool,
    has_type: bool,
) -> Result<bool> {
    if protected(name) {
        return Ok(true);
    }
    if !has_internal && !has_type {
        return Ok(false);
    }
    let sql = match (has_internal, has_type) {
        (true, true) => "SELECT coalesce(InternalName, ''), Type FROM Shelf WHERE Name = ?",
        (true, false) => "SELECT coalesce(InternalName, ''), NULL FROM Shelf WHERE Name = ?",
        (false, true) => "SELECT '', Type FROM Shelf WHERE Name = ?",
        (false, false) => unreachable!(),
    };
    let row: Option<(String, Option<String>)> = tx
        .query_row(sql, [name], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(row.is_some_and(|(internal, typ)| {
        protected(&internal)
            || typ
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case("SystemTag"))
    }))
}

/// Reconcile Kobo bookshelves for all matched books on a connected Kobo reader.
pub fn sync_all(root: &Path, library: &Path, books: &[DeviceBook]) -> Result<usize> {
    sync_all_for_product(root, 0, library, books)
}

pub(crate) fn sync_all_for_product(
    root: &Path,
    usb_product: u16,
    library: &Path,
    books: &[DeviceBook],
) -> Result<usize> {
    sync_all_for_device(root, usb_product, library, books, "KOBOTOUCH")
}

pub fn sync_all_for_device(
    root: &Path,
    usb_product: u16,
    library: &Path,
    books: &[DeviceBook],
    device: &str,
) -> Result<usize> {
    sync_all_for_device_storage(root, usb_product, library, books, device, None)
}

pub(crate) fn sync_all_for_device_storage(
    root: &Path,
    usb_product: u16,
    library: &Path,
    books: &[DeviceBook],
    device: &str,
    storage: Option<Storage>,
) -> Result<usize> {
    let root = root.canonicalize()?;
    let dbpath = root.join(".kobo/KoboReader.sqlite");
    match fs::symlink_metadata(&dbpath) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err("Refusing to follow symlink for KoboReader.sqlite".into());
        }
        Ok(meta) if !meta.file_type().is_file() => return Ok(0),
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e.into()),
    }
    let dbpath = folder::verify_no_symlinks_within(&root, &dbpath)?;
    let legacy = device == "KOBO";
    let config_name = if legacy {
        "device_drivers_KOBO.py.json"
    } else {
        "device_drivers_KOBOTOUCH.py.json"
    };
    let prefs = folder::config_file(config_name)?;
    if prefs.is_null() || !prefs["manage_collections"].as_bool().unwrap_or(true) {
        return Ok(0);
    }
    let use_columns = prefs["use_collections_columns"].as_bool().unwrap_or(true);
    let use_template = prefs["use_collections_template"].as_bool().unwrap_or(false);
    let columns_empty = collection_columns(&prefs, legacy).trim().is_empty();
    let template_empty = prefs["collections_template"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .is_empty();
    if (!use_columns || columns_empty) && (!use_template || template_empty) {
        return Ok(0);
    }
    let global = folder::config_file("global.py.json").unwrap_or(Value::Null);
    let remove_stale = global["manage_device_metadata"].as_str() == Some("on_connect");
    let create = prefs["create_collections"].as_bool().unwrap_or(false);
    let delete_empty = prefs["delete_empty_bookshelves"].as_bool().unwrap_or(false);
    let exclude = parse_ignore_names(&prefs);

    let mut db = crate::folder::open_sqlite(&dbpath, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let lib_db = crate::folder::open_sqlite(
        &library.join("metadata.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let stored = bindery_catalogue::template::Stored::read(&lib_db)?;

    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let ver: i64 = tx
        .query_row("SELECT version FROM dbversion LIMIT 1", [], |r| r.get(0))
        .unwrap_or(0);
    let max = if legacy { 170 } else { 222 };
    let allow_newer = allows_newer_firmware(&prefs, legacy);
    if ver < 53
        || (!allow_newer && ver > max)
        || !table_exists(&tx, "content")?
        || !table_exists(&tx, "Shelf")?
        || !table_exists(&tx, "ShelfContent")?
    {
        return Ok(0);
    }
    let has_internal = contains_column(&tx, "Shelf", "InternalName")?;
    let has_type = contains_column(&tx, "Shelf", "Type")?;
    let (f, t) = if ver >= 188 && crate::kobo_covers::is_tolino(usb_product, Some(&root)) {
        (Sql::Integer(0), Sql::Integer(1))
    } else {
        (Sql::Text("false".into()), Sql::Text("true".into()))
    };
    let time = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let options = ShelfValues {
        version: ver,
        f,
        t,
        time,
    };
    let add_op = if create {
        Action::CreateAndAdd
    } else {
        Action::Add
    };
    let mut changes = 0usize;

    for book in books {
        if book.kobo.as_ref().is_some_and(|k| !k.allows_shelves) {
            continue;
        }
        let Some((_, meta)) = kobo_metadata::resolve_library_book(&lib_db, library, book)? else {
            continue;
        };
        let Some(content_id) = kobo_metadata::find_content_id(&tx, book, storage)? else {
            continue;
        };
        let desired = shelves_for_book(&prefs, legacy, &meta, Some(&stored), &exclude, false)?;
        let mut current: BTreeSet<String> = {
            let mut stmt = tx.prepare(
                "SELECT ShelfName FROM ShelfContent \
                 WHERE ContentId = ? AND lower(CAST(COALESCE(_IsDeleted, 'false') AS TEXT)) IN ('false', '0') \
                   AND ShelfName IS NOT NULL",
            )?;
            let rows = stmt.query_map([&content_id], |r| r.get::<_, String>(0))?;
            rows.collect::<std::result::Result<_, _>>()?
        };

        for shelf in &desired {
            if !current.contains(shelf)
                && !shelf.chars().any(char::is_control)
                && !is_firmware_shelf(&tx, shelf, has_internal, has_type)?
                && apply(&tx, &content_id, shelf, add_op, &options)?
            {
                changes += 1;
            }
            current.remove(shelf);
        }

        if remove_stale {
            for stale in current {
                if stale.trim().is_empty()
                    || stale.chars().any(char::is_control)
                    || exclude.iter().any(|e| e.eq_ignore_ascii_case(&stale))
                    || is_firmware_shelf(&tx, &stale, has_internal, has_type)?
                {
                    continue;
                }
                if apply(&tx, &content_id, &stale, Action::Remove, &options)? {
                    changes += 1;
                }
            }
        }
    }

    if delete_empty {
        changes += delete_empty_bookshelves(&tx, &exclude)?;
    }

    tx.commit()?;
    Ok(changes)
}
