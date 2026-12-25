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
    pub changed: bool,
    pub metadata_due: bool,
    pub format: Option<String>,
    pub future: bool,
    pub marked: bool,
    pub warnings: Vec<String>,
}

fn timestamp(raw: &str) -> Option<DateTime<Utc>> {
    let raw = crate::metadata::normalize_iso_string(raw.trim());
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

fn datetime_str(value: &Value) -> Option<&str> {
    if let Some(s) = value.as_str() {
        return Some(s);
    }
    if value.get("__class__").and_then(Value::as_str) == Some("datetime.datetime") {
        return value.get("__value__").and_then(Value::as_str);
    }
    None
}

fn field_value(value: &Value, kind: &str) -> Option<Value> {
    let value = if kind == "datetime"
        && value.get("__class__").and_then(Value::as_str) == Some("datetime.datetime")
    {
        value.get("__value__")?
    } else {
        value
    };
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

fn values_equal(a: Option<&Value>, b: &Value, kind: &str) -> bool {
    if kind != "datetime" {
        return a == Some(b);
    }
    match (a, b) {
        (Some(Value::Null), Value::Null) => true,
        (Some(Value::String(sa)), Value::String(sb)) => {
            timestamp(sa).map(|d| d.date_naive()) == timestamp(sb).map(|d| d.date_naive())
        }
        _ => false,
    }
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
            || datetime_str(mtime)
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
#[cfg(test)]
fn synchronize(
    root: &Path,
    expected_library: Option<&str>,
    device: &Value,
    book: &Value,
    now: DateTime<Utc>,
) -> Result<Decision> {
    let mut decisions = synchronize_inventory(
        root,
        expected_library,
        device,
        std::slice::from_ref(book),
        now,
    )?;
    Ok(decisions.pop().unwrap_or_default())
}

/// Compare the entire inventory against one library snapshot. Ordinary readers
/// only need a read transaction. Only negotiated read columns can write back.
pub fn synchronize_inventory(
    root: &Path,
    expected_library: Option<&str>,
    device: &Value,
    books: &[Value],
    now: DateTime<Utc>,
) -> Result<Vec<Decision>> {
    if books.is_empty() {
        return Ok(Vec::new());
    }
    let writing = ["isReadSyncCol", "isReadDateSyncCol"]
        .iter()
        .any(|key| device[key].as_str().is_some_and(|s| !s.is_empty()));
    journal::recover(root)?;
    let _lock;
    let mut db = if writing {
        _lock = journal::LibraryLock::take(root)?;
        connect(root)?
    } else {
        crate::connect_read(root)?
    };
    let tx = db.transaction_with_behavior(if writing {
        TransactionBehavior::Immediate
    } else {
        TransactionBehavior::Deferred
    })?;
    if let Some(expected) = expected_library {
        let actual: String =
            tx.query_row("SELECT uuid FROM library_id LIMIT 1", [], |r| r.get(0))?;
        if actual != expected {
            return Err("The wireless connection’s library has changed".into());
        }
    }
    let columns = if writing {
        custom::columns(&tx)?
    } else {
        Vec::new()
    };
    let decisions = books
        .iter()
        .map(|book| decide(root, &tx, &columns, device, book, now))
        .collect::<Result<Vec<_>>>()?;
    tx.commit()?;
    Ok(decisions)
}

fn decide(
    root: &Path,
    tx: &rusqlite::Connection,
    columns: &[custom::Column],
    device: &Value,
    book: &Value,
    now: DateTime<Utc>,
) -> Result<Decision> {
    let mut result = Decision::default();
    let Some(uuid) = book["uuid"].as_str().filter(|s| !s.is_empty()) else {
        return Ok(result);
    };
    let Some((id, modified)) = tx
        .prepare_cached("SELECT id,last_modified FROM books WHERE uuid=? COLLATE NOCASE")?
        .query_row([uuid], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })
        .optional()?
    else {
        return Ok(result);
    };
    result.id = Some(id);
    if device["willAskForUpdateBooks"] == true {
        check_format(root, tx, id, book, now, &mut result)?;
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
    let mut force = false;
    if !fields.is_empty() && result.warnings.is_empty() {
        let mode = book["_sync_type_"].as_i64();
        force = mode == Some(3);
        let mut writes = BTreeMap::new();
        if mode != Some(3) {
            for (column, attr, kind) in fields {
                let Some(reader) = book.get(attr).and_then(|v| field_value(v, kind)) else {
                    continue;
                };
                let current = field_value(&column.read(tx, id)?.0, kind);
                let previous = field_value(&book["user_metadata"][&column.key]["#value#"], kind);
                if mode == Some(2) && reader.is_null() {
                    force |= current.is_some_and(|v| !v.is_null());
                } else if (mode == Some(2) && !values_equal(current.as_ref(), &reader, kind))
                    || (mode != Some(2) && !values_equal(previous.as_ref(), &reader, kind))
                {
                    if device["setTempMarkWhenReadInfoSynced"] == true {
                        result.marked = true;
                    }
                    if !values_equal(current.as_ref(), &reader, kind) {
                        writes.insert(column.key.clone(), column.text(&reader));
                    }
                }
            }
        }
        if !writes.is_empty() {
            crate::metadata::apply(tx, id, &writes)?;
            result.changed = true;
        }
    }
    result.metadata_due = force
        || result.changed
        || timestamp(&modified) != datetime_str(&book["last_modified"]).and_then(timestamp);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn read_date_sync_compares_calendar_date_and_preserves_full_timestamp_on_write() {
        let lib = tempfile::tempdir().unwrap();
        crate::create(lib.path()).unwrap();
        crate::custom::create(
            lib.path(),
            "readdate",
            "Read Date",
            "datetime",
            false,
            json!({}),
        )
        .unwrap();
        let id = crate::add_checked(
            lib.path(),
            None,
            &crate::Import {
                title: "Sync Book".into(),
                authors: vec!["Author".into()],
                fields: BTreeMap::from([("#readdate".into(), "2026-03-10 08:15:00+00:00".into())]),
                ..Default::default()
            },
            true,
        )
        .unwrap()
        .unwrap();
        let meta = crate::metadata(lib.path(), id).unwrap();
        let uuid = meta["uuid"].as_str().unwrap().to_owned();
        let last_mod = meta["last_modified"].as_str().unwrap().to_owned();
        let device = json!({
            "isReadDateSyncCol": "#readdate",
            "setTempMarkWhenReadInfoSynced": true,
        });

        // Same calendar date (2026-03-10) with a different time of day must not trigger a write.
        let same_day = json!({
            "uuid": uuid,
            "last_modified": last_mod,
            "_sync_type_": 2,
            "_last_read_date_": "2026-03-10T22:45:00+00:00",
        });
        let decision = synchronize(lib.path(), None, &device, &same_day, Utc::now()).unwrap();
        assert!(!decision.changed);
        assert!(!decision.marked);

        // Different calendar date must write and preserve the full timestamp.
        let next_day = json!({
            "uuid": uuid,
            "last_modified": last_mod,
            "_sync_type_": 2,
            "_last_read_date_": "2026-03-11T19:45:30+00:00",
        });
        let decision = synchronize(lib.path(), None, &device, &next_day, Utc::now()).unwrap();
        assert!(decision.changed);
        assert!(decision.marked);
        let updated = crate::metadata(lib.path(), id).unwrap();
        assert_eq!(updated["#readdate"], "2026-03-11 19:45:30+00:00");
        let updated_mod = updated["last_modified"].as_str().unwrap().to_owned();

        // Mode 3 and mode 2 with null reader on a populated column force metadata_due without writing.
        for payload in [
            json!({
                "uuid": uuid,
                "last_modified": updated_mod,
                "_sync_type_": 3,
                "_last_read_date_": "2026-03-12T00:00:00+00:00",
            }),
            json!({
                "uuid": uuid,
                "last_modified": updated_mod,
                "_sync_type_": 2,
                "_last_read_date_": null,
            }),
        ] {
            let decision = synchronize(lib.path(), None, &device, &payload, Utc::now()).unwrap();
            assert!(!decision.changed);
            assert!(decision.metadata_due);
        }
    }
}
