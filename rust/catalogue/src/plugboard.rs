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
fn is_multiple_custom(meta: &serde_json::Map<String, Value>) -> bool {
    meta.get("is_multiple")
        .is_some_and(crate::custom::is_multiple_value)
        || meta
            .get("is_multiple2")
            .is_some_and(crate::custom::is_multiple_value)
}

fn fmt_sidx(v: &Value) -> String {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
        .filter(|n| n.is_finite())
        .map(|n| {
            format!("{n:.2}")
                .trim_end_matches('0')
                .trim_end_matches('.')
                .to_string()
        })
        .unwrap_or_default()
}

fn coerce_custom_value(datatype: &str, value: &str) -> Value {
    let trimmed = value.trim();
    match datatype {
        "int" => trimmed
            .parse::<i64>()
            .ok()
            .or_else(|| {
                trimmed
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .map(|n| n.trunc() as i64)
            })
            .map_or(Value::Null, |n| json!(n)),
        "float" => trimmed
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .map_or(Value::Null, |n| json!(n)),
        "rating" => trimmed
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite() && *n > 0.0)
            .map_or(Value::Null, |n| {
                let raw = if n <= 5.0 {
                    (n * 2.0).round() as i64
                } else {
                    n.round().clamp(0.0, 10.0) as i64
                };
                json!(raw)
            }),
        "bool" => match trimmed.to_ascii_lowercase().as_str() {
            "yes" | "true" | "1" => Value::Bool(true),
            "no" | "false" | "0" => Value::Bool(false),
            _ => Value::Null,
        },
        "datetime" => {
            if trimmed.is_empty() || crate::is_undefined_datetime(trimmed) {
                Value::Null
            } else {
                Value::String(trimmed.to_owned())
            }
        }
        _ => Value::String(value.to_owned()),
    }
}

