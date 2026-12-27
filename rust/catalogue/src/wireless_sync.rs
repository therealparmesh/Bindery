//! Merge SmartDevice read state against the metadata last sent to that reader.
use crate::{
    Result, connect, custom, journal,
    library::{Format, format_file},
    metadata::local_naive_to_utc,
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
                .or_else(|_| NaiveDateTime::parse_from_str(&raw, "%Y-%m-%dT%H:%M"))
                .ok()
                .map(local_naive_to_utc)
        })
        .or_else(|| {
            NaiveDate::parse_from_str(&raw, "%Y-%m-%d")
                .ok()?
                .and_hms_opt(0, 0, 0)
                .map(local_naive_to_utc)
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
    if value.is_null()
        || (kind == "datetime"
            && value
                .as_str()
                .is_some_and(|s| s.trim().is_empty() || s.trim().eq_ignore_ascii_case("none")))
    {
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
        (Some(Value::String(sa)), Value::String(sb)) => match (timestamp(sa), timestamp(sb)) {
            (Some(ta), Some(tb)) => ta.timestamp() == tb.timestamp(),
            _ => false,
        },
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
                .is_some_and(|s| s.trim().is_empty() || s.trim().eq_ignore_ascii_case("none"))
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
    let mut pruned = crate::notes::PrunedItems::default();
    let decisions = {
        let mut lock = None;
        let mut db = if writing {
            lock = Some(journal::LibraryLock::take(root)?);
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
            .map(|book| decide(root, &tx, &columns, device, book, now, &mut pruned))
            .collect::<Result<Vec<_>>>()?;
        tx.commit()?;
        drop(db);
        if let Some(ref lock) = lock {
            pruned.cleanup_locked(root, lock)?;
        }
        decisions
    };
    Ok(decisions)
}

fn decide(
    root: &Path,
    tx: &rusqlite::Connection,
    columns: &[custom::Column],
    device: &Value,
    book: &Value,
    now: DateTime<Utc>,
    pruned: &mut crate::notes::PrunedItems,
) -> Result<Decision> {
    let mut result = Decision::default();
    let Some(uuid) = book["uuid"].as_str().filter(|s| !s.is_empty()) else {
        return Ok(result);
    };
    let mut stmt = tx
        .prepare_cached("SELECT id, title, last_modified FROM books WHERE uuid=? COLLATE NOCASE")?;
    let matches: Vec<(i64, String, String)> = stmt
        .query_map([uuid], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let (id, modified) = match matches.as_slice() {
        [] => return Ok(result),
        [(id, _, modified)] => (*id, modified.clone()),
        many => {
            // Multiple library rows share this UUID (e.g., imported/moved from another
            // tool). Disambiguate strictly within the UUID-matching set using
            // application_id or exact case-insensitive title; never guess blindly.
            let app_id = book["application_id"].as_i64();
            let dev_title = book["title"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let by_app = app_id.and_then(|aid| many.iter().find(|(id, _, _)| *id == aid));
            let by_title = if by_app.is_none() {
                dev_title.and_then(|t| {
                    let needle = t.to_lowercase();
                    let matching: Vec<_> = many
                        .iter()
                        .filter(|(_, bt, _)| bt.trim().to_lowercase() == needle)
                        .collect();
                    (matching.len() == 1).then(|| matching[0])
                })
            } else {
                None
            };
            let Some((id, _, modified)) = by_app.or(by_title) else {
                result.warnings.push(format!(
                    "Multiple books in this library share UUID {uuid}; skipping sync to avoid updating the wrong book."
                ));
                return Ok(result);
            };
            (*id, modified.clone())
        }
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
            crate::metadata::apply(tx, id, &writes, pruned)?;
            result.changed = true;
        }
    }
    result.metadata_due = force
        || result.changed
        || timestamp(&modified).map(|t| t.timestamp())
            != datetime_str(&book["last_modified"])
                .and_then(timestamp)
                .map(|t| t.timestamp());
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn read_date_sync_compares_full_timestamps_and_parses_naive_local_times() {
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

        // Equivalent UTC instant in another timezone offset must not trigger a write.
        let same_instant = json!({
            "uuid": uuid,
            "last_modified": last_mod,
            "_sync_type_": 2,
            "_last_read_date_": "2026-03-10T03:15:00-05:00",
        });
        let decision = synchronize(lib.path(), None, &device, &same_instant, Utc::now()).unwrap();
        assert!(!decision.changed);
        assert!(!decision.marked);

        // Same calendar date with a different time of day must trigger a write (Calibre 9.21 parity).
        let later_same_day = json!({
            "uuid": uuid,
            "last_modified": last_mod,
            "_sync_type_": 2,
            "_last_read_date_": "2026-03-10T22:45:30+00:00",
        });
        let decision = synchronize(lib.path(), None, &device, &later_same_day, Utc::now()).unwrap();
        assert!(decision.changed);
        assert!(decision.marked);
        let updated = crate::metadata(lib.path(), id).unwrap();
        assert_eq!(updated["#readdate"], "2026-03-10 22:45:30+00:00");
        let updated_mod = updated["last_modified"].as_str().unwrap().to_owned();

        // Naive timestamp is parsed in local timezone and converted to UTC.
        let naive =
            NaiveDateTime::parse_from_str("2026-03-11 14:20:00", "%Y-%m-%d %H:%M:%S").unwrap();
        let expected_utc = local_naive_to_utc(naive);
        let naive_payload = json!({
            "uuid": uuid,
            "last_modified": updated_mod,
            "_sync_type_": 2,
            "_last_read_date_": "2026-03-11 14:20:00",
        });
        let decision = synchronize(lib.path(), None, &device, &naive_payload, Utc::now()).unwrap();
        assert!(decision.changed);
        let updated2 = crate::metadata(lib.path(), id).unwrap();
        assert_eq!(
            updated2["#readdate"],
            expected_utc.format("%Y-%m-%d %H:%M:%S+00:00").to_string()
        );
        let updated_mod2 = updated2["last_modified"].as_str().unwrap().to_owned();

        // Mode 3 and mode 2 with null reader on a populated column force metadata_due without writing.
        for payload in [
            json!({
                "uuid": uuid,
                "last_modified": updated_mod2,
                "_sync_type_": 3,
                "_last_read_date_": "2026-03-12T00:00:00+00:00",
            }),
            json!({
                "uuid": uuid,
                "last_modified": updated_mod2,
                "_sync_type_": 2,
                "_last_read_date_": null,
            }),
        ] {
            let decision = synchronize(lib.path(), None, &device, &payload, Utc::now()).unwrap();
            assert!(!decision.changed);
            assert!(decision.metadata_due);
        }
    }

    #[cfg(unix)]
    #[test]
    fn naive_timestamps_respect_local_timezone_and_dst_transitions() {
        if !crate::run_in_subprocess(
            "wireless_sync::tests::naive_timestamps_respect_local_timezone_and_dst_transitions",
            "BINDERY_WIRELESS_TZ_CHILD",
            |cmd| {
                cmd.env("TZ", "America/New_York");
            },
        ) {
            return;
        }
        // Standard winter EST (UTC-5): 2026-01-15 10:00:00 local == 15:00:00Z.
        assert_eq!(
            timestamp("2026-01-15 10:00:00").unwrap().to_rfc3339(),
            "2026-01-15T15:00:00+00:00"
        );
        // Summer EDT (UTC-4): 2026-07-15 10:00:00 local == 14:00:00Z.
        assert_eq!(
            timestamp("2026-07-15T10:00:00").unwrap().to_rfc3339(),
            "2026-07-15T14:00:00+00:00"
        );
        // Non-existent spring-forward DST gap (2026-03-08 02:30:00 in America/New_York) must not fail.
        assert_eq!(
            timestamp("2026-03-08 02:30:00").unwrap().to_rfc3339(),
            "2026-03-08T07:30:00+00:00"
        );
        // Ambiguous fall-back DST hour (2026-11-01 01:30:00 in America/New_York) resolves cleanly.
        assert!(timestamp("2026-11-01 01:30:00").is_some());
    }
}
