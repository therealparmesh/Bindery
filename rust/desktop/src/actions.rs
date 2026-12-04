use crate::library::Library;

use std::path::Path;

pub type Result<T> = std::result::Result<T, String>;

pub fn create(dir: &Path) -> Result<Library> {
    calibre_catalogue::create(dir).map_err(|e| e.to_string())?;
    Library::open(dir)
}

pub fn set_fields(dir: &Path, id: i64, changes: &[std::ffi::OsString]) -> Result<()> {
    let mut fields = std::collections::BTreeMap::new();
    let mut cover = None;
    for change in changes {
        let (key, val) = change
            .to_str()
            .ok_or("Invalid field encoding")?
            .split_once(':')
            .ok_or("Invalid metadata change")?;
        if key == "cover" {
            cover = Some(if val.is_empty() {
                None
            } else {
                Some(std::fs::read(val).map_err(|e| e.to_string())?)
            });
        } else {
            fields.insert(key.to_owned(), val.to_owned());
        }
    }
    calibre_catalogue::edit(dir, id, &fields, cover.as_ref().map(|v| v.as_deref()))
        .map_err(|e| e.to_string())
}

pub fn convert(root: &Path, id: i64, source: &Path, destination: &Path) -> Result<()> {
    let parent = destination
        .parent()
        .ok_or("Invalid output path")?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if parent.starts_with(root) {
        return Err(
            "Save the converted file outside the managed library. Use Add books to import it."
                .into(),
        );
    }
    calibre_catalogue::conversion::convert(root, id, source, destination).map_err(|e| e.to_string())
}

pub fn export_copy(root: &Path, id: i64, source: &Path, destination: &Path) -> Result<()> {
    let parent = destination
        .parent()
        .ok_or("Invalid file path")?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if parent.starts_with(root) {
        return Err("Choose a destination outside the managed library.".into());
    }
    let suffix = source
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let temp = tempfile::Builder::new()
        .suffix(&format!(".{suffix}"))
        .tempfile_in(parent)
        .map_err(|e| e.to_string())?
        .into_temp_path();
    std::fs::copy(source, &temp).map_err(|e| e.to_string())?;
    if calibre_catalogue::conversion::can_embed(source) {
        calibre_catalogue::conversion::embed(root, id, &temp).map_err(|e| e.to_string())?;
    }
    temp.persist(destination).map_err(|e| e.to_string())?;
    Ok(())
}
