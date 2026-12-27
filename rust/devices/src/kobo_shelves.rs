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
    collections::{BTreeMap, BTreeSet},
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
    if let Some(cols) = prefs["collections_columns"].as_str() {
        return cols;
    }
    if legacy {
        return prefs["extra_customization"][0].as_str().unwrap_or("tags");
    }
    ""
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
    template_failed: bool,
}

fn shelves_for_book(
    prefs: &Value,
    legacy: bool,
    book_meta: &Value,
    stored: Option<&bindery_catalogue::template::Stored>,
    globals: Option<&BTreeMap<String, String>>,
    exclude: &BTreeSet<String>,
    strict_columns: bool,
) -> Result<CollectionTargets> {
    let use_columns =
        crate::kobo_catalogue::json_bool(&prefs["use_collections_columns"]).unwrap_or(true);
    let use_template =
        crate::kobo_catalogue::json_bool(&prefs["use_collections_template"]).unwrap_or(false);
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
        match kobo_metadata::render_template_with_globals(template, book_meta, stored, globals) {
            Ok(rendered) => {
                for value in rendered.split(":@:") {
                    add(value);
                }
            }
            Err(err) => {
                selected.template_failed = true;
                crate::diag::record(
                    "kobo",
                    "collections_template_err",
                    format_args!("err={}", crate::diag::quote(&err.to_string())),
                );
            }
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
    let use_columns =
        crate::kobo_catalogue::json_bool(&prefs["use_collections_columns"]).unwrap_or(true);
    let use_template =
        crate::kobo_catalogue::json_bool(&prefs["use_collections_template"]).unwrap_or(false);
    let manage = crate::kobo_catalogue::json_bool(&prefs["manage_collections"]).unwrap_or(true);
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

    let normalized_path = crate::normalize_lpath(path);
    let cached_entry: Option<Value> = crate::folder::metadata_cache_for(root, profile)?
        .into_iter()
        .find(|v| {
            v["lpath"]
                .as_str()
                .is_some_and(|lpath| crate::normalize_lpath(lpath) == normalized_path)
        });
    let (kobo_reader, ctx) = if crate::kobo_db::present(main)? {
        let (reader, ctx) = crate::kobo_db::open_read(main)?;
        (Some(reader), ctx)
    } else {
        (None, crate::kobo_db::Context::without_db(main))
    };
    let globals = kobo_metadata::template_globals(&ctx.version, ctx.db_version);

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
        if let Some(reader) = kobo_reader.as_ref() {
            let kobo_db = &reader.db;
            let prefix = if slot == Storage::Main {
                "/mnt/onboard/"
            } else {
                "/mnt/sd/"
            };
            let raw_id = format!("{prefix}{path}");
            let url_id = format!("file://{raw_id}");
            match kobo_db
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
                Ok(Some((title, attr))) => {
                    if let Some(t) = title.filter(|s| !s.trim().is_empty()) {
                        dev_book.title = t;
                    }
                    if let Some(a) = attr.filter(|s| !s.trim().is_empty()) {
                        dev_book.authors = bindery_formats::split_authors(&a);
                    }
                }
                Ok(None) => {}
                Err(e) if crate::kobo_db::is_corruption_error(&e) => {
                    return Err(crate::kobo_db::map_error(e).into());
                }
                Err(_) => {}
            }
        } else if let Ok(embedded) = bindery_formats::read_metadata(&root.join(path)) {
            if !embedded.title.trim().is_empty() {
                dev_book.title = embedded.title;
            }
            if !embedded.authors.is_empty() {
                dev_book.authors = embedded.authors;
            }
        }
        let Some((_, meta)) =
            kobo_metadata::resolve_library_book(lib_db, lib_dir, &dev_book, false)?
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
        Some(&globals),
        &exclude,
        strict_columns,
    )?;
    Ok((
        selected.shelves,
        crate::kobo_catalogue::json_bool(&prefs["create_collections"]).unwrap_or(false),
    ))
}

/// Remove or soft-delete empty Kobo bookshelves, preserving protected/system
/// shelves (`Shortlist`, `Wishlist`, `Type = 'SystemTag'`) and `ignore_names`.
pub(crate) fn delete_empty_bookshelves(
    conn: &Connection,
    ignore_names: &BTreeSet<String>,
    values: &ShelfValues,
) -> Result<usize> {
    if !table_exists(conn, "Shelf").map_err(crate::kobo_db::map_error)?
        || !table_exists(conn, "ShelfContent").map_err(crate::kobo_db::map_error)?
    {
        return Ok(0);
    }
    let has_type = contains_column(conn, "Shelf", "Type").map_err(crate::kobo_db::map_error)?;
    let has_internal =
        contains_column(conn, "Shelf", "InternalName").map_err(crate::kobo_db::map_error)?;
    let has_activity = table_exists(conn, "Activity").map_err(crate::kobo_db::map_error)?
        && contains_column(conn, "Activity", "Type").map_err(crate::kobo_db::map_error)?
        && contains_column(conn, "Activity", "Id").map_err(crate::kobo_db::map_error)?;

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

    let mut stmt = conn.prepare(&sql).map_err(crate::kobo_db::map_error)?;
    let candidates: Vec<(String, String, Option<String>, String, String)> = stmt
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .map_err(crate::kobo_db::map_error)?
        .collect::<std::result::Result<_, _>>()
        .map_err(crate::kobo_db::map_error)?;
    drop(stmt);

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
            let deleted_val = if deleted_type.eq_ignore_ascii_case("integer") {
                Sql::Integer(1)
            } else if deleted_type.eq_ignore_ascii_case("null") {
                values.t.clone()
            } else {
                Sql::Text("true".into())
            };
            conn.execute(
                "UPDATE Shelf SET _IsDeleted = ?, LastModified = ? WHERE Name = ?",
                params![deleted_val, values.time, name],
            )
            .map_err(crate::kobo_db::map_error)?;
        } else {
            conn.execute("DELETE FROM Shelf WHERE Name = ?", [&name])
                .map_err(crate::kobo_db::map_error)?;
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
        )
        .map_err(crate::kobo_db::map_error)?;
    }
    Ok(removed)
}

