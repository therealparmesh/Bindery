//! Apply current library metadata to a converted copy, leaving attached originals intact.
use crate::{Result, metadata};
use std::{collections::BTreeMap, fs, path::Path};

pub use calibre_formats::WRITABLE_METADATA as WRITABLE;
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
        Some(fs::read(crate::journal::path_inside(
            dir,
            Path::new("cover.jpg"),
        )?)?)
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
        fields.insert(key.into(), m[key].as_str().unwrap_or_default().to_owned());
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
    fields.insert("series_index".into(), m["series_index"].to_string());
    fields.insert(
        "rating".into(),
        (2. * m["rating"].as_f64().unwrap_or_default()).to_string(),
    );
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
    calibre_formats::edit_library_metadata(
        path,
        fields,
        change_cover,
        calibre_formats::MetadataTarget::Library,
    )?;
    Ok(())
}
pub fn convert(root: &Path, id: i64, source: &Path, dest: &Path) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let meta = tmp.path().join("book.epub");
    let transformed = tmp.path().join("transformed.epub");
    calibre_formats::convert(source, &meta)?;
    embed(root, id, &meta)?;
    let pipeline = crate::conversion_preferences::Defaults::load()?.pipeline()?;
    calibre_formats::oeb::transform_epub(&meta, &transformed, &pipeline)?;
    if dest.file_name().and_then(|s| s.to_str()).is_some_and(|s| {
        let name = s.to_ascii_lowercase();
        name.ends_with(".kepub") || name.ends_with(".kepub.epub")
    }) {
        let prefs = crate::kepub_preferences::Defaults::load()?;
        let flow = calibre_formats::FlowOptions {
            size_kb: prefs.flow_size,
            dont_split_on_page_breaks: prefs.dont_split_on_page_breaks,
        };
        calibre_formats::convert_kepub_flow(&transformed, dest, &prefs.options()?, flow)?;
    } else if dest
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("epub"))
    {
        let settings = crate::epub_preferences::Defaults::load()?;
        calibre_formats::convert_epub_flow(
            &transformed,
            dest,
            &settings.options()?,
            settings.flow(),
        )?;
    } else {
        calibre_formats::convert(&transformed, dest)?;
    }
    Ok(())
}

/// Commit updated book payloads and catalogue sizes together.
pub fn embed_attached(root: &Path, id: i64, formats: &[String]) -> Result<usize> {
    crate::journal::write_book(root, |db, next| {
        let metadata = crate::read_metadata(db, id)?;
        let dir = std::path::PathBuf::from(metadata["path"].as_str().ok_or("Missing book path")?);
        crate::journal::stage(root, &dir, next)?;
        let mut stmt = db.prepare("SELECT format, name FROM data WHERE book=?")?;
        let files = stmt
            .query_map([id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut count = 0;
        for (format, stem) in files {
            if !WRITABLE.iter().any(|v| v.eq_ignore_ascii_case(&format))
                || (!formats.is_empty() && !formats.iter().any(|f| f.eq_ignore_ascii_case(&format)))
            {
                continue;
            }
            let leaf = format!("{stem}.{}", format.to_lowercase());
            if Path::new(&leaf).file_name() != Some(leaf.as_ref()) {
                return Err("Invalid format path".into());
            }
            let path = crate::journal::path_inside(next, Path::new(&leaf))?;
            write_metadata(&metadata, next, &path)?;
            db.execute(
                "UPDATE data SET uncompressed_size=? WHERE book=? AND format=?",
                rusqlite::params![i64::try_from(path.metadata()?.len())?, id, format],
            )?;
            count += 1;
        }
        Ok((count, Some(dir.clone()), dir))
    })
}
