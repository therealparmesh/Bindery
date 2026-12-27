use crate::Library;

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

pub(crate) type Result<T> = std::result::Result<T, String>;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct MetadataChanges {
    pub(crate) fields: BTreeMap<String, String>,
    pub(crate) cover: Option<Option<PathBuf>>,
}

impl MetadataChanges {
    pub(crate) fn is_empty(&self) -> bool {
        self.fields.is_empty() && self.cover.is_none()
    }
}

pub(crate) fn create(dir: &Path) -> Result<Library> {
    bindery_catalogue::create(dir).map_err(|e| e.to_string())?;
    Library::open(dir)
}

pub(crate) fn set_fields(dir: &Path, id: i64, changes: &MetadataChanges) -> Result<()> {
    let cover = match &changes.cover {
        None => None,
        Some(None) => Some(None),
        Some(Some(path)) => Some(Some(std::fs::read(path).map_err(|e| e.to_string())?)),
    };
    bindery_catalogue::edit(
        dir,
        id,
        &changes.fields,
        cover.as_ref().map(Option::as_deref),
    )
    .map_err(|e| e.to_string())
}

pub(crate) fn convert(root: &Path, id: i64, source: &Path, destination: &Path) -> Result<()> {
    let destination = export_destination(Some(root), destination)?;
    bindery_catalogue::conversion::convert(root, id, source, &destination)
        .map_err(|e| e.to_string())
}

pub(crate) fn export_copy(root: &Path, id: i64, source: &Path, destination: &Path) -> Result<()> {
    let destination = export_destination(Some(root), destination)?;
    let parent = destination.parent().ok_or("Invalid file path")?;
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
        let cover =
            bindery_catalogue::conversion::library_cover(root, &m).map_err(|e| e.to_string())?;
        bindery_catalogue::conversion::embed_export(&written, &temp, cover.as_deref())
            .map_err(|e| e.to_string())?;
    }
    temp.persist(destination).map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) fn export_destination(root: Option<&Path>, dest: &Path) -> Result<std::path::PathBuf> {
    bindery_catalogue::export::file_destination(root, dest).map_err(|e| e.to_string())
}

pub(crate) fn save_file_copy(root: Option<&Path>, source: &Path, destination: &Path) -> Result<()> {
    let dest = export_destination(root, destination)?;
    let mut file = std::fs::File::open(source).map_err(|e| e.to_string())?;
    bindery_catalogue::data_files::save_to(&mut file, &dest, true).map_err(|e| e.to_string())
}

fn validated_library_entry(root: &Path, path: &Path, want_dir: bool) -> Result<std::path::PathBuf> {
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let target = path.canonicalize().map_err(|e| e.to_string())?;
    let matches_kind = if want_dir {
        target.is_dir()
    } else {
        target.is_file()
    };
    if !target.starts_with(&root) || !matches_kind {
        let kind = if want_dir { "folder" } else { "file" };
        return Err(format!(
            "Selected book {kind} is not inside the open library."
        ));
    }
    Ok(target)
}

pub(crate) fn open_with_system(root: &Path, path: &Path, tx: &mut rune::Tx) -> Result<()> {
    let target = validated_library_entry(root, path, false)?;
    tx.open_path(&target)
        .map_err(|e| format!("Could not open book in default reader app: {e}"))
}

pub(crate) fn open_folder_with_system(root: &Path, dir: &Path, tx: &mut rune::Tx) -> Result<()> {
    let target = validated_library_entry(root, dir, true)?;
    tx.reveal_path(&target)
        .map_err(|e| format!("Could not reveal book folder: {e}"))
}

pub(crate) fn open_external_url(url: &str, tx: &mut rune::Tx) -> Result<()> {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err("Only http and https links can be opened.".to_owned());
    }
    tx.open_url(trimmed)
        .map_err(|e| format!("Could not open link in default browser: {e}"))
}
