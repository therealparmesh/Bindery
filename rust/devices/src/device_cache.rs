//! Calibre metadata.calibre entries shared by mounted readers and MTP.
use bindery_formats::BookMetadata;
use serde_json::{Map, Value, json};
use std::{path::Path, sync::LazyLock};

// Shared by USBMS and MTP. Calibre only inspects the final template component.
pub(crate) fn filename_pattern(template: Option<&str>) -> regex::Regex {
    use std::{collections::HashSet, sync::LazyLock};
    static FIELD: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\{([^}]*)\}").unwrap());
    let template = template
        .unwrap_or("{title} - {authors}")
        .rsplit('/')
        .next()
        .unwrap_or_default();
    let mut seen = HashSet::new();
    let mut pattern = String::new();
    let mut last = 0usize;
    for caps in FIELD.captures_iter(template) {
        let full = caps.get(0).unwrap();
        pattern.push_str(&regex::escape(&template[last..full.start()]));
        let field = match &caps[1] {
            "authors" | "author_sort" => "author",
            s => s,
        };
        if matches!(
            field,
            "title" | "series" | "series_index" | "isbn" | "author"
        ) && seen.insert(field.to_owned())
        {
            pattern.push_str(&format!("(?P<{field}>.+?)"));
        } else {
            pattern.push_str("(.+?)");
        }
        last = full.end();
    }
    pattern.push_str(&regex::escape(&template[last..]));
    regex::Regex::new(&format!("{pattern}[_\\d]*$"))
        .unwrap_or_else(|_| regex::Regex::new(r"(?P<title>.+?) - (?P<author>.+?)[_\d]*$").unwrap())
}

pub(crate) fn from_filename(path: &Path, pattern: &regex::Regex) -> BookMetadata {
    let stem = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .replace('_', " ");
    let captures = pattern.captures(&stem);
    let field = |name| captures.as_ref()?.name(name).map(|m| m.as_str());
    BookMetadata {
        title: field("title").unwrap_or(&stem).to_owned(),
        authors: field("author")
            .map(bindery_formats::split_authors)
            .filter(|a| !a.is_empty())
            .unwrap_or_else(|| vec!["Unknown".into()]),
        series: field("series").map(str::to_owned),
        series_index: field("series_index").and_then(|n| n.parse().ok()),
        identifiers: field("isbn")
            .map(|isbn| ("isbn".into(), isbn.to_owned()))
            .into_iter()
            .collect(),
        ..Default::default()
    }
}

pub(crate) fn scanned(row: &mut Value, m: &BookMetadata, rel: &str, size: u64) {
    // A size change can mean the reader replaced the file with another book.
    row["uuid"] = Value::Null;
    row["application_id"] = Value::Null;
    row["lpath"] = json!(rel);
    row["size"] = json!(size);
    row["mime"] = json!(
        mime_guess::from_path(rel)
            .first_or_octet_stream()
            .essence_str()
    );
    merge_embedded(
        row,
        json!({
            "title":m.title, "authors":m.authors, "author_sort":m.author_sort, "title_sort":m.title_sort,
            "rating":m.rating, "tags":m.tags, "languages":m.languages, "publisher":m.publisher,
            "comments":m.comments, "pubdate":m.pubdate, "series":m.series, "series_index":m.series_index,
            "identifiers":m.identifiers
        }),
    );
}

static DEFAULT_FIELDS: LazyLock<Map<String, Value>> = LazyLock::new(|| {
    json!({"application_id":null,"author_sort":"Unknown","author_sort_map":{},"authors":["Unknown"],
        "book_producer":null,"comments":null,"cover":null,"db_id":null,"identifiers":{},
        "languages":[],"last_modified":"None","link_maps":{},"lpath":"","mime":null,"pages":null,
        "pubdate":"None","publication_type":null,"publisher":null,"rating":null,"rights":null,
        "series":null,"series_index":null,"size":null,"tags":[],"thumbnail":null,"timestamp":"None",
        "title":"Unknown","title_sort":null,"user_categories":{},"user_metadata":{},"uuid":null})
    .as_object()
    .cloned()
    .expect("default device_cache record must be a JSON object")
});

pub(super) fn default_fields() -> &'static Map<String, Value> {
    &DEFAULT_FIELDS
}

pub(super) fn record() -> Value {
    Value::Object(DEFAULT_FIELDS.clone())
}

