//! Stock calibre stores named search expressions and virtual libraries as per-library preferences.
use crate::{Result, journal};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use std::{collections::BTreeMap, path::Path};

pub type Searches = BTreeMap<String, String>;

fn read_map(db: &Connection, key: &str) -> Result<Searches> {
    let raw: Option<String> = db
        .query_row("SELECT val FROM preferences WHERE key=?", [key], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(match raw {
        Some(raw) => serde_json::from_str(&raw)?,
        None => Searches::new(),
    })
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
    journal::recover(root)?;
    let _lock = journal::LibraryLock::take(root)?;
    let mut db = crate::connect(root)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut queries = read_map(&tx, key)?;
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
    tx.commit()?;
    crate::recovery::backup_settings(&db, root)?;
    Ok(())
}

pub(crate) fn read(db: &Connection) -> Result<Searches> {
    read_map(db, "saved_searches")
}

pub fn update(root: &Path, name: &str, value: Option<&str>) -> Result<()> {
    update_map(root, "saved_searches", "Saved search", name, value)
}

pub(crate) fn read_virtual_libraries(db: &Connection) -> Result<Searches> {
    read_map(db, "virtual_libraries")
}

pub fn update_virtual_library(root: &Path, name: &str, value: Option<&str>) -> Result<()> {
    update_map(root, "virtual_libraries", "Virtual library", name, value)
}
