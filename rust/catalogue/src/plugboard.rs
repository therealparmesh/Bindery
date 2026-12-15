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
        let escape_names = field == "authors"
            || (field.starts_with('#')
                && output["user_metadata"]
                    .get(field)
                    .and_then(Value::as_object)
                    .is_some_and(|meta| {
                        let is_mult = meta.get("is_multiple").is_some_and(is_multiple_value)
                            || meta.get("is_multiple2").is_some_and(is_multiple_value);
                        is_mult
                            && meta
                                .get("display")
                                .and_then(|d| d.get("is_names"))
                                .and_then(Value::as_bool)
                                == Some(true)
                    }));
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
                "pubdate" | "timestamp" | "last_modified" => format_datetime(v),
                "authors" | "author" => book["authors"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|s| {
                        if escape_names {
                            Cow::Owned(s.replace('&', "&&"))
                        } else {
                            Cow::Borrowed(s)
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
                _ if custom_def.is_some_and(|d| d["datatype"] == "datetime") => format_datetime(v),
                _ if custom_def.is_some_and(|d| d["datatype"] == "rating") => v
                    .as_f64()
                    .filter(|n| *n > 0.)
                    .map(|n| (n / 2.0).to_string())
                    .unwrap_or_default(),
                _ => match v {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.as_f64().unwrap_or_default().to_string(),
                    Value::Array(xs) => {
                        let is_names = custom_def.is_some_and(|d| d["display"]["is_names"] == true);
                        let sep = if is_names { " & " } else { ", " };
                        xs.iter()
                            .filter_map(Value::as_str)
                            .map(|s| {
                                if is_names && escape_names {
                                    Cow::Owned(s.replace('&', "&&"))
                                } else {
                                    Cow::Borrowed(s)
                                }
                            })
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
            let mut stored_value = Value::String(value.clone());
            if let Some(meta) = output
                .get_mut("user_metadata")
                .and_then(Value::as_object_mut)
                .and_then(|m| m.get_mut(field))
                .and_then(Value::as_object_mut)
            {
                let is_mult = meta.get("is_multiple").is_some_and(is_multiple_value)
                    || meta.get("is_multiple2").is_some_and(is_multiple_value);
                if is_mult {
                    let is_names = meta
                        .get("display")
                        .and_then(|d| d.get("is_names"))
                        .and_then(Value::as_bool)
                        == Some(true);
                    let items: Vec<String> = if is_names {
                        bindery_formats::split_authors(&value)
                    } else {
                        let sep = meta
                            .get("is_multiple")
                            .and_then(|m| m.get("ui_to_list"))
                            .and_then(Value::as_str)
                            .or_else(|| {
                                meta.get("is_multiple2")
                                    .and_then(|m| m.get("ui_to_list"))
                                    .and_then(Value::as_str)
                            })
                            .filter(|s| !s.is_empty())
                            .unwrap_or(",");
                        value
                            .split(sep)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .collect()
                    };
                    stored_value = json!(items);
                }
                meta.insert("#value#".into(), stored_value.clone());
                wrote_user_metadata = true;
            }
            if !wrote_user_metadata || output.get(field).is_some() {
                output[field] = stored_value;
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

fn format_datetime(v: &Value) -> String {
    match v
        .as_str()
        .or_else(|| v.get("__value__").and_then(Value::as_str))
    {
        Some(s) if !crate::is_undefined_datetime(s) => s.to_owned(),
        _ => String::new(),
    }
}

fn is_multiple_value(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::String(s) => !s.is_empty(),
        Value::Object(o) => !o.is_empty(),
        _ => false,
    }
}

pub const DESTINATIONS: &[&str] = &[
    "authors",
    "author_sort",
    "language",
    "pubdate",
    "publisher",
    "series",
    "series_index",
    "tags",
    "title",
    "title_sort",
    "comments",
];

fn is_valid_destination(field: &str) -> bool {
    if DESTINATIONS.contains(&field) {
        return true;
    }
    if let Some(label) = field.strip_prefix('#') {
        let mut chars = label.chars();
        return chars.next().is_some_and(|c| c.is_lowercase())
            && chars.all(|c| c.is_lowercase() || c.is_numeric() || c == '_');
    }
    false
}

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
        .any(|(s, field)| s.trim().is_empty() || !is_valid_destination(field))
    {
        return Err(format!(
            "Enter a template and a destination field ({}, or #custom)",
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

    #[test]
    fn save_accepts_pubdate_and_custom_columns_and_apply_splits_multiple_custom() {
        let root = tempfile::tempdir().unwrap();
        crate::create(root.path()).unwrap();
        let rules = vec![
            ("{pubdate}".to_owned(), "pubdate".to_owned()),
            ("Sci-Fi, Classic".to_owned(), "#genres".to_owned()),
            ("Alice & Bob && Co".to_owned(), "#editors".to_owned()),
        ];
        save(root.path(), "epub", "any device", &Value::Null, rules).unwrap();
        // Invalid custom destination names are still rejected.
        assert!(
            save(
                root.path(),
                "epub",
                "other",
                &Value::Null,
                vec![("{title}".into(), "#Bad-Name".into())]
            )
            .is_err()
        );
        assert!(
            save(
                root.path(),
                "epub",
                "other",
                &Value::Null,
                vec![("{title}".into(), "#".into())]
            )
            .is_err()
        );

        let boards = for_library(root.path()).unwrap();
        let book = json!({
            "title": "Dune",
            "pubdate": "1965-08-01",
            "user_metadata": {
                "#genres": {
                    "datatype": "text",
                    "is_multiple": {"ui_to_list": ",", "list_to_ui": ", ", "cache_to_list": "|"},
                    "display": {"is_names": false},
                    "#value#": []
                },
                "#editors": {
                    "datatype": "text",
                    "is_multiple": {"ui_to_list": "&", "list_to_ui": " & ", "cache_to_list": "|"},
                    "display": {"is_names": true},
                    "#value#": []
                }
            }
        });
        let out = apply(&book, &boards, "epub", "any device").unwrap();
        assert_eq!(out["pubdate"], "1965-08-01");
        assert_eq!(
            out["user_metadata"]["#genres"]["#value#"],
            json!(["Sci-Fi", "Classic"])
        );
        assert_eq!(
            out["user_metadata"]["#editors"]["#value#"],
            json!(["Alice", "Bob & Co"])
        );
    }

    #[test]
    fn datetime_fields_filter_sentinels_and_preserve_real_dates() {
        let boards = json!({
            "epub": {
                "any device": [
                    ["{title}{pubdate:| (|)}", "title"],
                    ["{timestamp}", "publisher"],
                    ["{date}", "author_sort"],
                    ["{last_modified}", "title_sort"],
                    ["{#read_at}", "comments"]
                ]
            }
        });
        for sentinel in [
            json!("0101-01-01 00:00:00+00:00"),
            json!("0101-01-01T00:00:00Z"),
            json!("0100-12-31T18:00:00-06:00"),
            json!("None"),
            json!("none"),
            json!(""),
            json!({"__class__": "datetime.datetime", "__value__": "0101-01-01T00:00:00+00:00"}),
            json!({"__class__": "datetime.datetime", "__value__": "0100-12-31T18:00:00-06:00"}),
        ] {
            let book = json!({
                "title": "Dune",
                "pubdate": sentinel,
                "timestamp": sentinel,
                "last_modified": sentinel,
                "user_metadata": {
                    "#read_at": {"datatype": "datetime", "#value#": sentinel}
                }
            });
            let out = apply(&book, &boards, "epub", "any device").unwrap();
            assert_eq!(out["title"], "Dune");
            assert_eq!(out["publisher"], "");
            assert_eq!(out["author_sort"], "");
            assert_eq!(out["title_sort"], "");
            assert_eq!(out["comments"], "");
        }

        let real = json!({
            "title": "Dune",
            "pubdate": "1965-08-01 00:00:00+00:00",
            "timestamp": {"__class__": "datetime.datetime", "__value__": "2024-05-01T12:00:00+00:00"},
            "last_modified": "2024-06-02 08:30:00+00:00",
            "user_metadata": {
                "#read_at": {
                    "datatype": "datetime",
                    "#value#": {"__class__": "datetime.datetime", "__value__": "2025-01-15T00:00:00+00:00"}
                }
            }
        });
        let out = apply(&real, &boards, "epub", "any device").unwrap();
        assert_eq!(out["title"], "Dune (1965-08-01 00:00:00+00:00)");
        assert_eq!(out["publisher"], "2024-05-01T12:00:00+00:00");
        assert_eq!(out["author_sort"], "2024-05-01T12:00:00+00:00");
        assert_eq!(out["title_sort"], "2024-06-02 08:30:00+00:00");
        assert_eq!(out["comments"], "2025-01-15T00:00:00+00:00");
    }

    #[test]
    fn is_names_ampersand_escaping_preserves_names_and_non_name_display() {
        let boards = json!({
            "epub": {
                "any device": [
                    ["{authors}", "#editors"],
                    ["{#editors}", "authors"],
                    ["{authors}", "title"],
                    ["{#editors}", "publisher"]
                ]
            }
        });
        let book = json!({
            "title": "Dune",
            "authors": ["Bob & Co"],
            "user_metadata": {
                "#editors": {
                    "datatype": "text",
                    "is_multiple": {"ui_to_list": "&", "list_to_ui": " & ", "cache_to_list": "|"},
                    "display": {"is_names": true},
                    "#value#": ["Alice", "Carol & Sons"]
                }
            }
        });
        let out = apply(&book, &boards, "epub", "any device").unwrap();
        assert_eq!(
            out["user_metadata"]["#editors"]["#value#"],
            json!(["Bob & Co"])
        );
        assert_eq!(out["authors"], json!(["Alice", "Carol & Sons"]));
        assert_eq!(out["title"], "Bob & Co");
        assert_eq!(out["publisher"], "Alice & Carol & Sons");
    }

    #[test]
    fn non_multiple_is_names_custom_column_does_not_double_ampersand() {
        let boards = json!({
            "epub": {
                "any device": [
                    ["{authors}", "#single_name"],
                    ["{#editors}", "#single_editor"]
                ]
            }
        });
        let book = json!({
            "title": "Dune",
            "authors": ["Bob & Co"],
            "user_metadata": {
                "#editors": {
                    "datatype": "text",
                    "is_multiple": {"ui_to_list": "&", "list_to_ui": " & ", "cache_to_list": "|"},
                    "display": {"is_names": true},
                    "#value#": ["Alice", "Carol & Sons"]
                },
                "#single_name": {
                    "datatype": "text",
                    "is_multiple": {},
                    "display": {"is_names": true},
                    "#value#": ""
                },
                "#single_editor": {
                    "datatype": "text",
                    "display": {"is_names": true},
                    "#value#": ""
                }
            }
        });
        let out = apply(&book, &boards, "epub", "any device").unwrap();
        assert_eq!(
            out["user_metadata"]["#single_name"]["#value#"],
            json!("Bob & Co")
        );
        assert_eq!(
            out["user_metadata"]["#single_editor"]["#value#"],
            json!("Alice & Carol & Sons")
        );
    }
}