pub(super) fn update(row: &mut Value, fields: &Value) {
    for key in DEFAULT_FIELDS.keys() {
        if let Some(value) = fields.get(key).filter(|v| !v.is_null()) {
            row[key] = value.clone();
        }
    }
    if let Some(columns) = row["user_metadata"].as_object_mut() {
        for column in columns
            .values_mut()
            .filter(|v| v.is_object() && v.get("is_multiple2").is_none_or(Value::is_null))
        {
            if column["is_multiple"]
                .as_object()
                .is_some_and(|o| !o.is_empty())
            {
                column["is_multiple2"] = column["is_multiple"].clone();
                column["is_multiple"] = json!(if column["datatype"] == "composite" {
                    ","
                } else {
                    "|"
                });
            } else if let Some(sep) = column["is_multiple"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
            {
                let is_names = column["display"]["is_names"].as_bool().unwrap_or(false);
                let (ui_to_list, list_to_ui) = if is_names || sep == "&" {
                    ("&", " & ")
                } else {
                    (",", ", ")
                };
                column["is_multiple2"] = json!({
                    "cache_to_list": sep,
                    "ui_to_list": ui_to_list,
                    "list_to_ui": list_to_ui,
                });
            } else {
                column["is_multiple2"] = json!({});
                column["is_multiple"] = Value::Null;
            }
        }
    }
}

pub(super) fn merge_embedded(row: &mut Value, mut metadata: Value) {
    if let Some(tags) = metadata["tags"].as_array() {
        let mut joined = row["tags"].as_array().cloned().unwrap_or_default();
        for tag in tags {
            if let Some(existing) = joined.iter_mut().find(|s| {
                s.as_str()
                    .zip(tag.as_str())
                    .is_some_and(|(a, b)| a.to_lowercase() == b.to_lowercase())
            }) {
                *existing = tag.clone();
            } else {
                joined.push(tag.clone());
            }
        }
        metadata["tags"] = json!(joined);
    }
    let mut ids = row["identifiers"].as_object().cloned().unwrap_or_default();
    if let Some(new) = metadata["identifiers"].as_object() {
        ids.extend(new.clone());
    }
    metadata["identifiers"] = json!(ids);
    if metadata["languages"].as_array().is_some_and(Vec::is_empty) {
        metadata["languages"] = Value::Null;
    }
    if metadata["authors"] == json!(["Unknown"]) && row["authors"] != metadata["authors"] {
        metadata["authors"] = Value::Null;
    }
    if metadata["comments"]
        .as_str()
        .map(str::len)
        .unwrap_or_default()
        <= row["comments"].as_str().map(str::len).unwrap_or_default()
    {
        metadata["comments"] = Value::Null;
    }
    update(row, &metadata);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_scalar_is_multiple_synthesizes_is_multiple2() {
        let mut row = record();
        update(
            &mut row,
            &json!({
                "user_metadata": {
                    "#tags2": {
                        "datatype": "text",
                        "is_multiple": "|",
                        "display": {},
                        "#value#": ["sci-fi", "classic"]
                    },
                    "#coauthors": {
                        "datatype": "text",
                        "is_multiple": "&",
                        "display": { "is_names": true },
                        "#value#": ["Alice", "Bob"]
                    },
                    "#single": {
                        "datatype": "text",
                        "is_multiple": null,
                        "#value#": "only"
                    }
                }
            }),
        );
        assert_eq!(row["user_metadata"]["#tags2"]["is_multiple"], "|");
        assert_eq!(
            row["user_metadata"]["#tags2"]["is_multiple2"],
            json!({"cache_to_list": "|", "ui_to_list": ",", "list_to_ui": ", "})
        );
        assert_eq!(row["user_metadata"]["#coauthors"]["is_multiple"], "&");
        assert_eq!(
            row["user_metadata"]["#coauthors"]["is_multiple2"],
            json!({"cache_to_list": "&", "ui_to_list": "&", "list_to_ui": " & "})
        );
        assert_eq!(row["user_metadata"]["#single"]["is_multiple"], Value::Null);
        assert_eq!(row["user_metadata"]["#single"]["is_multiple2"], json!({}));

        // Explicit "is_multiple2": null with legacy scalar "is_multiple" must also synthesize.
        let mut row_null = record();
        update(
            &mut row_null,
            &json!({
                "user_metadata": {
                    "#legacy_null": {
                        "datatype": "text",
                        "is_multiple": "|",
                        "is_multiple2": null,
                        "display": {},
                        "#value#": ["a", "b"]
                    },
                    "#keep_existing": {
                        "datatype": "text",
                        "is_multiple": "|",
                        "is_multiple2": {"cache_to_list": ";", "ui_to_list": ";", "list_to_ui": "; "},
                        "display": {},
                        "#value#": ["x"]
                    }
                }
            }),
        );
        assert_eq!(
            row_null["user_metadata"]["#legacy_null"]["is_multiple2"],
            json!({"cache_to_list": "|", "ui_to_list": ",", "list_to_ui": ", "})
        );
        assert_eq!(
            row_null["user_metadata"]["#keep_existing"]["is_multiple2"],
            json!({"cache_to_list": ";", "ui_to_list": ";", "list_to_ui": "; "})
        );
    }
}
