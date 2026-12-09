//! Import selected titles into a calibre library without replacing existing payloads.
use crate::{Result, library::Library};
pub use bindery_protected::{kobo, open_book};
use std::path::Path;

pub fn import_file(root: &Path, source: &Path, key: &Path) -> Result<Option<i64>> {
    let unlocked = open_book(source, key)?;
    let (mut mi, warning) = crate::read_import(&unlocked);
    if warning.is_some() || mi.title == unlocked.file_stem().unwrap_or_default().to_string_lossy() {
        mi.title = source
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
    }
    crate::add_checked(root, Some(&unlocked), &mi, false)
}
#[derive(Clone, Copy, Debug)]
pub enum Duplicates {
    Skip,
    AddMissingFormat,
    NewBook,
}

pub fn import_kobo(
    root: &Path,
    source: &kobo::Library,
    book: &kobo::Book,
    key: Option<&Path>,
    duplicates: Duplicates,
) -> Result<Option<i64>> {
    let temp = source.prepare(&book.id, key)?;
    let (mut mi, warning) = crate::read_import(&temp);
    if !book.title.is_empty()
        && (warning.is_some()
            || mi.title.trim().is_empty()
            || mi.title == temp.file_stem().unwrap_or_default().to_string_lossy())
    {
        mi.title = book.title.clone()
    }
    if mi.authors.is_empty() && !book.author.is_empty() {
        mi.authors.push(book.author.clone())
    }
    if !book.series.is_empty() {
        mi.fields
            .entry("series".into())
            .or_insert_with(|| book.series.clone());
    }
    let added = crate::add_checked(
        root,
        Some(&temp),
        &mi,
        matches!(duplicates, Duplicates::NewBook),
    )?;
    if added.is_some() || !matches!(duplicates, Duplicates::AddMissingFormat) {
        return Ok(added);
    }
    let lib = Library::open(root)?;
    let authors = if mi.authors.is_empty() {
        vec!["unknown".into()]
    } else {
        mi.authors.iter().map(|s| s.to_lowercase()).collect()
    };
    let ext = temp
        .extension()
        .and_then(|e| e.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("epub");
    for existing in lib.books {
        if existing.title.to_lowercase() == mi.title.to_lowercase()
            && existing
                .authors
                .iter()
                .map(|s| s.to_lowercase())
                .eq(authors.iter().cloned())
            && !existing
                .formats
                .iter()
                .any(|f| f.name.eq_ignore_ascii_case(ext))
        {
            crate::attach_format(root, existing.id, &temp, false)?;
            return Ok(Some(existing.id));
        }
    }
    Ok(None)
}
