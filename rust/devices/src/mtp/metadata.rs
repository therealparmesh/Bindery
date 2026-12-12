//! Decode ebook metadata and encode stock calibre MTP JSON book records.
use super::{Entry, catalogue::transfer};
use crate::TransferBook;
use mtp_rs::{ObjectHandle, Storage};
use serde_json::{Value, json};
use std::{fs::File, io, path::Path};
pub(super) fn filename(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\\', '\0'])
}
pub(super) fn filename_pattern(template: Option<&str>) -> regex::Regex {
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

// A Kindle may keep the public metadata in a companion asset. Missing
// or unusable assets are normal for personal documents and sideloads.
async fn kindle_metadata(
    storage: &Storage,
    parent: Option<ObjectHandle>,
    stem: &str,
    path: &Path,
) -> Option<bindery_formats::BookMetadata> {
    let assets = super::kindle::directory_from(
        storage,
        parent,
        &[format!("{stem}.sdr"), "assets".into()],
        false,
    )
    .await
    .ok()??;
    let file = super::complete_listing(storage, Some(assets))
        .await
        .ok()?
        .into_iter()
        .find(|o| o.is_file() && o.filename.eq_ignore_ascii_case("metadata.kfx"))?;
    transfer(
        storage,
        file.handle,
        file.size,
        &mut File::create(path).ok()?,
    )
    .await
    .ok()?;
    bindery_formats::kfx_metadata::read(path)
        .ok()
        .filter(|m| !matches!(m.title.as_str(), "" | "metadata" | "Unknown"))
}

pub(super) async fn embedded(
    storage: &Storage,
    entry: &Entry,
    name: &str,
    pattern: &regex::Regex,
    kindle_parent: Option<Option<ObjectHandle>>,
) -> io::Result<Value> {
    let dir = tempfile::tempdir()?;
    // The reader supplies the name; only a recognized extension reaches the host filesystem.
    let extension = Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("bin");
    let path = dir.path().join(format!("mtp-content.{extension}"));
    let stem = Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(name);
    let kfx = extension.eq_ignore_ascii_case("kfx");
    let sidecar = if kfx
        && name != "metadata.kfx"
        && let Some(parent) = kindle_parent
    {
        kindle_metadata(storage, parent, stem, &path).await
    } else {
        None
    };
    let m = if let Some(metadata) = sidecar {
        metadata
    } else {
        transfer(
            storage,
            ObjectHandle(entry.id),
            entry.size,
            &mut File::create(&path)?,
        )
        .await?;
        if kfx {
            bindery_formats::kfx_metadata::read(&path).unwrap_or_default()
        } else {
            bindery_formats::read_metadata(&path).unwrap_or_default()
        }
    };
    let filename_title = stem.replace('_', " ");
    let cap = pattern.captures(&filename_title);
    let matched = |key: &str| cap.as_ref().and_then(|c| c.name(key)).map(|v| v.as_str());
    let default = filename_title.split_once(" - ");
    let fallback_title = matched("title")
        .or_else(|| default.map(|(t, _)| t))
        .unwrap_or(&filename_title);
    let fallback_authors = matched("author")
        .or_else(|| default.map(|(_, a)| a))
        .unwrap_or("Unknown");
    let title = if m.title.is_empty() || matches!(m.title.as_str(), "Unknown" | "mtp-content") {
        fallback_title
    } else {
        &m.title
    };
    let title = if kindle_parent.is_some() {
        bindery_formats::kfx_metadata::kindle_title(stem, title)
    } else {
        title
    };
    let authors = if m.authors.is_empty() || m.authors == ["Unknown"] {
        fallback_authors.split(" & ").map(str::to_owned).collect()
    } else {
        m.authors
    };
    Ok(
        json!({"title":title, "authors":authors, "author_sort":m.author_sort, "title_sort":m.title_sort,
        "rating":m.rating, "tags":m.tags, "languages":m.languages,"publisher":m.publisher,
        "comments":m.comments, "pubdate":m.pubdate,"series":m.series.as_deref().or_else(||matched("series")),"series_index":m.series_index.or_else(||matched("series_index")?.parse().ok()),
        "identifiers":m.identifiers}),
    )
}

pub(crate) fn library_fields(book: &mut TransferBook, kindle: bool) {
    use base64::Engine;
    book.metadata["user_metadata"] = Value::Object(book.template_fields.clone());
    book.metadata["mime"] = Value::Null;
    if let Ok(Some(thumb)) =
        crate::covers::thumbnail(&book.file, None, if kindle { 500 } else { 320 }, 75)
    {
        book.metadata["thumbnail"] = json!([
            thumb.width,
            thumb.height,
            base64::engine::general_purpose::STANDARD.encode(thumb.jpeg)
        ]);
    }
}

pub(super) fn record() -> Value {
    json!({"application_id":null,"author_sort":"Unknown","author_sort_map":{},"authors":["Unknown"],
        "book_producer":null,"comments":null,"cover":null,"db_id":null,"identifiers":{},
        "languages":[],"last_modified":"None","link_maps":{},"lpath":"","mime":null,"pages":null,
        "pubdate":"None","publication_type":null,"publisher":null,"rating":null,"rights":null,
        "series":null,"series_index":null,"size":null,"tags":[],"thumbnail":null,"timestamp":"None",
        "title":"Unknown","title_sort":null,"user_categories":{},"user_metadata":{},"uuid":null})
}

pub(super) fn update(row: &mut Value, fields: &Value) {
    for key in record().as_object().unwrap().keys() {
        if let Some(value) = fields.get(key).filter(|v| !v.is_null()) {
            row[key] = value.clone();
        }
    }
    if let Some(columns) = row["user_metadata"].as_object_mut() {
        for column in columns
            .values_mut()
            .filter(|v| v.is_object() && v.get("is_multiple2").is_none())
        {
            let multi = column["is_multiple"]
                .as_object()
                .is_some_and(|o| !o.is_empty());
            column["is_multiple2"] = if multi {
                column["is_multiple"].clone()
            } else {
                json!({})
            };
            column["is_multiple"] = if multi {
                json!(if column["datatype"] == "composite" {
                    ","
                } else {
                    "|"
                })
            } else {
                Value::Null
            };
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
