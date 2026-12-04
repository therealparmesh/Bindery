//! Merge SmartDevice read state against the metadata last sent to that reader.
use crate::{
    Result, connect, custom, journal,
    library::{Format, format_file},
};
use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, Utc};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde_json::Value;
use std::{collections::BTreeMap, path::Path};

#[derive(Default)]
pub struct Decision {
    pub id: Option<i64>,
    pub force: bool,
    pub changed: bool,
    pub metadata_due: bool,
    pub format: Option<String>,
    pub future: bool,
    pub marked: bool,
    pub warnings: Vec<String>,
}

fn timestamp(raw: &str) -> Option<DateTime<Utc>> {
    let raw = raw.trim().replace(' ', "T");
    DateTime::parse_from_rfc3339(&raw)
        .map(|d| d.to_utc())
        .ok()
        .or_else(|| {
            NaiveDateTime::parse_from_str(&raw, "%Y-%m-%dT%H:%M:%S%.f")
                .ok()
                .map(|d| d.and_utc())
        })
        .or_else(|| {
            NaiveDate::parse_from_str(&raw, "%Y-%m-%d")
                .ok()?
                .and_hms_opt(0, 0, 0)
                .map(|d| d.and_utc())
        })
}

fn field_value(value: &Value, kind: &str) -> Option<Value> {
    if value.is_null() || (kind == "datetime" && value == "None") {
        return Some(Value::Null);
    }
    if kind == "bool" {
        return value.as_bool().map(Value::Bool);
    }
    let date = timestamp(value.as_str()?)?;
    Some(
        if date.year() < 101 || (date.year(), date.month(), date.day()) == (101, 1, 1) {
            Value::Null
        } else {
            Value::String(date.to_rfc3339())
        },
    )
}

/// A format is considered only when its registered file exists and the reader
/// supplied an mtime field; an explicitly null mtime means never synchronized.
fn check_format(
    root: &Path,
    db: &rusqlite::Connection,
    id: i64,
    book: &Value,
    now: DateTime<Utc>,
    result: &mut Decision,
) -> Result<()> {
    let Some(mtime) = book.get("_format_mtime_") else {
        return Ok(());
    };
    let Some(path) = book["lpath"].as_str().map(Path::new) else {
        return Ok(());
    };
    let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
        return Ok(());
    };
    let format = db.query_row("SELECT b.path,b.title,d.name,d.format FROM books b JOIN data d ON b.id=d.book WHERE b.id=? AND d.format=? COLLATE NOCASE",params![id,ext],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,Format{stem:r.get(2)?,name:r.get(3)?}))).optional()?;
    if let Some((directory, title, format)) = format {
        let Ok(file) = format_file(root, Path::new(&directory), &title, &format) else {
            return Ok(());
        };
        let modified = DateTime::<Utc>::from(file.metadata()?.modified()?);
        if modified > now {
            result.future = true;
        } else if mtime.is_null()
            || mtime
                .as_str()
                .and_then(timestamp)
                .is_some_and(|t| t < modified)
        {
            result.format = path.file_name().and_then(|s| s.to_str()).map(str::to_owned);
        }
    }
    Ok(())
}

/// Only an exact UUID match is eligible. A peer-reported application/database
/// ID never authorizes updating the corresponding record in another library.
pub fn synchronize(
    root: &Path,
    expected_library: Option<&str>,
    device: &Value,
    book: &Value,
    now: DateTime<Utc>,
) -> Result<Decision> {
    let mut result = Decision::default();
    let Some(uuid) = book["uuid"].as_str().filter(|s| !s.is_empty()) else {
        return Ok(result);
    };
    journal::recover(root)?;
    let _lock = journal::LibraryLock::take(root)?;
    let mut db = connect(root)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if let Some(expected) = expected_library {
        let actual: String =
            tx.query_row("SELECT uuid FROM library_id LIMIT 1", [], |r| r.get(0))?;
        if actual != expected {
            return Err("The wireless connection’s library has changed".into());
        }
    }
    let Some((id, modified)) = tx
        .query_row(
            "SELECT id,last_modified FROM books WHERE uuid=?",
            [uuid],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?
    else {
        return Ok(result);
    };
    result.id = Some(id);
    if device["willAskForUpdateBooks"] == true {
        check_format(root, &tx, id, book, now, &mut result)?;
    }
    let mut fields = Vec::new();
    let configured = [
        ("isReadSyncCol", "_is_read_", "bool", "read"),
        (
            "isReadDateSyncCol",
            "_last_read_date_",
            "datetime",
            "read date",
        ),
    ];
    let columns = custom::columns(&tx)?;
    for (setting, attr, kind, label) in configured {
        let Some(key) = device[setting].as_str().filter(|v| !v.is_empty()) else {
            continue;
        };
        match columns.iter().find(|c| c.key == key) {
            Some(c) if c.kind == kind => fields.push((c, attr, kind)),
            Some(_) => result.warnings.push(format!(
                "The {label} sync column {key} is not a {} column",
                if kind == "bool" { "Yes/No" } else { "date" }
            )),
            None => result.warnings.push(format!(
                "The {label} sync column {key} is not in calibre's library"
            )),
        }
    }
    if !fields.is_empty() && result.warnings.is_empty() {
        let mode = book["_sync_type_"].as_i64();
        result.force = mode == Some(3);
        let mut writes = BTreeMap::new();
        if mode != Some(3) {
            for (column, attr, kind) in fields {
                let Some(reader) = book.get(attr).and_then(|v| field_value(v, kind)) else {
                    continue;
                };
                let current = field_value(&column.read(&tx, id)?.0, kind);
                let previous = field_value(&book["user_metadata"][&column.key]["#value#"], kind);
                if mode == Some(2) && reader.is_null() {
                    result.force |= current.is_some_and(|v| !v.is_null());
                } else if (mode == Some(2) && current.as_ref() != Some(&reader))
                    || (mode != Some(2) && previous.as_ref() != Some(&reader))
                {
                    if device["setTempMarkWhenReadInfoSynced"] == true {
                        result.marked = !result.marked;
                    }
                    if current.as_ref() != Some(&reader) {
                        writes.insert(column.key.clone(), column.text(&reader));
                    }
                }
            }
        }
        if !writes.is_empty() {
            crate::metadata::apply(&tx, id, &writes)?;
            result.changed = true;
        }
        result.metadata_due = result.force
            || result.changed
            || timestamp(&modified) != book["last_modified"].as_str().and_then(timestamp);
    }
    tx.commit()?;
    Ok(result)
}
