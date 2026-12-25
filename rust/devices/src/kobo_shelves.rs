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
    matches!(name, "Im_Reading" | "Read" | "Closed")
        || matches!(
            name.to_ascii_lowercase().as_str(),
            "shortlist"
                | "wishlist"
                | "expired"
                | "preview"
                | "recommendation"
                | "archived"
                | "deleted"
                | "overdrive"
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

fn reading_status(name: &str) -> Option<i64> {
    match name {
        "Im_Reading" => Some(1),
        "Read" => Some(2),
        "Closed" => Some(3),
        _ => None,
    }
}

#[derive(Default)]
struct CollectionTargets {
    shelves: BTreeSet<String>,
    status: Option<i64>,
}

fn shelves_for_book(
    prefs: &Value,
    legacy: bool,
    book_meta: &Value,
    stored: Option<&bindery_catalogue::template::Stored>,
    exclude: &BTreeSet<String>,
    strict_columns: bool,
) -> Result<CollectionTargets> {
    let use_columns = prefs["use_collections_columns"].as_bool().unwrap_or(true);
    let use_template = prefs["use_collections_template"].as_bool().unwrap_or(false);
    let mut selected = CollectionTargets::default();
    let mut add = |value: &str| {
        let value = value.trim_matches([' ', ',']);
        if value.is_empty() || exclude.iter().any(|e| e.eq_ignore_ascii_case(value)) {
            return;
        }
        if let Some(status) = reading_status(value) {
            selected.status = Some(status);
        } else if !protected(value) {
            selected.shelves.insert(value.to_owned());
        }
    };
    if use_columns {
        let columns = collection_columns(prefs, legacy).to_lowercase();
        for field in columns.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let custom = &book_meta["user_metadata"][field];
            let val = if let Some(v) = book_meta.get(field) {
                v
            } else if field.starts_with('#') {
                &custom["#value#"]
            } else if strict_columns {
                return Err(format!("No cached collection column named {field}").into());
            } else {
                continue;
            };
            if let Some(b) = val.as_bool() {
                add(if b { "Yes" } else { "No" });
                continue;
            }
            if let Some(number) = val.as_f64() {
                if field == "rating" {
                    if number != 0.0 {
                        add(&format!("{number:.1}"));
                    }
                } else if custom["datatype"] == "rating" {
                    if number != 0.0 {
                        add(&format!("{:.1}", number / 2.0));
                    }
                } else if let Some(i) = val.as_i64() {
                    add(&i.to_string());
                } else if let Some(u) = val.as_u64() {
                    add(&u.to_string());
                } else if number.is_finite() {
                    add(&number.to_string());
                }
                continue;
            }
            let tags = field == "tags" || custom["datatype"] == "text";
            let composite_delim = crate::collections::composite_delimiter(custom);
            let values = val
                .as_array()
                .map_or(std::slice::from_ref(val), Vec::as_slice);
            for value in values.iter().filter_map(Value::as_str) {
                if let Some(delim) = composite_delim {
                    for part in value.split(delim) {
                        add(part);
                    }
                    continue;
                }
                if tags && value.starts_with('[') && value.ends_with(']') {
                    continue;
                }
                add(value);
            }
        }
    }
    if use_template
        && let Some(template) = prefs["collections_template"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
    {
        let rendered = kobo_metadata::render_template(template, book_meta, stored)?;
        for value in rendered.split(":@:") {
            add(value);
        }
    }
    Ok(selected)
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

    let cached_entry: Option<Value> = crate::folder::metadata_cache_for(root, profile)?
        .into_iter()
        .find(|v| v["lpath"] == path);

    let (book_meta, strict_columns) = if let Some(mut b) = cached_entry {
        if let Some(rating) = b["rating"].as_f64().filter(|r| r.is_finite()) {
            b["rating"] = serde_json::json!(rating / 2.0);
        }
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
        if let Ok(reader) = crate::kobo_db::read(main) {
            let kobo_db = &reader.db;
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
                    dev_book.authors = bindery_formats::split_authors(&a);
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
    Ok((selected.shelves, prefs["create_collections"] == true))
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
    let has_internal = contains_column(conn, "Shelf", "InternalName")?;
    let has_activity = table_exists(conn, "Activity")?
        && contains_column(conn, "Activity", "Type")?
        && contains_column(conn, "Activity", "Id")?;

    let sql = format!(
        "SELECT s.Name, {}, {}, lower(CAST(COALESCE(s._IsSynced, 'false') AS TEXT)), typeof(s._IsDeleted) \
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
    );

    let mut stmt = conn.prepare(&sql)?;
    let candidates: Vec<(String, String, Option<String>, String, String)> = stmt
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<std::result::Result<_, _>>()?;
    drop(stmt);

    let time = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let mut removed = 0usize;
    for (name, internal, typ, synced, deleted_type) in candidates {
        if protected(&name)
            || is_protected_shelf(&internal, typ.as_deref())
            || ignore_names.iter().any(|ignored| {
                ignored.eq_ignore_ascii_case(&name) || ignored.eq_ignore_ascii_case(&internal)
            })
        {
            continue;
        }
        let is_synced = matches!(synced.as_str(), "true" | "1");
        if is_synced {
            let is_int = deleted_type.eq_ignore_ascii_case("integer")
                || (deleted_type.eq_ignore_ascii_case("null")
                    && conn
                        .query_row("SELECT version FROM dbversion LIMIT 1", [], |r| {
                            r.get::<_, i64>(0)
                        })
                        .ok()
                        .is_some_and(|v| v >= 188));
            let deleted_val = if is_int {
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
        removed += 1;
    }
    if has_activity {
        // Nickel keys shelf tiles by name, including tiles left by earlier deletions.
        conn.execute(
            "DELETE FROM Activity WHERE Type = 'Shelf' AND NOT EXISTS (
                SELECT 1 FROM Shelf WHERE Shelf.Name = Activity.Id
                AND lower(CAST(COALESCE(Shelf._IsDeleted, 'false') AS TEXT)) IN ('false', '0')
            )",
            [],
        )?;
    }
    Ok(removed)
}

fn is_protected_shelf(internal: &str, typ: Option<&str>) -> bool {
    protected(internal) || typ.is_some_and(|t| t.eq_ignore_ascii_case("SystemTag"))
}

struct ShelfValues {
    version: i64,
    f: Sql,
    t: Sql,
    time: String,
}

impl ShelfValues {
    fn for_device(version: i64, usb_product: u16, main: &Path) -> Self {
        let (f, t) = if version >= 188 && crate::kobo_covers::is_tolino(usb_product, Some(main)) {
            (Sql::Integer(0), Sql::Integer(1))
        } else {
            (Sql::Text("false".into()), Sql::Text("true".into()))
        };
        Self {
            version,
            f,
            t,
            time: chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        }
    }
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
    if row
        .as_ref()
        .is_some_and(|(internal, typ, _)| is_protected_shelf(internal, typ.as_deref()))
    {
        return Err("The selected shelf is managed by the reader firmware".into());
    }
    if matches!(action, Action::Remove) {
        if row.is_none() {
            return Ok(false);
        }
        let synced: Option<bool> = tx
            .query_row(
                "SELECT lower(CAST(coalesce(_IsSynced,'false') AS TEXT)) IN ('true','1') FROM ShelfContent WHERE ContentId=? AND ShelfName=? AND lower(CAST(coalesce(_IsDeleted,'false') AS TEXT)) IN ('false','0')",
                params![id, name],
                |r| r.get(0),
            )
            .optional()?;
        let changed = match synced {
            None => false,
            Some(true) => {
                tx.execute(
                    "UPDATE ShelfContent SET _IsDeleted=?, DateModified=? WHERE ContentId=? AND ShelfName=? AND lower(CAST(coalesce(_IsDeleted,'false') AS TEXT)) IN ('false','0')",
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
    // NULL memberships are invisible to calibre. Repair them on an explicit add.
    let state: Option<bool> = tx
        .query_row(
            "SELECT lower(CAST(coalesce(_IsDeleted,'true') AS TEXT)) IN ('true','1') FROM ShelfContent WHERE ShelfName=? AND ContentId=?",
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
        || !folder::verify_no_symlinks_within(&volume, &volume.join(rel)).is_ok_and(|p| p.is_file())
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
    let mut db = crate::kobo_db::write(&main)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let ver: i64 = tx
        .query_row("SELECT version FROM dbversion LIMIT 1", [], |r| r.get(0))
        .map_err(|_| "Kobo firmware database version is unavailable")?;
    let fw = crate::kobo_catalogue::firmware(&main);
    if ver < 53 {
        return Err(format!("Kobo database version {ver} does not support bookshelves").into());
    }
    crate::kobo_catalogue::check_database(ver, &fw, &prefs, legacy)?;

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
        find.push_str(" AND lower(CAST(IsDownloaded AS TEXT)) IN ('true','1')");
    }
    let id:String=tx.query_row(&find,params![url,raw],|r|r.get(0)).optional()?.ok_or("Kobo has no indexed, downloaded sideloaded book at this path. Eject and reconnect after transferring a new book.")?;
    let options = ShelfValues::for_device(ver, profile.usb_product, &main);
    let op = if matches!(action, Action::Remove) {
        Action::Remove
    } else if create {
        Action::CreateAndAdd
    } else {
        Action::Add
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
    Ok(row.is_some_and(|(internal, typ)| is_protected_shelf(&internal, typ.as_deref())))
}

/// Reconcile Kobo bookshelves for all matched books on a connected Kobo reader.
pub fn sync_all(root: &Path, library: &Path, books: &[DeviceBook]) -> Result<usize> {
    sync_all_for_device(root, 0, library, books, "KOBOTOUCH", None)
}

pub fn sync_all_for_device(
    root: &Path,
    usb_product: u16,
    library: &Path,
    books: &[DeviceBook],
    device: &str,
    storage: Option<Storage>,
) -> Result<usize> {
    let result = sync(root, usb_product, library, books, device, storage, false);
    match &result {
        Ok(changed) => crate::diag::record(
            "kobo",
            "shelves_sync_ok",
            format_args!(
                "driver={device} storage={storage:?} books={} changed={changed}",
                books.len(),
            ),
        ),
        Err(err) => crate::diag::record(
            "kobo",
            "shelves_sync_err",
            format_args!(
                "driver={device} storage={storage:?} err={}",
                crate::diag::quote(&err.to_string()),
            ),
        ),
    }
    result
}

// Nickel adds the content row only after eject. A successful transfer gives us
// its exact future ID. Never infer IDs for unmatched books on a normal scan.
pub(crate) fn after_send(
    main: &Path,
    profile: &Profile,
    library: &Path,
    book: &DeviceBook,
    storage: Storage,
) -> Result<usize> {
    sync(
        main,
        profile.usb_product,
        library,
        std::slice::from_ref(book),
        &profile.config,
        Some(storage),
        true,
    )
}

fn on_selected_storage(id: &str, storage: Option<Storage>) -> bool {
    let path = id.strip_prefix("file://").unwrap_or(id);
    match storage {
        Some(Storage::Main) => path.starts_with("/mnt/onboard/"),
        Some(Storage::CardA) => path.starts_with("/mnt/sd/"),
        Some(Storage::CardB) => false,
        None => path.starts_with("/mnt/onboard/") || path.starts_with("/mnt/sd/"),
    }
}

fn supports_status(db: &Connection) -> rusqlite::Result<bool> {
    Ok(contains_column(db, "content", "ReadStatus")?
        && contains_column(db, "content", "FirstTimeReading")?
        && contains_column(db, "content", "DateLastRead")?)
}

fn set_status(db: &Connection, id: &str, status: i64) -> rusqlite::Result<usize> {
    let first = if status == 0 { "true" } else { "false" };
    db.execute(
        "UPDATE content SET ReadStatus=?1, FirstTimeReading=?2,
         DateLastRead=CASE WHEN ?1<>0 THEN coalesce(DateLastRead,CURRENT_TIMESTAMP) ELSE DateLastRead END
         WHERE BookID IS NULL AND ContentID=?3 AND (ReadStatus IS NOT ?1 OR FirstTimeReading IS NOT ?2
         OR (?1<>0 AND DateLastRead IS NULL))", params![status,first,id])
}

// The original Kobo stores these four tag-derived collections on content
// itself, including on firmware without Shelf or ShelfContent tables.
fn legacy_status(db: &Connection, id: &str, tags: &Value, favourites: bool) -> Result<usize> {
    let mut status = 0;
    let mut shortlist = -1;
    for tag in tags
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if tag == "Shortlist" {
            shortlist = 1;
        } else if let Some(value) = reading_status(tag) {
            status = value;
        }
    }
    let mut changed = set_status(db, id, status)?;
    if favourites {
        changed += db.execute(
            "UPDATE content SET FavouritesIndex=?1 WHERE BookID IS NULL
            AND ContentID=?2 AND FavouritesIndex IS NOT ?1",
            params![shortlist, id],
        )?;
    }
    Ok(usize::from(changed != 0))
}

fn sync(
    root: &Path,
    usb_product: u16,
    library: &Path,
    books: &[DeviceBook],
    device: &str,
    storage: Option<Storage>,
    sending: bool,
) -> Result<usize> {
    let root = root.canonicalize()?;
    if !crate::kobo_db::present(&root)? {
        return Ok(0);
    }
    let legacy = device == "KOBO";
    let config_name = if legacy {
        "device_drivers_KOBO.py.json"
    } else {
        "device_drivers_KOBOTOUCH.py.json"
    };
    let prefs = folder::config_file(config_name)?;
    if (!legacy && prefs.is_null()) || !prefs["manage_collections"].as_bool().unwrap_or(true) {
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
    let configured_shelves = (use_columns && !columns_empty) || (use_template && !template_empty);
    if !legacy && !configured_shelves {
        return Ok(0);
    }
    let global = folder::config_file("global.py.json").unwrap_or(Value::Null);
    let mode = global["manage_device_metadata"].as_str();
    let automatic = matches!(mode, Some("on_send" | "on_connect"));
    // Match calibre: newly sent books are always added to configured shelves even in
    // manual mode; on_send replaces the sent book's shelves and prunes empty ones;
    // explicit sync_all runs when configured, pruning stale shelves in on_connect mode.
    if prefs.is_null() && !automatic {
        return Ok(0);
    }
    let remove_stale = if sending {
        automatic
    } else {
        mode == Some("on_connect")
    };
    let create = prefs["create_collections"].as_bool().unwrap_or(false);
    let delete_empty = prefs["delete_empty_collections"]
        .as_bool()
        .or_else(|| prefs["delete_empty_bookshelves"].as_bool())
        .unwrap_or(false);
    let exclude = parse_ignore_names(&prefs);

    let mut db = crate::kobo_db::write(&root)?;
    let lib_db = crate::folder::open_sqlite(
        &library.join("metadata.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;

    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let ver: i64 = tx
        .query_row("SELECT version FROM dbversion LIMIT 1", [], |r| r.get(0))
        .unwrap_or(0);
    let fw = crate::kobo_catalogue::firmware(&root);
    let supported =
        ver >= 53 && crate::kobo_catalogue::check_database(ver, &fw, &prefs, legacy).is_ok();
    if !(supported || crate::kobo_catalogue::pre_shelf(legacy, ver))
        || !table_exists(&tx, "content")?
    {
        return Ok(0);
    }
    let mut changes = 0;
    let sync_status = automatic && supports_status(&tx)?;
    if legacy && sync_status {
        let favourites = ver >= 14 && contains_column(&tx, "content", "FavouritesIndex")?;
        // Scope resets to matched books on this storage. Unmatched reading history
        // can belong to another library or a purchased title.
        for book in books {
            let Some(id) = kobo_metadata::find_content_id(&tx, book, storage)? else {
                continue;
            };
            if !on_selected_storage(&id, storage) {
                continue;
            }
            if let Some((_, meta)) = kobo_metadata::resolve_library_book(&lib_db, library, book)? {
                changes += legacy_status(&tx, &id, &meta["tags"], favourites)?;
            }
        }
    }
    if !supported
        || !configured_shelves
        || !table_exists(&tx, "Shelf")?
        || !table_exists(&tx, "ShelfContent")?
    {
        tx.commit()?;
        return Ok(changes);
    }
    let stored = bindery_catalogue::template::Stored::read(&lib_db)?;
    let has_internal = contains_column(&tx, "Shelf", "InternalName")?;
    let has_type = contains_column(&tx, "Shelf", "Type")?;
    let options = ShelfValues::for_device(ver, usb_product, &root);
    let add_op = if create {
        Action::CreateAndAdd
    } else {
        Action::Add
    };

    for book in books {
        if book.kobo.as_ref().is_some_and(|k| !k.allows_shelves) {
            continue;
        }
        let Some((_, meta)) = kobo_metadata::resolve_library_book(&lib_db, library, book)? else {
            continue;
        };
        let content_id = if sending {
            let volume = match storage {
                Some(Storage::Main) => "onboard",
                Some(Storage::CardA) => "sd",
                _ => continue,
            };
            format!("file:///mnt/{volume}/{}", book.path)
        } else if let Some(id) = kobo_metadata::find_content_id(&tx, book, storage)? {
            id
        } else {
            continue;
        };
        let targets = shelves_for_book(&prefs, legacy, &meta, Some(&stored), &exclude, false)?;
        // A Touch with shelves does not reset reading state when a tag disappears.
        if !legacy
            && sync_status
            && let Some(status) = targets.status
            && on_selected_storage(&content_id, storage)
        {
            changes += set_status(&tx, &content_id, status)?;
        }
        let desired = targets.shelves;
        let mut current: BTreeSet<String> = {
            let mut stmt = tx.prepare(
                "SELECT ShelfName FROM ShelfContent \
                 WHERE ContentId = ? AND lower(CAST(_IsDeleted AS TEXT)) IN ('false', '0') \
                   AND typeof(ShelfName)='text'",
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

    if automatic && delete_empty {
        changes += delete_empty_bookshelves(&tx, &exclude)?;
    }

    tx.commit()?;
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn adding_a_shelf_member_with_a_null_flag_makes_it_visible() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE Shelf(Name, InternalName, LastModified, _IsDeleted);
             CREATE TABLE ShelfContent(ShelfName, ContentId, DateModified, _IsDeleted);
             INSERT INTO Shelf VALUES ('Travel','Travel',NULL,'false');
             INSERT INTO ShelfContent VALUES ('Travel','book',NULL,NULL);",
        )
        .unwrap();
        let tx = db.transaction().unwrap();
        let options = ShelfValues {
            version: 53,
            f: Sql::Text("false".into()),
            t: Sql::Text("true".into()),
            time: "2026-01-01T00:00:00Z".into(),
        };
        assert!(apply(&tx, "book", "Travel", Action::Add, &options).unwrap());
        let active: i64 = tx
            .query_row(
                "SELECT count(*) FROM ShelfContent WHERE _IsDeleted IN ('false',0)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(active, 1);
    }

    #[test]
    fn empty_shelf_cleanup_matches_activity_by_name_and_removes_old_tiles() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE Shelf(Id TEXT PRIMARY KEY, Name TEXT, InternalName TEXT,
                 Type TEXT, LastModified TEXT, _IsDeleted BOOL, _IsSynced BOOL);
             CREATE TABLE ShelfContent(ShelfName TEXT, _IsDeleted BOOL);
             CREATE TABLE Activity(Id TEXT, Type TEXT);
             INSERT INTO Shelf(Id, Name, _IsDeleted, _IsSynced) VALUES
                 ('1','text','false','true'), ('2','int',0,1), ('3','deleted',1,1),
                 ('4','synced',0,1), ('5','unsynced','false','false');
             INSERT INTO ShelfContent VALUES ('text','false'), ('int',0),
                 ('synced','true'), ('unsynced',1);
             INSERT INTO Activity VALUES ('text','Shelf'), ('int','Shelf'), ('deleted','Shelf'),
                 ('synced','Shelf'), ('unsynced','Shelf'), ('gone','Shelf'), ('gone','Book');",
        )
        .unwrap();
        assert_eq!(delete_empty_bookshelves(&db, &BTreeSet::new()).unwrap(), 2);
        let tiles: Vec<String> = db
            .prepare("SELECT Type || ':' || Id FROM Activity ORDER BY Type, Id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(tiles, ["Book:gone", "Shelf:int", "Shelf:text"]);
    }

    #[test]
    fn touch_status_is_explicit_and_respects_ignored_collections() {
        let prefs = json!({"collections_columns":"tags","use_collections_template":true,"collections_template":"{series}"});
        let meta = json!({"tags":["Read","Fiction"], "series":"Closed"});
        let targets = |ignore: &[&str]| {
            shelves_for_book(
                &prefs,
                false,
                &meta,
                None,
                &ignore.iter().map(|s| s.to_string()).collect(),
                false,
            )
            .unwrap()
        };
        assert_eq!(targets(&[]).status, Some(3));
        assert_eq!(targets(&["closed"]).status, Some(2));
        assert_eq!(targets(&["Closed", "Read"]).status, None);
        assert_eq!(
            targets(&[]).shelves,
            BTreeSet::from(["Fiction".to_string()])
        );
    }

    #[test]
    fn unrated_books_do_not_create_zero_star_collections() {
        let prefs = json!({"collections_columns":"rating,#stars"});
        let meta =
            json!({"rating":0.0,"user_metadata":{"#stars":{"datatype":"rating","#value#":0}}});
        assert!(
            shelves_for_book(&prefs, false, &meta, None, &BTreeSet::new(), false)
                .unwrap()
                .shelves
                .is_empty()
        );

        let template_prefs = json!({
            "use_collections_template": true,
            "collections_template": "{rating}"
        });
        assert!(
            shelves_for_book(&template_prefs, false, &meta, None, &BTreeSet::new(), false)
                .unwrap()
                .shelves
                .is_empty()
        );
    }

    #[test]
    fn collections_preserve_commas_and_exclude_private_and_system_tags() {
        let prefs = json!({"collections_columns":"Tags,Rating,#stars,#private","use_collections_template":true,"collections_template":"Smith, Jane:@:Books"});
        let meta = json!({"tags":["Visible","[Private]","OverDrive","Archived","Deleted"],"rating":4,"user_metadata":{"#stars":{"datatype":"rating","#value#":7},"#private":{"datatype":"text","#value#":"[Hidden]"}}});
        let names = shelves_for_book(&prefs, false, &meta, None, &BTreeSet::new(), false).unwrap();
        assert_eq!(
            names.shelves,
            BTreeSet::from(["Visible", "Smith, Jane", "Books", "4.0", "3.5"].map(String::from))
        );
    }

    #[test]
    fn configured_normalizes_cached_ten_point_rating_to_five_star_scale() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let profile = crate::DRIVERS
            .iter()
            .find_map(|d| d.profile.as_ref().filter(|p| p.config == "KOBOTOUCH"))
            .unwrap();
        fs::write(
            root.join(&profile.cache),
            serde_json::to_vec(&json!([{
                "lpath": "Dune.epub",
                "title": "Dune",
                "authors": ["Frank Herbert"],
                "rating": 8.0,
                "tags": ["Sci-Fi"]
            }]))
            .unwrap(),
        )
        .unwrap();
        let prefs = json!({
            "manage_collections": true,
            "use_collections_columns": true,
            "collections_columns": "rating, tags",
            "use_collections_template": true,
            "collections_template": "{rating:rating_to_stars()}",
            "create_collections": true
        });
        let (shelves, create) = configured(
            &root,
            &root,
            profile,
            Storage::Main,
            "Dune.epub",
            &prefs,
            None,
        )
        .unwrap();
        assert!(create);
        assert_eq!(
            shelves,
            BTreeSet::from(["4.0", "Sci-Fi", "★★★★"].map(String::from))
        );
    }

    #[test]
    fn configured_resolves_uncached_kobo_book_with_escaped_ampersand_in_author() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Kobo");
        let lib = tmp.path().join("Library");
        fs::create_dir_all(root.join(".kobo")).unwrap();
        let root = root.canonicalize().unwrap();
        bindery_catalogue::create(&lib).unwrap();

        let src = tmp.path().join("style.txt");
        fs::write(&src, "Clear prose").unwrap();
        let id = bindery_catalogue::add(&lib, &src, &bindery_catalogue::Import::default()).unwrap();
        let mut fields = std::collections::BTreeMap::new();
        fields.insert("title".into(), "The Elements of Style".into());
        fields.insert("authors".into(), "Strunk && White".into());
        fields.insert("tags".into(), "Reference".into());
        bindery_catalogue::edit(&lib, id, &fields, None).unwrap();

        let db = Connection::open(root.join(".kobo/KoboReader.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE content (
                ContentID TEXT PRIMARY KEY,
                BookID TEXT,
                Title TEXT,
                Attribution TEXT
            );
            INSERT INTO content (ContentID, BookID, Title, Attribution)
            VALUES ('file:///mnt/onboard/Style.epub', NULL, 'The Elements of Style', 'Strunk && White');",
        )
        .unwrap();
        drop(db);

        let profile = crate::DRIVERS
            .iter()
            .find_map(|d| d.profile.as_ref().filter(|p| p.config == "KOBOTOUCH"))
            .unwrap();
        let prefs = json!({
            "manage_collections": true,
            "use_collections_columns": true,
            "collections_columns": "tags",
            "create_collections": true
        });
        let (shelves, create) = configured(
            &root,
            &root,
            profile,
            Storage::Main,
            "Style.epub",
            &prefs,
            Some(&lib),
        )
        .unwrap();
        assert!(create);
        assert_eq!(shelves, BTreeSet::from(["Reference".to_string()]));
    }

    #[cfg(unix)]
    #[test]
    fn edit_rejects_internal_symlink_book_path() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Kobo");
        fs::create_dir_all(root.join(".kobo")).unwrap();
        fs::write(root.join("real.epub"), b"epub").unwrap();
        std::os::unix::fs::symlink(root.join("real.epub"), root.join("link.epub")).unwrap();
        let profile = crate::DRIVERS
            .iter()
            .find_map(|d| d.profile.as_ref().filter(|p| p.config == "KOBOTOUCH"))
            .unwrap();
        assert!(
            edit(
                &root,
                profile,
                Storage::Main,
                "link.epub",
                "Favorites",
                Action::CreateAndAdd,
            )
            .is_err()
        );
    }

    #[test]
    fn edit_accepts_text_and_mixed_case_is_downloaded() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Kobo");
        fs::create_dir_all(root.join(".kobo")).unwrap();
        fs::write(root.join("One.epub"), b"epub").unwrap();
        fs::write(root.join("Two.epub"), b"epub").unwrap();
        let db = Connection::open(root.join(".kobo/KoboReader.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE dbversion (version INTEGER);
             INSERT INTO dbversion VALUES (175);
             CREATE TABLE content (ContentID TEXT, BookID TEXT, Accessibility INTEGER, IsDownloaded TEXT);
             CREATE TABLE Shelf (CreationDate TEXT, Id TEXT, InternalName TEXT, LastModified TEXT, Name TEXT, Type TEXT, _IsDeleted TEXT, _IsVisible TEXT, _IsSynced TEXT);
             CREATE TABLE ShelfContent (ShelfName TEXT, ContentId TEXT, DateModified TEXT, _IsDeleted TEXT, _IsSynced TEXT);
             INSERT INTO content VALUES
                 ('file:///mnt/onboard/One.epub', NULL, -1, '1'),
                 ('file:///mnt/onboard/Two.epub', NULL, -1, 'True');",
        )
        .unwrap();
        drop(db);
        let profile = crate::DRIVERS
            .iter()
            .find_map(|d| d.profile.as_ref().filter(|p| p.config == "KOBOTOUCH"))
            .unwrap();
        assert_eq!(
            edit(
                &root,
                profile,
                Storage::Main,
                "One.epub",
                "SciFi",
                Action::CreateAndAdd,
            )
            .unwrap(),
            1
        );
        assert_eq!(
            edit(
                &root,
                profile,
                Storage::Main,
                "Two.epub",
                "SciFi",
                Action::Add,
            )
            .unwrap(),
            1
        );
    }
}
