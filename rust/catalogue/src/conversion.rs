//! Apply current library metadata to a converted copy, leaving attached originals intact.
use crate::{Result, metadata};
use std::{collections::BTreeMap, fs, path::Path};

pub use bindery_formats::WRITABLE_METADATA as WRITABLE;
pub fn can_embed(path: &Path) -> bool {
    path.extension()
        .and_then(|v| v.to_str())
        .is_some_and(|ext| WRITABLE.iter().any(|v| ext.eq_ignore_ascii_case(v)))
}
pub fn embed(root: &Path, id: i64, path: &Path) -> Result<()> {
    let m = metadata(root, id)?;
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
    edit_metadata(m, path, cover.as_deref(), true)
}

/// The Save to disk writer preserves embedded artwork when no new cover is supplied.
pub fn embed_export(m: &serde_json::Value, path: &Path, cover: Option<&[u8]>) -> Result<()> {
    edit_metadata(m, path, cover, false)
}

fn edit_metadata(
    m: &serde_json::Value,
    path: &Path,
    cover: Option<&[u8]>,
    clear: bool,
) -> Result<()> {
    let docx = path
        .extension()
        .is_some_and(|v| v.eq_ignore_ascii_case("docx"));
    let kindle = !docx
        && !path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|v| {
                matches!(
                    v.to_ascii_lowercase().as_str(),
                    "epub" | "kepub" | "htmlz" | "txtz"
                )
            });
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
            if val.starts_with("0101-") {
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
    let change_cover = if kindle || docx || !clear {
        cover.map(Some)
    } else {
        Some(cover)
    };
    bindery_formats::edit_library_metadata(
        path,
        fields,
        change_cover,
        bindery_formats::MetadataTarget::Library,
    )?;
    Ok(())
}
pub fn convert(root: &Path, id: i64, source: &Path, dest: &Path) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let meta = tmp.path().join("book.epub");
    let transformed = tmp.path().join("transformed.epub");
    bindery_formats::convert(source, &meta)?;
    embed(root, id, &meta)?;
    let pipeline = crate::conversion_preferences::Defaults::load()?.pipeline()?;
    bindery_formats::oeb::transform_epub(&meta, &transformed, &pipeline)?;
    if dest.file_name().and_then(|s| s.to_str()).is_some_and(|s| {
        let name = s.to_ascii_lowercase();
        name.ends_with(".kepub") || name.ends_with(".kepub.epub")
    }) {
        let prefs = crate::kepub_preferences::Defaults::load()?;
        let flow = bindery_formats::FlowOptions {
            size_kb: prefs.flow_size,
            dont_split_on_page_breaks: prefs.dont_split_on_page_breaks,
        };
        bindery_formats::convert_kepub_flow(&transformed, dest, &prefs.options()?, flow)?;
    } else if dest
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("epub"))
    {
        let settings = crate::epub_preferences::Defaults::load()?;
        bindery_formats::convert_epub_flow(
            &transformed,
            dest,
            &settings.options()?,
            settings.flow(),
        )?;
    } else {
        bindery_formats::convert(&transformed, dest)?;
    }
    Ok(())
}
