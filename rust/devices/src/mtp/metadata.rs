//! Decode ebook metadata and encode stock calibre MTP JSON book records.
use super::{Entry, catalogue::transfer};
use crate::TransferBook;
use mtp_rs::{ObjectHandle, Storage};
use serde_json::{Value, json};
use std::{fs::File, io, path::Path};
pub(super) fn filename(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\\', '\0'])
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
        let downloaded = match File::create(&path) {
            Ok(mut file) => transfer(storage, ObjectHandle(entry.id), entry.size, &mut file)
                .await
                .is_ok(),
            Err(_) => false,
        };
        if downloaded {
            if kfx {
                bindery_formats::kfx_metadata::read(&path).unwrap_or_default()
            } else {
                bindery_formats::read_metadata(&path).unwrap_or_default()
            }
        } else {
            bindery_formats::BookMetadata::default()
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
