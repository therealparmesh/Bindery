//! calibre stores category URLs on shared dictionary rows, keyed by name in OPF.
use crate::{Result, custom::Column};
use rusqlite::{Connection, params};
use std::collections::BTreeMap;

pub(crate) type LinkMaps = BTreeMap<String, BTreeMap<String, String>>;

// Only schema identifiers and numeric column IDs enter the SQL below.
fn categories(
    columns: &[Column],
) -> impl Iterator<Item = (&str, String, &'static str, &'static str)> {
    [
        ("authors", "authors".into(), "name", "author"),
        ("publisher", "publishers".into(), "name", "publisher"),
        ("series", "series".into(), "name", "series"),
        ("tags", "tags".into(), "name", "tag"),
    ]
    .into_iter()
    .chain(columns.iter().filter(|c| c.normalized).map(|c| {
        (
            c.key.as_str(),
            format!("custom_column_{}", c.id),
            "value",
            "value",
        )
    }))
}

// Some libraries have normalized custom tables from before calibre added URLs.
fn supports_links(db: &Connection, table: &str) -> Result<bool> {
    Ok(db
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM pragma_table_info(?) WHERE name='link')")?
        .query_row([table], |r| r.get(0))?)
}

pub(crate) fn read(db: &Connection, id: i64, columns: &[Column]) -> Result<LinkMaps> {
    let mut maps = LinkMaps::new();
    for (key, table, name, fk) in categories(columns) {
        if !supports_links(db, &table)? {
            continue;
        }
        let mut stmt = db.prepare_cached(&format!(
            "SELECT cast(t.{name} AS TEXT),t.link FROM {table} t
             JOIN books_{table}_link l ON t.id=l.{fk} WHERE l.book=? AND t.link<>''"
        ))?;
        for row in stmt.query_map([id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })? {
            let (mut value, link) = row?;
            if key == "authors" {
                value = value.replace('|', ",");
            }
            maps.entry(key.into()).or_default().insert(value, link);
        }
    }
    Ok(maps)
}

// A copied or undeleted book must never change an existing destination URL.
pub(crate) fn fill_missing(db: &Connection, columns: &[Column], maps: &LinkMaps) -> Result<()> {
    if maps.is_empty() {
        return Ok(());
    }
    for (key, table, name, fk) in categories(columns) {
        let Some(values) = maps.get(key) else {
            continue;
        };
        if !supports_links(db, &table)? {
            continue;
        }
        let mut update = db.prepare_cached(&format!(
            "UPDATE {table} SET link=? WHERE {name}=? AND coalesce(link,'')='' RETURNING id"
        ))?;
        for (value, link) in values {
            if link.is_empty() {
                continue;
            }
            let stored = if key == "authors" {
                value.replace(',', "|")
            } else {
                value.clone()
            };
            if let Some(row) = update.query(params![link, stored])?.next()? {
                let category_id: i64 = row.get(0)?;
                db.execute(&format!(
                    "INSERT OR IGNORE INTO metadata_dirtied(book) SELECT book FROM books_{table}_link WHERE {fk}=?"
                ), [category_id])?;
            }
        }
    }
    Ok(())
}
