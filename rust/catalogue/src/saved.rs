//! Stock calibre stores named search expressions and virtual libraries as per-library preferences.
use crate::Result;
use rusqlite::Connection;
use serde_json::Value;
use std::{collections::BTreeMap, path::Path};

pub type Searches = BTreeMap<String, String>;

pub(crate) fn read_map_with_backup(
    db: &Connection,
    backup: Option<&Value>,
    key: &str,
) -> Result<Searches> {
    let raw: Option<Value> = crate::library::load_db_pref(db, backup, key)?;
    let mut out = Searches::new();
    if let Some(Value::Object(map)) = raw {
        for (k, v) in map {
            if let Some(s) = v.as_str() {
                out.insert(k, s.to_owned());
            }
        }
    }
    Ok(out)
}

fn read_map(db: &Connection, key: &str) -> Result<Searches> {
    let backup = db
        .path()
        .and_then(|p| Path::new(p).parent())
        .and_then(crate::library::read_prefs_backup);
    read_map_with_backup(db, backup.as_ref(), key)
}

fn update_map(root: &Path, key: &str, label: &str, name: &str, value: Option<&str>) -> Result<()> {
    let name = name.trim();
    if name.is_empty() || name.contains('"') {
        return Err(
            format!("{label} names must be nonempty and cannot contain a quotation mark").into(),
        );
    }
    if let Some(v) = value
        && v.trim().is_empty()
    {
        return Err(format!("{label} search expression cannot be empty").into());
    }
    crate::annotations::with_write_tx(root, |tx| {
        let mut queries = read_map(tx, key)?;
        match value {
            Some(v) => {
                queries.insert(name.to_owned(), v.trim().to_owned());
            }
            None => {
                queries.remove(name);
            }
        }
        tx.execute(
            "INSERT OR REPLACE INTO preferences(key,val) VALUES(?,?)",
            rusqlite::params![key, serde_json::to_string(&queries)?],
        )?;
        crate::recovery::backup_settings(tx, root)?;
        Ok(())
    })
}

pub(crate) fn read_with_backup(db: &Connection, backup: Option<&Value>) -> Result<Searches> {
    read_map_with_backup(db, backup, "saved_searches")
}

pub fn update(root: &Path, name: &str, value: Option<&str>) -> Result<()> {
    update_map(root, "saved_searches", "Saved search", name, value)
}

pub(crate) fn read_virtual_libraries_with_backup(
    db: &Connection,
    backup: Option<&Value>,
) -> Result<Searches> {
    read_map_with_backup(db, backup, "virtual_libraries")
}

pub fn update_virtual_library(root: &Path, name: &str, value: Option<&str>) -> Result<()> {
    update_map(root, "virtual_libraries", "Virtual library", name, value)
}
