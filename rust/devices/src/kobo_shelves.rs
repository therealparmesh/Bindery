//! Scoped Kobo shelf edits. A content row must already correspond to the selected sideloaded file.
use crate::folder::{self, Profile, Storage};
use rusqlite::{OpenFlags, OptionalExtension, Transaction, params, types::Value as Sql};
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

fn configured(root: &Path, profile: &Profile, path: &str) -> Result<(BTreeSet<String>, bool)> {
    let prefs = folder::config_file(&format!("device_drivers_{}.py.json", profile.config))?;
    if prefs["manage_collections"] == false || prefs["use_collections_columns"] == false {
        return Err(
            "Collection management with columns is disabled in this device’s settings".into(),
        );
    }
    if prefs["use_collections_template"] == true {
        return Err(
            "This device uses a collection template. Use the named shelf controls for this book."
                .into(),
        );
    }
    let columns = prefs["collections_columns"].as_str().unwrap_or_default();
    if columns.trim().is_empty() {
        return Err(
            "No collection columns are configured. Enter a shelf name to add this book.".into(),
        );
    }
    let cache = root.join(&profile.cache);
    if !cache.canonicalize()?.starts_with(root) {
        return Err("Device metadata cache points outside the reader".into());
    }
    let rows: Vec<Value> = serde_json::from_slice(&fs::read(cache)?)?;
    let b = rows
        .iter()
        .find(|v| v["lpath"] == path)
        .ok_or("This book has no calibre metadata cache entry. Choose a shelf by name.")?;
    let exclude: BTreeSet<_> = prefs["ignore_collections_names"]
        .as_str()
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .collect();
    let mut selected = BTreeSet::new();
    for field in columns.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let val = if let Some(v) = b.get(field) {
            v
        } else if field.starts_with('#') {
            &b["user_metadata"][field]["#value#"]
        } else {
            return Err(format!("No cached collection column named {field}").into());
        };
        let values = if let Some(list) = val.as_array() {
            list.iter().filter_map(Value::as_str).collect()
        } else {
            val.as_str().into_iter().collect::<Vec<_>>()
        };
        for value in values {
            let v = value.trim();
            if !v.is_empty() && !exclude.contains(v) && !protected(v) {
                selected.insert(v.to_owned());
            }
        }
    }
    Ok((selected, prefs["create_collections"] == true))
}

fn contains_column(db: &Transaction<'_>, table: &str, name: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?) WHERE name=? COLLATE NOCASE)",
        [table, name],
        |r| r.get(0),
    )?)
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
        if version>=64 {"SELECT coalesce(InternalName,''), Type, _IsDeleted IN ('true',1) FROM Shelf WHERE Name=?"}
        else{"SELECT coalesce(InternalName,''), NULL, _IsDeleted IN ('true',1) FROM Shelf WHERE Name=?"},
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
                "SELECT _IsSynced IN ('true',1) FROM ShelfContent WHERE ContentId=? AND ShelfName=?",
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
            "SELECT _IsDeleted IN ('true',1) FROM ShelfContent WHERE ShelfName=? AND ContentId=?",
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
    let (set, create) = if matches!(action, Action::Configured) {
        configured(&volume, profile, path)?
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
    let max = if profile.config == "KOBOTOUCH" {
        222
    } else {
        170
    };
    if !(53..=max).contains(&ver) {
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
