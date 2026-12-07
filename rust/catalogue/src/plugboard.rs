//! Library-defined metadata transformations for an outgoing copy.
use crate::{Result, template::Context};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};
use std::{borrow::Cow, path::Path};

pub fn read(db: &Connection) -> Result<Value> {
    let raw: Option<String> = db
        .query_row(
            "SELECT val FROM preferences WHERE key='plugboards'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    Ok(match raw {
        Some(s) => serde_json::from_str(&s)?,
        None => json!({}),
    })
}
pub fn for_library(root: &Path) -> Result<Value> {
    read(&crate::connect_read(root)?)
}

fn select<'a>(boards: &'a Value, format: &str, device: &str) -> Option<&'a Vec<Value>> {
    for family in [&format.to_lowercase(), "any format"] {
        let devices = &boards[family];
        if let Some(ops) = devices
            .get(device)
            .or_else(|| devices.get("any device"))
            .and_then(Value::as_array)
            .filter(|v| !v.is_empty())
        {
            return Some(ops);
        }
    }
    None
}
/// Each expression sees the original edition, including when an earlier rule changed a field.
pub fn apply<'a>(
    book: &'a Value,
    boards: &Value,
    format: &str,
    device: &str,
) -> Result<Cow<'a, Value>> {
    apply_with_stored(book, boards, format, device, None)
}
pub fn apply_with_stored<'a>(
    book: &'a Value,
    boards: &Value,
    format: &str,
    device: &str,
    stored: Option<&crate::template::Stored>,
) -> Result<Cow<'a, Value>> {
    let Some(ops) = select(boards, format, device) else {
        return Ok(Cow::Borrowed(book));
    };
    let mut output = book.clone();
    for op in ops {
        let Some(template) = op[0].as_str() else {
            continue;
        };
        let Some(field) = op[1].as_str() else {
            continue;
        };
        let escape_authors = field == "authors";
        let lookup = |key: &str| -> Result<String> {
            let key = match key.to_lowercase().as_str() {
                "date" => "timestamp".to_owned(),
                other => other.to_owned(),
            };
            let custom_def = if key.starts_with('#') {
                Some(&book["user_metadata"][&key])
            } else {
                None
            };
            if let Some(base) = key.strip_suffix("_index")
                && base.starts_with('#')
                && book.get(&key).is_none()
                && let Some(meta) = book["user_metadata"].get(base)
                && meta["datatype"] == "series"
            {
                if meta["#value#"].as_str().is_none_or(|s| s.trim().is_empty()) {
                    return Ok(String::new());
                }
                return Ok(match &meta["#extra#"] {
                    Value::Number(n) => n.as_f64().unwrap_or_default().to_string(),
                    Value::String(s) => s.clone(),
                    _ => String::new(),
                });
            }
            let v = book
                .get(&key)
                .unwrap_or(&book["user_metadata"][&key]["#value#"]);
            Ok(match key.as_str() {
                "title" | "series" => v.as_str().unwrap_or_default().into(),
                "series_index" if book["series"].as_str().is_none_or(|s| s.trim().is_empty()) => {
                    String::new()
                }
                "rating" => v
                    .as_f64()
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
                    .filter(|n| *n > 0.)
                    .map(|n| n.to_string())
                    .unwrap_or_default(),
                "authors" | "author" => book["authors"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|s| {
                        if escape_authors {
                            s.replace('&', "&&")
                        } else {
                            s.to_owned()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" & "),
                "tags" | "tag" => {
                    let mut v: Vec<_> = book["tags"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect();
                    v.sort_by_cached_key(|s| deunicode::deunicode(s).to_lowercase());
                    v.join(", ")
                }
                "identifiers" => book["identifiers"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter_map(|(k, v)| Some(format!("{k}:{}", v.as_str()?)))
                    .collect::<Vec<_>>()
                    .join(", "),
                "id" => book["id"]
                    .as_i64()
                    .or_else(|| book["application_id"].as_i64())
                    .map(|i| i.to_string())
                    .unwrap_or_default(),
                "isbn" => book["identifiers"]["isbn"]
                    .as_str()
                    .unwrap_or_default()
                    .into(),
                _ if custom_def.is_some_and(|d| d["datatype"] == "datetime") => {
                    match v
                        .as_str()
                        .or_else(|| v.get("__value__").and_then(Value::as_str))
                    {
                        Some(s) if !s.is_empty() && s != "None" && !s.starts_with("0101-01-01") => {
                            s.to_owned()
                        }
                        _ => String::new(),
                    }
                }
                _ if custom_def.is_some_and(|d| d["datatype"] == "rating") => v
                    .as_f64()
                    .filter(|n| *n > 0.)
                    .map(|n| (n / 2.0).to_string())
                    .unwrap_or_default(),
                _ => match v {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.as_f64().unwrap_or_default().to_string(),
                    Value::Array(xs) => {
                        let sep = if custom_def.is_some_and(|d| d["display"]["is_names"] == true) {
                            " & "
                        } else {
                            ", "
                        };
                        xs.iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(sep)
                    }
                    Value::Bool(b) => if *b { "Yes" } else { "No" }.into(),
                    _ => String::new(),
                },
            })
        };
        let ctx = Context {
            metadata: book,
            stored,
            field: &lookup,
        };
        let value = ctx.render(template)?;
        if field == "language" {
            let langs: Vec<_> = value
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("und"))
                .collect();
            output["languages"] = json!(langs);
            continue;
        }
        if field.starts_with('#') {
            let mut wrote_user_metadata = false;
            if let Some(meta) = output
                .get_mut("user_metadata")
                .and_then(Value::as_object_mut)
                .and_then(|m| m.get_mut(field))
                .and_then(Value::as_object_mut)
            {
                meta.insert("#value#".into(), Value::String(value.clone()));
                wrote_user_metadata = true;
            }
            if !wrote_user_metadata || output.get(field).is_some() {
                output[field] = value.into();
            }
            continue;
        }
        output[field] = match field {
            "series_index" => value.parse::<f64>().ok().map_or(Value::Null, |n| json!(n)),
            "authors" => json!(bindery_formats::split_authors(&value)),
            "tags" => json!(
                value
                    .split(',')
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .collect::<Vec<_>>()
            ),
            _ => value.into(),
        };
    }
    Ok(Cow::Owned(output))
}

pub const DESTINATIONS: &[&str] = &[
    "authors",
    "author_sort",
    "language",
    "publisher",
    "series",
    "series_index",
    "tags",
    "title",
    "title_sort",
    "comments",
];

/// Only replace the selected combination of format and reader. Retain concurrent edits to other combinations.
pub fn save(
    root: &Path,
    format: &str,
    device: &str,
    expected: &Value,
    rules: Vec<(String, String)>,
) -> Result<()> {
    if format.is_empty() || device.is_empty() {
        return Err("Choose a format and a destination".into());
    }
    if rules
        .iter()
        .any(|(s, field)| s.trim().is_empty() || !DESTINATIONS.contains(&field.as_str()))
    {
        return Err(format!(
            "Enter a template and a destination field ({})",
            DESTINATIONS.join(", ")
        )
        .into());
    }
    crate::journal::recover(root)?;
    let _lock = crate::journal::LibraryLock::take(root)?;
    let mut db = crate::connect(root)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut all = read(&tx)?;
    if &all[format][device] != expected {
        return Err("These rules changed in another window. Reopen them before saving.".into());
    }
    if rules.is_empty() {
        if let Some(devices) = all[format].as_object_mut() {
            devices.remove(device);
            if devices.is_empty()
                && let Some(map) = all.as_object_mut()
            {
                map.remove(format);
            }
        }
    } else {
        all[format][device] = json!(rules);
    }
    tx.execute(
        "INSERT OR REPLACE INTO preferences(key,val) VALUES('plugboards',?)",
        [serde_json::to_string(&all)?],
    )?;
    tx.commit()?;
    crate::recovery::backup_settings(&db, root)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saving_rules_merges_other_destinations_and_detects_stale_edits() {
        let root = tempfile::tempdir().unwrap();
        crate::create(root.path()).unwrap();
        let title = vec![("{series} {title}".to_owned(), "title".to_owned())];
        save(
            root.path(),
            "epub",
            "FOLDER_DEVICE",
            &Value::Null,
            title.clone(),
        )
        .unwrap();
        save(
            root.path(),
            "epub",
            "save_to_disk",
            &Value::Null,
            title.clone(),
        )
        .unwrap();
        assert!(save(root.path(), "epub", "FOLDER_DEVICE", &Value::Null, vec![]).is_err());
        let expected = json!(title);
        save(root.path(), "epub", "FOLDER_DEVICE", &expected, vec![]).unwrap();
        let remaining = for_library(root.path()).unwrap();
        assert_eq!(remaining, json!({"epub":{"save_to_disk":expected}}));
        // Auto-synced metadata_db_prefs_backup.json reflects the committed plugboards.
        let backup: Value = serde_json::from_slice(
            &std::fs::read(root.path().join("metadata_db_prefs_backup.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(backup["plugboards"], remaining);
    }

    #[test]
    fn language_splits_comma_separated_and_custom_dest_updates_user_metadata() {
        let boards = json!({
            "epub": {
                "any device": [
                    ["eng, fra, und", "language"],
                    ["{title} Shelf", "#shelf"]
                ]
            }
        });
        let book_with_um = json!({
            "title": "Dune",
            "languages": ["eng"],
            "user_metadata": {
                "#shelf": {"datatype": "text", "#value#": "Old"}
            }
        });
        let out = apply(&book_with_um, &boards, "epub", "save_to_disk").unwrap();
        assert_eq!(out["languages"], json!(["eng", "fra"]));
        assert_eq!(out["user_metadata"]["#shelf"]["#value#"], "Dune Shelf");
        assert!(out.get("#shelf").is_none());

        let book_without_um = json!({"title": "Dune", "languages": []});
        let out2 = apply(&book_without_um, &boards, "epub", "save_to_disk").unwrap();
        assert_eq!(out2["languages"], json!(["eng", "fra"]));
        assert_eq!(out2["#shelf"], "Dune Shelf");
    }
}
