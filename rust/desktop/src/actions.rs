use crate::Library;

use std::path::Path;

pub type Result<T> = std::result::Result<T, String>;

pub fn create(dir: &Path) -> Result<Library> {
    bindery_catalogue::create(dir).map_err(|e| e.to_string())?;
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
    bindery_catalogue::edit(dir, id, &fields, cover.as_ref().map(|v| v.as_deref()))
        .map_err(|e| e.to_string())
}

pub fn convert(root: &Path, id: i64, source: &Path, destination: &Path) -> Result<()> {
    let canon_root = root.canonicalize().map_err(|e| e.to_string())?;
    let parent = destination
        .parent()
        .ok_or("Invalid output path")?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if parent.starts_with(&canon_root) {
        return Err(
            "Save the converted file outside the managed library. Use Add books to import it."
                .into(),
        );
    }
    bindery_catalogue::conversion::convert(root, id, source, destination).map_err(|e| e.to_string())
}

pub fn export_copy(root: &Path, id: i64, source: &Path, destination: &Path) -> Result<()> {
    let canon_root = root.canonicalize().map_err(|e| e.to_string())?;
    let parent = destination
        .parent()
        .ok_or("Invalid file path")?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if parent.starts_with(&canon_root) {
        return Err("Choose a destination outside the managed library.".into());
    }
    let suffix = source
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let mut builder = tempfile::Builder::new();
    let dotted = format!(".{suffix}");
    if !suffix.is_empty() {
        builder.suffix(&dotted);
    }
    let temp = builder
        .tempfile_in(parent)
        .map_err(|e| e.to_string())?
        .into_temp_path();
    std::fs::copy(source, &temp).map_err(|e| e.to_string())?;
    if bindery_catalogue::conversion::can_embed(source) {
        let m = bindery_catalogue::metadata_with_definitions(root, id, true)
            .map_err(|e| e.to_string())?;
        let boards = bindery_catalogue::plugboard::for_library(root).map_err(|e| e.to_string())?;
        let stored =
            bindery_catalogue::template::Stored::for_library(root).map_err(|e| e.to_string())?;
        let written = bindery_catalogue::plugboard::apply_with_stored(
            &m,
            &boards,
            suffix,
            "save_to_disk",
            Some(&stored),
        )
        .map_err(|e| e.to_string())?;
        let cover = if m["has_cover"] == true {
            source
                .parent()
                .map(|dir| dir.join("cover.jpg"))
                .filter(|p| p.is_file())
                .and_then(|p| std::fs::read(p).ok())
        } else {
            None
        };
        bindery_catalogue::conversion::embed_export(&written, &temp, cover.as_deref())
            .map_err(|e| e.to_string())?;
    }
    temp.persist(destination).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn save_cover_copy(root: Option<&Path>, source: &Path, destination: &Path) -> Result<()> {
    let parent = destination
        .parent()
        .ok_or("Invalid file path")?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if let Some(lib_root) = root {
        let canon_root = lib_root.canonicalize().map_err(|e| e.to_string())?;
        if parent.starts_with(&canon_root) {
            return Err("Choose a destination outside the managed library.".into());
        }
    }
    let mut tmp = tempfile::NamedTempFile::new_in(&parent).map_err(|e| e.to_string())?;
    let mut file = std::fs::File::open(source).map_err(|e| e.to_string())?;
    std::io::copy(&mut file, &mut tmp).map_err(|e| e.to_string())?;
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist(destination).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn validated_library_file(root: &Path, path: &Path) -> Result<std::path::PathBuf> {
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let target = path.canonicalize().map_err(|e| e.to_string())?;
    if !target.starts_with(&root) || !target.is_file() {
        return Err("Selected book file is not inside the open library.".into());
    }
    Ok(target)
}

pub fn validated_library_dir(root: &Path, dir: &Path) -> Result<std::path::PathBuf> {
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let target = dir.canonicalize().map_err(|e| e.to_string())?;
    if !target.starts_with(&root) || !target.is_dir() {
        return Err("Selected book folder is not inside the open library.".into());
    }
    Ok(target)
}

pub fn open_with_system(root: &Path, path: &Path, tx: &mut rune::Tx) -> Result<()> {
    let target = validated_library_file(root, path)?;
    tx.open_path(&target)
        .map_err(|e| format!("Could not open book in default reader app: {e}"))
}

pub fn open_folder_with_system(root: &Path, dir: &Path, tx: &mut rune::Tx) -> Result<()> {
    let target = validated_library_dir(root, dir)?;
    tx.reveal_path(&target)
        .map_err(|e| format!("Could not reveal book folder: {e}"))
}