fn is_protected_shelf(internal: &str, typ: Option<&str>) -> bool {
    protected(internal) || typ.is_some_and(|t| t.eq_ignore_ascii_case("SystemTag"))
}

pub(crate) struct ShelfValues {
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
        [name],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(crate::kobo_db::map_error)?;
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
            .optional()
            .map_err(crate::kobo_db::map_error)?;
        let changed = match synced {
            None => false,
            Some(true) => {
                tx.execute(
                    "UPDATE ShelfContent SET _IsDeleted=?, DateModified=? WHERE ContentId=? AND ShelfName=? AND lower(CAST(coalesce(_IsDeleted,'false') AS TEXT)) IN ('false','0')",
                    params![t, time, id, name],
                )
                .map_err(crate::kobo_db::map_error)?
                    != 0
            }
            Some(false) => {
                tx.execute(
                    "DELETE FROM ShelfContent WHERE ContentId=? AND ShelfName=?",
                    params![id, name],
                )
                .map_err(crate::kobo_db::map_error)?
                    != 0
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
            tx.execute("INSERT INTO Shelf(CreationDate,InternalName,LastModified,Name,_IsDeleted,_IsVisible,_IsSynced) VALUES(?1,?2,?1,?2,?3,?4,?3)",params![time,name,f,t]).map_err(crate::kobo_db::map_error)?;
        }
        None => {
            let id_exists = tx
                .query_row("SELECT 1 FROM Shelf WHERE Id=?", [name], |_| Ok(()))
                .optional()
                .map_err(crate::kobo_db::map_error)?
                .is_some();
            let shelf_id = if id_exists {
                let mut candidate = uuid::Uuid::new_v4().to_string();
                while tx
                    .query_row("SELECT 1 FROM Shelf WHERE Id=?", [&candidate], |_| Ok(()))
                    .optional()
                    .map_err(crate::kobo_db::map_error)?
                    .is_some()
                {
                    candidate = uuid::Uuid::new_v4().to_string();
                }
                candidate
            } else {
                name.to_owned()
            };
            tx.execute(
                "INSERT INTO Shelf(CreationDate,InternalName,LastModified,Name,_IsDeleted,_IsVisible,_IsSynced,Id,Type) VALUES(?1,?2,?1,?2,?3,?4,?3,?5,'UserTag')",
                params![time, name, f, t, shelf_id],
            )
            .map_err(crate::kobo_db::map_error)?;
        }
        Some((_, _, true)) if allow_create => {
            tx.execute(
                "UPDATE Shelf SET _IsDeleted=?, LastModified=? WHERE Name=?",
                params![f, time, name],
            )
            .map_err(crate::kobo_db::map_error)?;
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
        .optional()
        .map_err(crate::kobo_db::map_error)?;
    match state {
        None => {
            tx.execute("INSERT INTO ShelfContent(ShelfName,ContentId,DateModified,_IsDeleted,_IsSynced) VALUES(?1,?2,?3,?4,?4)",params![name,id,time,f]).map_err(crate::kobo_db::map_error)?;
        }
        Some(true) => {
            tx.execute(
                "UPDATE ShelfContent SET _IsDeleted=?, DateModified=? WHERE ShelfName=? AND ContentId=?",
                params![f, time, name, id],
            )
            .map_err(crate::kobo_db::map_error)?;
        }
        Some(false) => (),
    }
    Ok(true)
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
    let (tx, ctx) = crate::kobo_db::begin_write(&mut db, &main)?;
    let ver = ctx.db_version;
    if ver < 53 {
        return Err(format!("Kobo database version {ver} does not support bookshelves").into());
    }
    ctx.check(&prefs, legacy)?;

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
            if !contains_column(&tx, table, field).map_err(crate::kobo_db::map_error)? {
                return Err(
                    format!("Unsupported Kobo shelf schema: missing {table}.{field}").into(),
                );
            }
        }
    }
    if ver >= 64
        && !(contains_column(&tx, "Shelf", "Type").map_err(crate::kobo_db::map_error)?
            && contains_column(&tx, "Shelf", "Id").map_err(crate::kobo_db::map_error)?)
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
    if contains_column(&tx, "content", "Accessibility").map_err(crate::kobo_db::map_error)? {
        find.push_str(" AND Accessibility=-1");
    }
    if contains_column(&tx, "content", "IsDownloaded").map_err(crate::kobo_db::map_error)? {
        find.push_str(" AND lower(CAST(IsDownloaded AS TEXT)) IN ('true','1')");
    }
    let id: String = tx
        .query_row(&find, params![url, raw], |r| r.get(0))
        .optional()
        .map_err(crate::kobo_db::map_error)?
        .ok_or("Kobo has no indexed, downloaded sideloaded book at this path. Eject and reconnect after transferring a new book.")?;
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
    tx.commit().map_err(crate::kobo_db::map_error)?;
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
        .optional()
        .map_err(crate::kobo_db::map_error)?;
    Ok(row.is_some_and(|(internal, typ)| is_protected_shelf(&internal, typ.as_deref())))
}

