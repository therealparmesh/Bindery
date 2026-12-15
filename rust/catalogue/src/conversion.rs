//! Apply current library metadata to a converted copy, leaving attached originals intact.
use crate::{Result, metadata_with_definitions};
use std::{collections::BTreeMap, fs, path::Path};

pub use bindery_formats::WRITABLE_METADATA as WRITABLE;
pub fn can_embed(path: &Path) -> bool {
    path.extension()
        .and_then(|v| v.to_str())
        .is_some_and(|ext| WRITABLE.iter().any(|v| ext.eq_ignore_ascii_case(v)))
}
pub fn embed(root: &Path, id: i64, path: &Path) -> Result<()> {
    let m = metadata_with_definitions(root, id, true)?;
    let book_dir = Path::new(m["path"].as_str().ok_or("Missing book path")?);
    write_metadata(&m, &crate::journal::path_inside(root, book_dir)?, path)
}

fn write_metadata(m: &serde_json::Value, dir: &Path, path: &Path) -> Result<()> {
    let cover = if m["has_cover"] == true {
        match fs::read(crate::journal::path_inside(dir, Path::new("cover.jpg"))?) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        }
    } else {
        None
    };
    edit_metadata(m, path, cover.as_deref())
}

/// The Save to disk writer preserves embedded artwork when no new cover is supplied.
pub fn embed_export(m: &serde_json::Value, path: &Path, cover: Option<&[u8]>) -> Result<()> {
    edit_metadata(m, path, cover)
}

fn edit_metadata(m: &serde_json::Value, path: &Path, cover: Option<&[u8]>) -> Result<()> {
    let mut fields = BTreeMap::new();
    for key in [
        "title",
        "publisher",
        "series",
        "pubdate",
        "comments",
        "title_sort",
        "author_sort",
    ] {
        let val = m[key].as_str().unwrap_or_default();
        let val = if key == "pubdate" {
            if crate::is_undefined_datetime(val) {
                String::new()
            } else {
                val.replace(' ', "T")
            }
        } else {
            val.to_owned()
        };
        fields.insert(key.into(), val);
    }
    for key in ["authors", "tags", "languages"] {
        fields.insert(
            key.into(),
            m[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str())
                .map(|v| {
                    if key == "authors" {
                        v.replace('&', "&&")
                    } else {
                        v.to_owned()
                    }
                })
                .collect::<Vec<_>>()
                .join(if key == "authors" { " & " } else { ", " }),
        );
    }
    let has_series = m["series"].as_str().is_some_and(|s| !s.trim().is_empty());
    if has_series
        && let Some(idx) = m["series_index"].as_f64()
        && idx.is_finite()
    {
        fields.insert("series_index".into(), idx.to_string());
    } else {
        fields.insert("series_index".into(), String::new());
    }
    let rating = m["rating"].as_f64().unwrap_or_default();
    if rating.is_finite() && rating > 0.0 {
        fields.insert("rating".into(), (2. * rating).to_string());
    } else {
        fields.insert("rating".into(), String::new());
    }
    let ids = m["identifiers"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, v)| format!("{k}:{}", v.as_str().unwrap_or_default()))
        .collect::<Vec<_>>();
    fields.insert("identifiers".into(), ids.join(", "));
    let user_meta_json = m["user_metadata"]
        .as_object()
        .and_then(|obj| serde_json::to_string(obj).ok())
        .unwrap_or_else(|| "{}".to_owned());
    fields.insert("user_metadata".into(), user_meta_json);
    // Preserve existing embedded covers when no cover is supplied (matching stock calibre).
    let change_cover = cover.map(Some);
    bindery_formats::edit_library_metadata(
        path,
        fields,
        change_cover,
        bindery_formats::MetadataTarget::Library,
    )?;
    Ok(())
}
pub fn convert(root: &Path, id: i64, source: &Path, dest: &Path) -> Result<()> {
    let m = crate::metadata_with_definitions(root, id, true)?;
    let book_dir = Path::new(m["path"].as_str().ok_or("Missing book path")?);
    let dir = crate::journal::path_inside(root, book_dir)?;
    let cover = if m["has_cover"] == true {
        match fs::read(crate::journal::path_inside(&dir, Path::new("cover.jpg"))?) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        }
    } else {
        None
    };

    // Check the original paths before a temporary copy obscures the input.
    if dest.is_dir() {
        let destination = dest.canonicalize()?;
        if root.canonicalize()?.starts_with(&destination)
            || source.canonicalize()?.starts_with(&destination)
        {
            return Err(
                "Choose a destination that does not contain the library or input book.".into(),
            );
        }
    }
    let embed_output = can_embed(dest);
    let staged = if !embed_output && can_embed(source) {
        let tmp = tempfile::tempdir()?;
        let path = tmp
            .path()
            .join(source.file_name().ok_or("Missing source filename")?);
        if fs::copy(source, &path).is_ok() && edit_metadata(&m, &path, cover.as_deref()).is_ok() {
            Some((tmp, path))
        } else {
            None
        }
    } else {
        None
    };
    let convert_source = staged.as_ref().map_or(source, |(_, path)| path.as_path());

    let source_writes_authors = source
        .extension()
        .and_then(|v| v.to_str())
        .is_some_and(|ext| !ext.eq_ignore_ascii_case("pdb"));
    let mut opts = crate::conversion_preferences::Defaults::load()?.convert_options()?;
    if let Some(title) = m["title"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        opts.title = Some(title.to_owned());
    }
    if (staged.is_none() || !source_writes_authors)
        && let Some(authors) = m["authors"].as_array()
    {
        let joined: Vec<&str> = authors
            .iter()
            .filter_map(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !joined.is_empty() {
            opts.author = Some(joined.join(" & "));
        }
    }
    if let Some(ref bytes) = cover {
        opts.cover_image = Some((bytes.clone(), "jpg".into()));
    }

    if embed_output {
        // Keep a previous export intact if embedding metadata fails after encoding.
        let parent = dest
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let tmp = tempfile::tempdir_in(parent)?;
        let output = tmp
            .path()
            .join(dest.file_name().ok_or("Missing output filename")?);
        bindery_formats::convert_with_options(convert_source, &output, &opts)?;
        edit_metadata(&m, &output, cover.as_deref())?;
        fs::rename(output, dest)?;
    } else {
        bindery_formats::convert_with_options(convert_source, dest, &opts)?;
    }
    Ok(())
}