/// Each expression sees the original edition, including when an earlier rule changed a field.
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
                        is_multiple_custom(meta)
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
                && let Some(meta) = book["user_metadata"].get(base)
                && meta["datatype"] == "series"
            {
                if meta["#value#"].as_str().is_none_or(|s| s.trim().is_empty()) {
                    return Ok(String::new());
                }
                let raw_idx = book.get(&key).unwrap_or(&meta["#extra#"]);
                return Ok(fmt_sidx(raw_idx));
            }
            let v = book
                .get(&key)
                .unwrap_or(&book["user_metadata"][&key]["#value#"]);
            Ok(match key.as_str() {
                "title" | "series" => v.as_str().unwrap_or_default().into(),
                "series_index" if book["series"].as_str().is_none_or(|s| s.trim().is_empty()) => {
                    String::new()
                }
                "series_index" => fmt_sidx(v),
                "rating" => v
                    .as_f64()
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
                    .filter(|n| n.is_finite() && *n > 0.)
                    .map(|n| n.clamp(0.0, 5.0).to_string())
                    .unwrap_or_default(),
                "pubdate" => format_datetime(v, "%b %Y", true),
                "timestamp" | "last_modified" => {
                    format_datetime(v, "%d %b %Y", key == "last_modified")
                }
                "authors" | "author" => {
                    let authors = book["authors"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str);
                    if escape_names {
                        bindery_formats::join_authors(authors)
                    } else {
                        authors.collect::<Vec<_>>().join(" & ")
                    }
                }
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
                    format_datetime(v, "%d %b %Y", true)
                }
                _ if custom_def.is_some_and(|d| d["datatype"] == "rating") => v
                    .as_f64()
                    .filter(|n| n.is_finite() && *n > 0.)
                    .map(|n| (n / 2.0).clamp(0.0, 5.0).to_string())
                    .unwrap_or_default(),
                _ => match v {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.as_f64().unwrap_or_default().to_string(),
                    Value::Array(xs) => {
                        let is_names = custom_def.is_some_and(|d| d["display"]["is_names"] == true);
                        let items = xs.iter().filter_map(Value::as_str);
                        if is_names && escape_names {
                            bindery_formats::join_authors(items)
                        } else {
                            items
                                .collect::<Vec<_>>()
                                .join(if is_names { " & " } else { ", " })
                        }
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
        let value = ctx
            .render(template)
            .unwrap_or_else(|_| "PLUGBOARD TEMPLATE ERROR".to_owned());
        if matches!(field, "language" | "languages") {
            let langs: Vec<_> = value
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("und"))
                .collect();
            output["languages"] = json!(langs);
            continue;
        }
        if field.starts_with('#') {
            if let Some(base) = field.strip_suffix("_index")
                && let Some(meta) = output
                    .get_mut("user_metadata")
                    .and_then(Value::as_object_mut)
                    .and_then(|m| m.get_mut(base))
                    .and_then(Value::as_object_mut)
                && meta.get("datatype").and_then(Value::as_str) == Some("series")
            {
                let idx_val = value
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .map_or(Value::Null, |n| json!(n));
                meta.insert("#extra#".into(), idx_val.clone());
                if output.get(field).is_some() {
                    output[field] = idx_val;
                }
                continue;
            }
            let mut wrote_user_metadata = false;
            let mut stored_value = Value::String(value.clone());
            if let Some(meta) = output
                .get_mut("user_metadata")
                .and_then(Value::as_object_mut)
                .and_then(|m| m.get_mut(field))
                .and_then(Value::as_object_mut)
            {
                if is_multiple_custom(meta) {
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
                } else if let Some(datatype) = meta.get("datatype").and_then(Value::as_str) {
                    stored_value = coerce_custom_value(datatype, &value);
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
            "series_index" => value
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite())
                .map_or(Value::Null, |n| json!(n)),
            "rating" => value
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite() && *n > 0.0)
                .map_or(Value::Null, |n| json!(n.clamp(0.0, 5.0))),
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

fn format_datetime(v: &Value, fmt: &str, preserve_utc_midnight: bool) -> String {
    let Some(s) = v
        .as_str()
        .or_else(|| v.get("__value__").and_then(Value::as_str))
    else {
        return String::new();
    };
    if crate::is_undefined_datetime(s) {
        return String::new();
    }
    if let Some((utc, utc_midnight)) = crate::metadata::parse_utc_preserving_midnight(s) {
        if preserve_utc_midnight && utc_midnight {
            return utc.format(fmt).to_string();
        }
        return utc.with_timezone(&chrono::Local).format(fmt).to_string();
    }
    s.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply<'a>(
        book: &'a Value,
        boards: &Value,
        format: &str,
        device: &str,
    ) -> Result<Cow<'a, Value>> {
        apply_with_stored(book, boards, format, device, None)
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

        let plural_boards = json!({
            "epub": { "any device": [["deu, spa, und", "languages"]] }
        });
        let out3 = apply(&book_without_um, &plural_boards, "epub", "save_to_disk").unwrap();
        assert_eq!(out3["languages"], json!(["deu", "spa"]));
    }

    #[test]
    fn apply_handles_pubdate_and_splits_multiple_custom_columns() {
        let boards = json!({
            "epub": {
                "any device": [
                    ["{pubdate}", "pubdate"],
                    ["Sci-Fi, Classic", "#genres"],
                    ["Alice & Bob && Co", "#editors"]
                ]
            }
        });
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
        assert_eq!(out["pubdate"], "Aug 1965");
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
        assert_eq!(out["title"], "Dune (Aug 1965)");
        assert_eq!(out["publisher"], "01 May 2024");
        assert_eq!(out["author_sort"], "01 May 2024");
        assert_eq!(out["title_sort"], "02 Jun 2024");
        assert_eq!(out["comments"], "15 Jan 2025");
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

    #[test]
    fn custom_series_index_formats_via_fmt_sidx_and_blanks_when_series_empty() {
        let boards = json!({
            "epub": {
                "any device": [
                    ["{#arc_index}", "title"],
                    ["{#empty_arc_index}", "publisher"]
                ]
            }
        });
        let book = json!({
            "title": "Orig",
            "authors": ["Author"],
            "#arc": "Arrakis",
            "#arc_index": 3.0,
            "#empty_arc": "",
            "#empty_arc_index": 2.0,
            "user_metadata": {
                "#arc": {
                    "datatype": "series",
                    "#value#": "Arrakis",
                    "#extra#": 3.0
                },
                "#empty_arc": {
                    "datatype": "series",
                    "#value#": null,
                    "#extra#": 2.0
                }
            }
        });
        let out = apply(&book, &boards, "epub", "any device").unwrap();
        assert_eq!(out["title"], "3");
        assert_eq!(out["publisher"], "");
    }
}
