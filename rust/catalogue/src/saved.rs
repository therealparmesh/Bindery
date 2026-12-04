//! Stock calibre stores named search expressions as a per-library preference.
use crate::{Result, journal};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use std::{collections::BTreeMap, path::Path};

pub type Searches = BTreeMap<String, String>;
pub(crate) fn read(db: &Connection) -> Result<Searches> {
    let raw: Option<String> = db
        .query_row(
            "SELECT val FROM preferences WHERE key='saved_searches'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    Ok(match raw {
        Some(raw) => serde_json::from_str(&raw)?,
        None => Searches::new(),
    })
}
pub fn update(root: &Path, name: &str, value: Option<&str>) -> Result<()> {
    if name.is_empty() || name.contains('"') {
        return Err(
            "Saved search names must be nonempty and cannot contain a quotation mark".into(),
        );
    }
    journal::recover(root)?;
    let _lock = journal::LibraryLock::take(root)?;
    let mut db = crate::connect(root)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut queries = read(&tx)?;
    match value {
        Some(v) => {
            queries.insert(name.to_owned(), v.trim().to_owned());
        }
        None => {
            queries.remove(name);
        }
    }
    tx.execute(
        "INSERT OR REPLACE INTO preferences(key,val) VALUES('saved_searches',?)",
        [serde_json::to_string(&queries)?],
    )?;
    tx.commit()?;
    Ok(())
}
