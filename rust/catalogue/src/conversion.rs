//! Apply current library metadata to a converted copy, leaving attached originals intact.
use crate::{Result, metadata_with_definitions};
use std::{collections::BTreeMap, fs, path::Path};

use bindery_formats::WRITABLE_METADATA as WRITABLE;
pub fn can_embed(path: &Path) -> bool {
    bindery_formats::format(path).is_ok_and(|ext| WRITABLE.contains(&ext.as_str()))
}
pub fn embed(root: &Path, id: i64, path: &Path) -> Result<()> {
    let m = metadata_with_definitions(root, id, true)?;
    let cover = library_cover(root, &m)?;
    embed_export(&m, path, cover.as_deref())
}

/// Use the registered cover when available. A missing cover preserves the
/// embedded artwork, while a read error must abort the export.
pub fn library_cover(root: &Path, m: &serde_json::Value) -> Result<Option<Vec<u8>>> {
    let dir = Path::new(m["path"].as_str().ok_or("Missing book path")?);
    let dir = crate::journal::path_inside(root, dir)?;
    if m["has_cover"] == true {
        read_cover(&dir)
    } else {
        Ok(None)
    }
}

fn read_cover(dir: &Path) -> Result<Option<Vec<u8>>> {
    let path = crate::journal::path_inside(dir, Path::new("cover.jpg"))?;
    match fs::metadata(&path) {
        Ok(info) if info.is_file() => Ok(Some(fs::read(path)?)),
        Ok(_) => Err(format!("Expected a cover image file at {}", path.display()).into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// The Save to disk writer preserves embedded artwork when no new cover is supplied.
pub fn embed_export(m: &serde_json::Value, path: &Path, cover: Option<&[u8]>) -> Result<()> {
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
        let items = m[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str());
        fields.insert(
            key.into(),
            if key == "authors" {
                bindery_formats::join_authors(items)
            } else {
                items.collect::<Vec<_>>().join(", ")
            },
        );
    }
    let has_series = m["series"].as_str().is_some_and(|s| !s.trim().is_empty());
    if has_series
        && let Some(idx) = m["series_index"].as_f64().or_else(|| {
            m["series_index"]
                .as_str()
                .and_then(|s| s.trim().parse::<f64>().ok())
        })
        && idx.is_finite()
    {
        fields.insert("series_index".into(), idx.to_string());
    } else {
        fields.insert("series_index".into(), String::new());
    }
    let rating = m["rating"]
        .as_f64()
        .or_else(|| {
            m["rating"]
                .as_str()
                .and_then(|s| s.trim().parse::<f64>().ok())
        })
        .unwrap_or_default();
    if rating.is_finite() && rating > 0.0 {
        fields.insert("rating".into(), (2. * rating).clamp(0.0, 10.0).to_string());
    } else {
        fields.insert("rating".into(), String::new());
    }
    let ids: BTreeMap<String, String> = m["identifiers"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
        .collect();
    let ids_json = if ids.is_empty() {
        String::new()
    } else {
        serde_json::to_string(&ids).unwrap_or_default()
    };
    fields.insert("identifiers".into(), ids_json);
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
    let m = metadata_with_definitions(root, id, true)?;
    let cover = library_cover(root, &m)?;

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
    let source_ext = bindery_formats::format(source)?;
    let dest_ext = bindery_formats::format(dest)?;
    let embed_output = WRITABLE.contains(&dest_ext.as_str());
    let staged = if !embed_output
        && WRITABLE.contains(&source_ext.as_str())
        && !matches!(source_ext.as_str(), "pdb" | "azw4")
    {
        let tmp = tempfile::tempdir()?;
        let path = tmp
            .path()
            .join(source.file_name().ok_or("Missing source filename")?);
        if fs::copy(source, &path).is_ok() && embed_export(&m, &path, cover.as_deref()).is_ok() {
            Some((tmp, path))
        } else {
            None
        }
    } else {
        None
    };
    let convert_source = staged.as_ref().map_or(source, |(_, path)| path.as_path());

    let source_writes_authors = matches!(
        source_ext.as_str(),
        "epub" | "kepub" | "htmlz" | "txtz" | "oebzip" | "fb2" | "fbz" | "kfx"
    );
    // Only EPUB/KEPUB staged covers are reliably read back by ebook-rs.
    let source_writes_cover = matches!(source_ext.as_str(), "epub" | "kepub");
    let epub_family_output =
        embed_output && matches!(dest_ext.as_str(), "epub" | "kepub" | "oebzip");
    let mut defaults = crate::conversion_preferences::Defaults::load()?;
    if let Ok(db) = crate::connect_read(root)
        && let Ok(Some(pipe_blob)) = rusqlite::OptionalExtension::optional(db.query_row(
            "SELECT data FROM conversion_options WHERE book = ?1 AND format = 'PIPE' COLLATE NOCASE LIMIT 1",
            [id],
            |r| r.get::<_, Vec<u8>>(0),
        ))
    {
        defaults.apply_book_pipe_options(&pipe_blob);
    }
    let mut opts = defaults.convert_options_for(&dest_ext)?;
    if !epub_family_output {
        if let Some(title) = m["title"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
            opts.title = Some(title.to_owned());
        }
        // Only OEB iterates all creators; other non-writable exporters read only creators.first().
        if (dest_ext != "oeb" || staged.is_none() || !source_writes_authors)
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
        let needs_cover =
            dest_ext == "pdf" || (!embed_output && (staged.is_none() || !source_writes_cover));
        if needs_cover && let Some(ref bytes) = cover {
            opts.cover_image = Some((bytes.clone(), "jpg".into()));
        }
    }

    if embed_output {
        // Keep a previous export intact if embedding metadata fails after encoding.
        let tmp = tempfile::tempdir_in(crate::destination_parent(dest))?;
        let output = tmp
            .path()
            .join(dest.file_name().ok_or("Missing output filename")?);
        bindery_formats::convert_with_options(convert_source, &output, &opts)?;
        embed_export(&m, &output, cover.as_deref())?;
        fs::rename(output, dest)?;
    } else {
        bindery_formats::convert_with_options(convert_source, dest, &opts)?;
    }
    Ok(())
}