/// Reconcile Kobo bookshelves for all matched books on a connected Kobo reader.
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
    let mut changed = set_status(db, id, status).map_err(crate::kobo_db::map_error)?;
    if favourites {
        changed += db
            .execute(
                "UPDATE content SET FavouritesIndex=?1 WHERE BookID IS NULL
            AND ContentID=?2 AND FavouritesIndex IS NOT ?1",
                params![shortlist, id],
            )
            .map_err(crate::kobo_db::map_error)?;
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
    if (!legacy && prefs.is_null())
        || !crate::kobo_catalogue::json_bool(&prefs["manage_collections"]).unwrap_or(true)
    {
        return Ok(0);
    }
    let use_columns =
        crate::kobo_catalogue::json_bool(&prefs["use_collections_columns"]).unwrap_or(true);
    let use_template =
        crate::kobo_catalogue::json_bool(&prefs["use_collections_template"]).unwrap_or(false);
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
    // explicit sync_all_for_device runs when configured, pruning stale shelves in on_connect mode.
    if prefs.is_null() && !automatic {
        return Ok(0);
    }
    let remove_stale = if sending {
        automatic
    } else {
        mode == Some("on_connect")
    };
    let create = crate::kobo_catalogue::json_bool(&prefs["create_collections"]).unwrap_or(false);
    let delete_empty = crate::kobo_catalogue::json_bool(&prefs["delete_empty_collections"])
        .or_else(|| crate::kobo_catalogue::json_bool(&prefs["delete_empty_bookshelves"]))
        .unwrap_or(false);
    let exclude = parse_ignore_names(&prefs);

    let mut db = crate::kobo_db::write(&root)?;
    let lib_db = crate::folder::open_sqlite(
        &library.join("metadata.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;

    let (tx, ctx) = crate::kobo_db::begin_write(&mut db, &root)?;
    let ver = ctx.db_version;
    let supported = ctx.supports_touch_writes(&prefs, legacy);
    if !(supported || crate::kobo_catalogue::pre_shelf(legacy, ver))
        || !table_exists(&tx, "content").map_err(crate::kobo_db::map_error)?
    {
        return Ok(0);
    }
    let allow_app_id = kobo_metadata::allow_application_id(&root, &lib_db);
    let globals = kobo_metadata::template_globals(&ctx.version, ver);
    let mut changes = 0;
    let sync_status = automatic && supports_status(&tx).map_err(crate::kobo_db::map_error)?;
    if legacy && sync_status {
        let favourites = ver >= 14
            && contains_column(&tx, "content", "FavouritesIndex")
                .map_err(crate::kobo_db::map_error)?;
        // Scope resets to matched books on this storage. Unmatched reading history
        // can belong to another library or a purchased title.
        for book in books {
            let Some(id) = kobo_metadata::find_content_id(&tx, book, storage)
                .map_err(crate::kobo_db::map_error)?
            else {
                continue;
            };
            if !on_selected_storage(&id, storage) {
                continue;
            }
            if let Some((_, meta)) =
                kobo_metadata::resolve_library_book(&lib_db, library, book, allow_app_id)?
            {
                changes += legacy_status(&tx, &id, &meta["tags"], favourites)?;
            }
        }
    }
    if !supported
        || !configured_shelves
        || !table_exists(&tx, "Shelf").map_err(crate::kobo_db::map_error)?
        || !table_exists(&tx, "ShelfContent").map_err(crate::kobo_db::map_error)?
    {
        tx.commit().map_err(crate::kobo_db::map_error)?;
        return Ok(changes);
    }
    let stored = bindery_catalogue::template::Stored::read(&lib_db)?;
    let has_internal =
        contains_column(&tx, "Shelf", "InternalName").map_err(crate::kobo_db::map_error)?;
    let has_type = contains_column(&tx, "Shelf", "Type").map_err(crate::kobo_db::map_error)?;
    let options = ShelfValues::for_device(ver, usb_product, &root);
    let add_op = if create {
        Action::CreateAndAdd
    } else {
        Action::Add
    };
    let mut any_template_failed = false;

    for book in books {
        if book.kobo.as_ref().is_some_and(|k| !k.allows_shelves) {
            continue;
        }
        let Some((_, meta)) =
            kobo_metadata::resolve_library_book(&lib_db, library, book, allow_app_id)?
        else {
            continue;
        };
        let content_id = if sending {
            let volume = match storage {
                Some(Storage::Main) => "onboard",
                Some(Storage::CardA) => "sd",
                _ => continue,
            };
            format!(
                "file:///mnt/{volume}/{}",
                crate::normalize_lpath(&book.path)
            )
        } else if let Some(id) =
            kobo_metadata::find_content_id(&tx, book, storage).map_err(crate::kobo_db::map_error)?
        {
            id
        } else {
            continue;
        };
        let targets = shelves_for_book(
            &prefs,
            legacy,
            &meta,
            Some(&stored),
            Some(&globals),
            &exclude,
            false,
        )?;
        any_template_failed |= targets.template_failed;
        // A Touch with shelves does not reset reading state when a tag disappears.
        if !legacy
            && sync_status
            && let Some(status) = targets.status
            && on_selected_storage(&content_id, storage)
        {
            changes += set_status(&tx, &content_id, status).map_err(crate::kobo_db::map_error)?;
        }
        let desired = targets.shelves;
        let mut current: BTreeSet<String> = {
            let mut stmt = tx
                .prepare(
                    "SELECT ShelfName FROM ShelfContent \
                 WHERE ContentId = ? AND lower(CAST(_IsDeleted AS TEXT)) IN ('false', '0') \
                   AND typeof(ShelfName)='text'",
                )
                .map_err(crate::kobo_db::map_error)?;
            let rows = stmt
                .query_map([&content_id], |r| r.get::<_, String>(0))
                .map_err(crate::kobo_db::map_error)?;
            rows.collect::<std::result::Result<_, _>>()
                .map_err(crate::kobo_db::map_error)?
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

        if remove_stale && !targets.template_failed {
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

    if automatic && delete_empty && !any_template_failed {
        changes += delete_empty_bookshelves(&tx, &exclude, &options)?;
    }

    tx.commit().map_err(crate::kobo_db::map_error)?;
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
        let values = ShelfValues {
            version: 175,
            f: Sql::Text("false".into()),
            t: Sql::Text("true".into()),
            time: "2026-01-01T00:00:00Z".into(),
        };
        assert_eq!(
            delete_empty_bookshelves(&db, &BTreeSet::new(), &values).unwrap(),
            2
        );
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
            shelves_for_book(&prefs, false, &meta, None, None, &BTreeSet::new(), false)
                .unwrap()
                .shelves
                .is_empty()
        );

        let template_prefs = json!({
            "use_collections_template": true,
            "collections_template": "{rating}"
        });
        assert!(
            shelves_for_book(
                &template_prefs,
                false,
                &meta,
                None,
                None,
                &BTreeSet::new(),
                false
            )
            .unwrap()
            .shelves
            .is_empty()
        );
    }

    #[test]
    fn collections_preserve_commas_and_exclude_private_and_system_tags() {
        let prefs = json!({"collections_columns":"Tags,Rating,#stars,#private","use_collections_template":true,"collections_template":"Smith, Jane:@:Books"});
        let meta = json!({"tags":["Visible","[Private]","OverDrive","Archived","Deleted"],"rating":4,"user_metadata":{"#stars":{"datatype":"rating","#value#":7},"#private":{"datatype":"text","#value#":"[Hidden]"}}});
        let names =
            shelves_for_book(&prefs, false, &meta, None, None, &BTreeSet::new(), false).unwrap();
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
            edit_for_library(
                &root,
                profile,
                Storage::Main,
                "link.epub",
                "Favorites",
                Action::CreateAndAdd,
                None,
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
            edit_for_library(
                &root,
                profile,
                Storage::Main,
                "One.epub",
                "SciFi",
                Action::CreateAndAdd,
                None,
            )
            .unwrap(),
            1
        );
        assert_eq!(
            edit_for_library(
                &root,
                profile,
                Storage::Main,
                "Two.epub",
                "SciFi",
                Action::Add,
                None,
            )
            .unwrap(),
            1
        );
    }

    #[test]
    fn collections_template_exposes_kobo_device_template_globals() {
        folder::run_in_isolated_config(
            "kobo_shelves::tests::collections_template_exposes_kobo_device_template_globals",
            "BINDERY_KOBO_SHELF_GLOBALS_CHILD",
            |cfg| {
                let dir = tempfile::tempdir().unwrap();
                let lib = dir.path().join("Lib");
                bindery_catalogue::create(&lib).unwrap();
                let src = dir.path().join("dune.epub");
                fs::write(&src, b"dummy").unwrap();
                let id = bindery_catalogue::add(
                    &lib,
                    &src,
                    &bindery_catalogue::Import {
                        title: "Dune".into(),
                        authors: vec!["Frank Herbert".into()],
                        ..Default::default()
                    },
                )
                .unwrap();
                let uuid: String = Connection::open(lib.join("metadata.db"))
                    .unwrap()
                    .query_row("SELECT uuid FROM books WHERE id=?", [id], |r| r.get(0))
                    .unwrap();

                let dev = dir.path().join("Kobo");
                fs::create_dir_all(dev.join(".kobo")).unwrap();
                fs::write(dev.join("Dune.epub"), b"dummy").unwrap();
                fs::write(
                    dev.join(".kobo/version"),
                    "N418123456,4.9.77,4.38.23038,hash1,hash2,00000000-0000-0000-0000-000000000389",
                )
                .unwrap();
                let db = Connection::open(dev.join(".kobo/KoboReader.sqlite")).unwrap();
                db.execute_batch(
                    "CREATE TABLE dbversion (version INTEGER);
                     INSERT INTO dbversion VALUES (174);
                     CREATE TABLE content (ContentID TEXT, BookID TEXT, Title TEXT, Attribution TEXT, Accessibility INTEGER, IsDownloaded TEXT);
                     CREATE TABLE Shelf (CreationDate TEXT, Id TEXT, InternalName TEXT, LastModified TEXT, Name TEXT, Type TEXT, _IsDeleted TEXT, _IsVisible TEXT, _IsSynced TEXT);
                     CREATE TABLE ShelfContent (ShelfName TEXT, ContentId TEXT, DateModified TEXT, _IsDeleted TEXT, _IsSynced TEXT);
                     INSERT INTO content VALUES ('file:///mnt/onboard/Dune.epub', NULL, 'Dune', 'Frank Herbert', -1, 'true');",
                )
                .unwrap();
                drop(db);

                let template = "program: strcat('SN-', globals(serial_number), ':@:FW-', globals(firmware_version), ':@:DFW-', globals(display_firmware_version), ':@:DB-', globals(dbversion))";
                let prefs = json!({
                    "manage_collections": true,
                    "use_collections_columns": false,
                    "use_collections_template": true,
                    "collections_template": template,
                    "create_collections": true
                });
                fs::write(
                    cfg.join("device_drivers_KOBOTOUCH.py.json"),
                    serde_json::to_vec(&prefs).unwrap(),
                )
                .unwrap();

                let profile = crate::DRIVERS
                    .iter()
                    .find_map(|d| d.profile.as_ref().filter(|p| p.config == "KOBOTOUCH"))
                    .unwrap();
                let expected = BTreeSet::from([
                    "SN-N418123456".to_string(),
                    "FW-4.38.23038".to_string(),
                    "DFW-4.38.23038".to_string(),
                    "DB-174".to_string(),
                ]);

                // 1. `configured` path (Action::Configured)
                let (cfg_shelves, create) = configured(
                    &dev.canonicalize().unwrap(),
                    &dev.canonicalize().unwrap(),
                    profile,
                    Storage::Main,
                    "Dune.epub",
                    &prefs,
                    Some(&lib),
                )
                .unwrap();
                assert!(create);
                assert_eq!(cfg_shelves, expected);

                // 2. `sync_all_for_device` path
                let book = DeviceBook {
                    title: "Dune".into(),
                    authors: vec!["Frank Herbert".into()],
                    path: "Dune.epub".into(),
                    uuid: Some(uuid),
                    application_id: Some(id),
                    kobo: None,
                    collections: vec![],
                };
                assert_eq!(
                    sync_all_for_device(&dev, 0, &lib, &[book], "KOBOTOUCH", Some(Storage::Main))
                        .unwrap(),
                    4
                );
                let db = Connection::open(dev.join(".kobo/KoboReader.sqlite")).unwrap();
                let stored: BTreeSet<String> = db
                    .prepare("SELECT ShelfName FROM ShelfContent WHERE _IsDeleted = 'false'")
                    .unwrap()
                    .query_map([], |r| r.get(0))
                    .unwrap()
                    .collect::<rusqlite::Result<_>>()
                    .unwrap();
                assert_eq!(stored, expected);
            },
        );
    }

    #[test]
    fn collections_template_error_does_not_abort_shelf_sync_and_corrupt_shelf_surfaces_guidance() {
        folder::run_in_isolated_config(
            "kobo_shelves::tests::collections_template_error_does_not_abort_shelf_sync_and_corrupt_shelf_surfaces_guidance",
            "BINDERY_KOBO_SHELF_TEMPLATE_ERR_CHILD",
            |cfg| {
                let dir = tempfile::tempdir().unwrap();
                let lib = dir.path().join("Lib");
                bindery_catalogue::create(&lib).unwrap();
                let s1 = dir.path().join("one.epub");
                let s2 = dir.path().join("two.epub");
                fs::write(&s1, b"one").unwrap();
                fs::write(&s2, b"two").unwrap();
                let id1 = bindery_catalogue::add(
                    &lib,
                    &s1,
                    &bindery_catalogue::Import {
                        title: "Dune".into(),
                        authors: vec!["Frank Herbert".into()],
                        fields: [("tags".into(), "SciFi".into())].into(),
                        ..Default::default()
                    },
                )
                .unwrap();
                let id2 = bindery_catalogue::add(
                    &lib,
                    &s2,
                    &bindery_catalogue::Import {
                        title: "Earthsea".into(),
                        authors: vec!["Ursula K. Le Guin".into()],
                        fields: [("tags".into(), "Fantasy".into())].into(),
                        ..Default::default()
                    },
                )
                .unwrap();

                let lib_db = Connection::open(lib.join("metadata.db")).unwrap();
                let uuid1: String = lib_db
                    .query_row("SELECT uuid FROM books WHERE id=?", [id1], |r| r.get(0))
                    .unwrap();
                let uuid2: String = lib_db
                    .query_row("SELECT uuid FROM books WHERE id=?", [id2], |r| r.get(0))
                    .unwrap();
                drop(lib_db);

                let dev = dir.path().join("Kobo");
                fs::create_dir_all(dev.join(".kobo")).unwrap();
                let db_path = dev.join(".kobo/KoboReader.sqlite");
                let db = Connection::open(&db_path).unwrap();
                db.execute_batch(
                    "CREATE TABLE dbversion (version INTEGER);
                     INSERT INTO dbversion VALUES (174);
                     CREATE TABLE content (ContentID TEXT, BookID TEXT, Title TEXT, Attribution TEXT);
                     CREATE TABLE Shelf (CreationDate TEXT, Id TEXT, InternalName TEXT, LastModified TEXT, Name TEXT, Type TEXT, _IsDeleted TEXT, _IsVisible TEXT, _IsSynced TEXT);
                     CREATE TABLE ShelfContent (ShelfName TEXT, ContentId TEXT, DateModified TEXT, _IsDeleted TEXT, _IsSynced TEXT);
                     INSERT INTO content VALUES
                         ('file:///mnt/onboard/Dune.epub', NULL, 'Dune', 'Frank Herbert'),
                         ('file:///mnt/onboard/Earthsea.epub', NULL, 'Earthsea', 'Ursula K. Le Guin');",
                )
                .unwrap();
                drop(db);

                let prefs = json!({
                    "manage_collections": true,
                    "use_collections_columns": true,
                    "collections_columns": "tags",
                    "use_collections_template": true,
                    "collections_template": "python: def evaluate(book, context): return 'Bad'",
                    "create_collections": true
                });
                fs::write(
                    cfg.join("device_drivers_KOBOTOUCH.py.json"),
                    serde_json::to_vec(&prefs).unwrap(),
                )
                .unwrap();

                let books = vec![
                    DeviceBook {
                        title: "Dune".into(),
                        authors: vec!["Frank Herbert".into()],
                        path: "Dune.epub".into(),
                        uuid: Some(uuid1),
                        application_id: Some(id1),
                        kobo: None,
                        collections: vec![],
                    },
                    DeviceBook {
                        title: "Earthsea".into(),
                        authors: vec!["Ursula K. Le Guin".into()],
                        path: "Earthsea.epub".into(),
                        uuid: Some(uuid2),
                        application_id: Some(id2),
                        kobo: None,
                        collections: vec![],
                    },
                ];

                assert_eq!(
                    sync_all_for_device(&dev, 0, &lib, &books, "KOBOTOUCH", Some(Storage::Main))
                        .unwrap(),
                    2
                );
                let db = Connection::open(&db_path).unwrap();
                let stored: BTreeSet<String> = db
                    .prepare("SELECT ShelfName FROM ShelfContent WHERE _IsDeleted = 'false'")
                    .unwrap()
                    .query_map([], |r| r.get(0))
                    .unwrap()
                    .collect::<rusqlite::Result<_>>()
                    .unwrap();
                assert_eq!(
                    stored,
                    BTreeSet::from(["SciFi".to_string(), "Fantasy".to_string()])
                );

                // Invalid UTF-8 in ShelfContent.ShelfName surfaces Kobo corruption guidance.
                db.execute(
                    "INSERT INTO ShelfContent VALUES (CAST(X'41e3' AS TEXT), 'file:///mnt/onboard/Dune.epub', '2026-01-01T00:00:00Z', 'false', 'false')",
                    [],
                )
                .unwrap();
                drop(db);
                let err =
                    sync_all_for_device(&dev, 0, &lib, &books, "KOBOTOUCH", Some(Storage::Main))
                        .unwrap_err();
                assert!(
                    err.to_string().contains("The Kobo database is corrupted"),
                    "{err}"
                );
                assert!(err.to_string().contains("sign back in"), "{err}");
            },
        );
    }

    #[test]
    fn collections_template_error_preserves_existing_shelves_in_automatic_modes() {
        folder::run_in_isolated_config(
            "kobo_shelves::tests::collections_template_error_preserves_existing_shelves_in_automatic_modes",
            "BINDERY_KOBO_SHELF_TEMPLATE_ERR_PRESERVE_CHILD",
            |cfg| {
                let dir = tempfile::tempdir().unwrap();
                let lib = dir.path().join("Lib");
                bindery_catalogue::create(&lib).unwrap();
                let src = dir.path().join("dune.epub");
                fs::write(&src, b"dune").unwrap();
                let id = bindery_catalogue::add(
                    &lib,
                    &src,
                    &bindery_catalogue::Import {
                        title: "Dune".into(),
                        authors: vec!["Frank Herbert".into()],
                        fields: [("tags".into(), "ColumnShelf".into())].into(),
                        ..Default::default()
                    },
                )
                .unwrap();
                let uuid: String = Connection::open(lib.join("metadata.db"))
                    .unwrap()
                    .query_row("SELECT uuid FROM books WHERE id=?", [id], |r| r.get(0))
                    .unwrap();

                let dev = dir.path().join("Kobo");
                fs::create_dir_all(dev.join(".kobo")).unwrap();
                let db_path = dev.join(".kobo/KoboReader.sqlite");
                let db = Connection::open(&db_path).unwrap();
                db.execute_batch(
                    "CREATE TABLE dbversion (version INTEGER);
                     INSERT INTO dbversion VALUES (174);
                     CREATE TABLE content (ContentID TEXT, BookID TEXT, Title TEXT, Attribution TEXT);
                     CREATE TABLE Shelf (CreationDate TEXT, Id TEXT, InternalName TEXT, LastModified TEXT, Name TEXT, Type TEXT, _IsDeleted TEXT, _IsVisible TEXT, _IsSynced TEXT);
                     CREATE TABLE ShelfContent (ShelfName TEXT, ContentId TEXT, DateModified TEXT, _IsDeleted TEXT, _IsSynced TEXT);
                     CREATE TABLE Activity (Id TEXT, Type TEXT);
                     INSERT INTO content VALUES ('file:///mnt/onboard/Dune.epub', NULL, 'Dune', 'Frank Herbert');
                     INSERT INTO Shelf VALUES
                         ('2026-01-01T00:00:00Z', 'SciFi', 'SciFi', '2026-01-01T00:00:00Z', 'SciFi', 'UserTag', 'false', 'true', 'false'),
                         ('2026-01-01T00:00:00Z', 'EmptyShelf', 'EmptyShelf', '2026-01-01T00:00:00Z', 'EmptyShelf', 'UserTag', 'false', 'true', 'false');
                     INSERT INTO ShelfContent VALUES
                         ('SciFi', 'file:///mnt/onboard/Dune.epub', '2026-01-01T00:00:00Z', 'false', 'false');
                     INSERT INTO Activity VALUES ('SciFi', 'Shelf'), ('EmptyShelf', 'Shelf');",
                )
                .unwrap();
                drop(db);

                let book = DeviceBook {
                    title: "Dune".into(),
                    authors: vec!["Frank Herbert".into()],
                    path: "Dune.epub".into(),
                    uuid: Some(uuid),
                    application_id: Some(id),
                    kobo: None,
                    collections: vec![],
                };
                let profile = crate::DRIVERS
                    .iter()
                    .find_map(|d| d.profile.as_ref().filter(|p| p.config == "KOBOTOUCH"))
                    .unwrap();

                let read_state = || {
                    let db = Connection::open(&db_path).unwrap();
                    let content: BTreeSet<String> = db
                        .prepare("SELECT ShelfName FROM ShelfContent WHERE _IsDeleted = 'false'")
                        .unwrap()
                        .query_map([], |r| r.get(0))
                        .unwrap()
                        .collect::<rusqlite::Result<_>>()
                        .unwrap();
                    let shelves: BTreeSet<String> = db
                        .prepare("SELECT Name FROM Shelf WHERE _IsDeleted = 'false'")
                        .unwrap()
                        .query_map([], |r| r.get(0))
                        .unwrap()
                        .collect::<rusqlite::Result<_>>()
                        .unwrap();
                    let activity: BTreeSet<String> = db
                        .prepare("SELECT Id FROM Activity WHERE Type = 'Shelf'")
                        .unwrap()
                        .query_map([], |r| r.get(0))
                        .unwrap()
                        .collect::<rusqlite::Result<_>>()
                        .unwrap();
                    (content, shelves, activity)
                };

                let template_only_prefs = json!({
                    "manage_collections": true,
                    "use_collections_columns": false,
                    "use_collections_template": true,
                    "collections_template": "python: def evaluate(book, context): return 'SciFi'",
                    "create_collections": true,
                    "delete_empty_collections": true
                });
                fs::write(
                    cfg.join("device_drivers_KOBOTOUCH.py.json"),
                    serde_json::to_vec(&template_only_prefs).unwrap(),
                )
                .unwrap();

                // 1. on_connect sync_all_for_device with failing template must not wipe shelves.
                fs::write(
                    cfg.join("global.py.json"),
                    serde_json::to_vec(&json!({"manage_device_metadata": "on_connect"})).unwrap(),
                )
                .unwrap();
                assert_eq!(
                    sync_all_for_device(
                        &dev,
                        0,
                        &lib,
                        std::slice::from_ref(&book),
                        "KOBOTOUCH",
                        Some(Storage::Main),
                    )
                    .unwrap(),
                    0
                );
                let (content, shelves, activity) = read_state();
                assert_eq!(content, BTreeSet::from(["SciFi".to_string()]));
                assert_eq!(
                    shelves,
                    BTreeSet::from(["EmptyShelf".to_string(), "SciFi".to_string()])
                );
                assert_eq!(
                    activity,
                    BTreeSet::from(["EmptyShelf".to_string(), "SciFi".to_string()])
                );

                // 2. on_send after_send with failing template must not wipe shelves.
                fs::write(
                    cfg.join("global.py.json"),
                    serde_json::to_vec(&json!({"manage_device_metadata": "on_send"})).unwrap(),
                )
                .unwrap();
                assert_eq!(
                    after_send(&dev, profile, &lib, &book, Storage::Main).unwrap(),
                    0
                );
                let (content, shelves, activity) = read_state();
                assert_eq!(content, BTreeSet::from(["SciFi".to_string()]));
                assert_eq!(
                    shelves,
                    BTreeSet::from(["EmptyShelf".to_string(), "SciFi".to_string()])
                );
                assert_eq!(
                    activity,
                    BTreeSet::from(["EmptyShelf".to_string(), "SciFi".to_string()])
                );

                // 3. With columns enabled alongside a failing template in on_connect mode,
                // column shelves are still added while existing shelves remain intact.
                let mixed_prefs = json!({
                    "manage_collections": true,
                    "use_collections_columns": true,
                    "collections_columns": "tags",
                    "use_collections_template": true,
                    "collections_template": "python: def evaluate(book, context): return 'SciFi'",
                    "create_collections": true,
                    "delete_empty_collections": true
                });
                fs::write(
                    cfg.join("device_drivers_KOBOTOUCH.py.json"),
                    serde_json::to_vec(&mixed_prefs).unwrap(),
                )
                .unwrap();
                fs::write(
                    cfg.join("global.py.json"),
                    serde_json::to_vec(&json!({"manage_device_metadata": "on_connect"})).unwrap(),
                )
                .unwrap();
                assert_eq!(
                    sync_all_for_device(
                        &dev,
                        0,
                        &lib,
                        std::slice::from_ref(&book),
                        "KOBOTOUCH",
                        Some(Storage::Main),
                    )
                    .unwrap(),
                    1
                );
                let (content, shelves, activity) = read_state();
                assert_eq!(
                    content,
                    BTreeSet::from(["ColumnShelf".to_string(), "SciFi".to_string()])
                );
                assert_eq!(
                    shelves,
                    BTreeSet::from([
                        "ColumnShelf".to_string(),
                        "EmptyShelf".to_string(),
                        "SciFi".to_string()
                    ])
                );
                assert_eq!(
                    activity,
                    BTreeSet::from(["EmptyShelf".to_string(), "SciFi".to_string()])
                );
            },
        );
    }

    #[test]
    fn delete_empty_bookshelves_respects_is_tolino_when_is_deleted_is_null() {
        let dir = tempfile::tempdir().unwrap();

        // 1. Non-Tolino Kobo with dbversion = 190 and synced empty shelf where _IsDeleted IS NULL
        //    must write text 'true', NOT integer 1.
        let kobo_main = dir.path().join("Kobo190");
        fs::create_dir_all(kobo_main.join(".kobo")).unwrap();
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE dbversion (version INTEGER);
             INSERT INTO dbversion VALUES (190);
             CREATE TABLE Shelf (Name TEXT, InternalName TEXT, Type TEXT, LastModified TEXT, _IsDeleted, _IsSynced);
             CREATE TABLE ShelfContent (ShelfName TEXT, _IsDeleted);
             INSERT INTO Shelf VALUES ('NullSynced', 'NullSynced', 'UserTag', '2025-01-01T00:00:00Z', NULL, 'true');",
        )
        .unwrap();
        let kobo_vals = ShelfValues::for_device(190, 0x4234, &kobo_main);
        assert_eq!(
            delete_empty_bookshelves(&db, &BTreeSet::new(), &kobo_vals).unwrap(),
            1
        );
        let (kind, text_val): (String, String) = db
            .query_row(
                "SELECT typeof(_IsDeleted), CAST(_IsDeleted AS TEXT) FROM Shelf WHERE Name = 'NullSynced'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(kind, "text");
        assert_eq!(text_val, "true");

        // 2. Tolino with dbversion = 190 (both dedicated PID 0x5237 and shared PID 0x4237 + model 690)
        //    must write integer 1 when _IsDeleted IS NULL.
        let tolino_shared = dir.path().join("TolinoShared");
        fs::create_dir_all(tolino_shared.join(".kobo")).unwrap();
        fs::write(
            tolino_shared.join(".kobo/version"),
            "N690,1,5.0.0,1,1,00000000-0000-0000-0000-000000000690",
        )
        .unwrap();
        for (pid, main) in [(0x5237u16, &kobo_main), (0x4237u16, &tolino_shared)] {
            let db = Connection::open_in_memory().unwrap();
            db.execute_batch(
                "CREATE TABLE dbversion (version INTEGER);
                 INSERT INTO dbversion VALUES (190);
                 CREATE TABLE Shelf (Name TEXT, InternalName TEXT, Type TEXT, LastModified TEXT, _IsDeleted, _IsSynced);
                 CREATE TABLE ShelfContent (ShelfName TEXT, _IsDeleted);
                 INSERT INTO Shelf VALUES ('NullSynced', 'NullSynced', 'UserTag', '2025-01-01T00:00:00Z', NULL, 1);",
            )
            .unwrap();
            let tolino_vals = ShelfValues::for_device(190, pid, main);
            assert_eq!(
                delete_empty_bookshelves(&db, &BTreeSet::new(), &tolino_vals).unwrap(),
                1
            );
            let (kind, int_val): (String, i64) = db
                .query_row(
                    "SELECT typeof(_IsDeleted), _IsDeleted FROM Shelf WHERE Name = 'NullSynced'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(kind, "integer", "pid={pid:#x}");
            assert_eq!(int_val, 1, "pid={pid:#x}");
        }

        // 3. NullShelf / EmptyNull case: NullShelf with NULL-flag membership is kept,
        //    EmptyNull with NULL flags and no members is deleted, and removing from NullShelf works.
        let kobo_null = dir.path().join("KoboNull");
        fs::create_dir_all(kobo_null.join(".kobo")).unwrap();
        fs::write(kobo_null.join("Side.epub"), b"epub").unwrap();
        let db = Connection::open(kobo_null.join(".kobo/KoboReader.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE dbversion (version INTEGER);
             INSERT INTO dbversion VALUES (175);
             CREATE TABLE content (ContentID TEXT PRIMARY KEY, ContentType TEXT, Title TEXT, Attribution TEXT, BookID TEXT, IsDownloaded TEXT, Accessibility INTEGER);
             CREATE TABLE Shelf (CreationDate TEXT, Id TEXT, InternalName TEXT, LastModified TEXT, Name TEXT, Type TEXT, _IsDeleted TEXT, _IsVisible TEXT, _IsSynced TEXT);
             CREATE TABLE ShelfContent (ShelfName TEXT, ContentId TEXT, DateModified TEXT, _IsDeleted TEXT, _IsSynced TEXT, PRIMARY KEY (ShelfName, ContentId));
             INSERT INTO content VALUES ('file:///mnt/onboard/Side.epub', '6', 'Side', 'Auth', NULL, 'true', -1);
             INSERT INTO Shelf VALUES ('2025-01-01T00:00:00Z', 'NullShelf', 'NullShelf', '2025-01-01T00:00:00Z', 'NullShelf', 'UserTag', NULL, 'true', NULL);
             INSERT INTO Shelf VALUES ('2025-01-01T00:00:00Z', 'EmptyNull', 'EmptyNull', '2025-01-01T00:00:00Z', 'EmptyNull', 'UserTag', NULL, 'true', NULL);
             INSERT INTO ShelfContent VALUES ('NullShelf', 'file:///mnt/onboard/Side.epub', '2025-01-01T00:00:00Z', NULL, NULL);",
        )
        .unwrap();
        let vals = ShelfValues::for_device(175, 0x4234, &kobo_null);
        assert_eq!(
            delete_empty_bookshelves(&db, &BTreeSet::new(), &vals).unwrap(),
            1
        );
        let remaining: Vec<String> = db
            .prepare("SELECT Name FROM Shelf ORDER BY Name")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(remaining, ["NullShelf"]);
        drop(db);
        let profile = crate::DRIVERS
            .iter()
            .find_map(|d| d.profile.as_ref().filter(|p| p.config == "KOBOTOUCH"))
            .unwrap();
        assert_eq!(
            edit_for_library(
                &kobo_null,
                profile,
                Storage::Main,
                "Side.epub",
                "NullShelf",
                Action::Remove,
                None,
            )
            .unwrap(),
            1
        );
    }

    #[test]
    fn configured_matches_windows_backslash_lpath_in_metadata_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let profile = crate::DRIVERS
            .iter()
            .find_map(|d| d.profile.as_ref().filter(|p| p.config == "KOBOTOUCH"))
            .unwrap();
        fs::write(
            root.join(&profile.cache),
            serde_json::to_vec(&json!([{
                "lpath": "Frank Herbert\\Dune.epub",
                "title": "Dune",
                "authors": ["Frank Herbert"],
                "tags": ["Classic"]
            }]))
            .unwrap(),
        )
        .unwrap();
        let prefs = json!({
            "manage_collections": 1,
            "use_collections_columns": 1,
            "collections_columns": "tags",
            "create_collections": 1
        });
        let (shelves, create) = configured(
            &root,
            &root,
            profile,
            Storage::Main,
            "Frank Herbert/Dune.epub",
            &prefs,
            None,
        )
        .unwrap();
        assert!(create);
        assert_eq!(shelves, BTreeSet::from(["Classic".to_string()]));
    }

    #[test]
    fn shelves_handles_zero_row_dbversion_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let dev = dir.path().join("Kobo");
        fs::create_dir_all(dev.join(".kobo")).unwrap();
        fs::write(dev.join("Dune.epub"), b"epub").unwrap();
        let db = Connection::open(dev.join(".kobo/KoboReader.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE dbversion (version INTEGER);
             CREATE TABLE content (ContentID TEXT, BookID TEXT, Title TEXT, Attribution TEXT);",
        )
        .unwrap();
        drop(db);

        let profile = crate::DRIVERS
            .iter()
            .find_map(|d| d.profile.as_ref().filter(|p| p.config == "KOBOTOUCH"))
            .unwrap();
        let err = edit_for_library(
            &dev,
            profile,
            Storage::Main,
            "Dune.epub",
            "SciFi",
            Action::CreateAndAdd,
            None,
        )
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("Kobo database version 0 does not support bookshelves"),
            "{err}"
        );
    }

    #[test]
    fn apply_allocates_non_colliding_shelf_id_when_renamed_on_device() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE Shelf (
                CreationDate TEXT, Id TEXT PRIMARY KEY, InternalName TEXT,
                LastModified TEXT, Name TEXT, Type TEXT,
                _IsDeleted TEXT, _IsVisible TEXT, _IsSynced TEXT
             );
             CREATE TABLE ShelfContent (
                ShelfName TEXT, ContentId TEXT, DateModified TEXT,
                _IsDeleted TEXT, _IsSynced TEXT,
                PRIMARY KEY (ShelfName, ContentId)
             );
             INSERT INTO Shelf VALUES (
                '2025-01-01T00:00:00Z', 'SciFi', 'SciFi', '2025-01-01T00:00:00Z',
                'Science Fiction', 'UserTag', 'false', 'true', 'true'
             );",
        )
        .unwrap();

        let tx = conn.transaction().unwrap();
        let opts = ShelfValues {
            version: 170,
            f: Sql::Text("false".into()),
            t: Sql::Text("true".into()),
            time: "2026-01-01T00:00:00Z".into(),
        };
        assert!(
            apply(
                &tx,
                "file:///mnt/onboard/Dune.epub",
                "SciFi",
                Action::CreateAndAdd,
                &opts
            )
            .unwrap()
        );
        tx.commit().unwrap();

        let ids: Vec<(String, String)> = {
            let mut stmt = conn
                .prepare("SELECT Id, Name FROM Shelf ORDER BY Name")
                .unwrap();
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .collect::<std::result::Result<_, _>>()
                .unwrap()
        };
        assert_eq!(ids.len(), 2);
        assert_eq!(ids[0].1, "SciFi");
        assert_ne!(ids[0].0, "SciFi");
        assert_eq!(ids[1], ("SciFi".into(), "Science Fiction".into()));
    }

    #[test]
    fn legacy_kobo_defaults_collection_columns_to_tags_when_unset() {
        assert_eq!(collection_columns(&Value::Null, true), "tags");
        assert_eq!(collection_columns(&json!({}), true), "tags");
        assert_eq!(
            collection_columns(&json!({"extra_customization": [null, true]}), true),
            "tags"
        );
        assert_eq!(
            collection_columns(&json!({"extra_customization": ["", true]}), true),
            ""
        );
        assert_eq!(
            collection_columns(&json!({"extra_customization": ["series, tags"]}), true),
            "series, tags"
        );
        assert_eq!(collection_columns(&Value::Null, false), "");
    }
}
