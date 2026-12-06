//! Bounded, in-process extraction. Archive names never become filesystem paths.
use ebook_rs::{Book, EpubArchive};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Cursor, Read},
    path::Path,
};
pub(crate) type Files = BTreeMap<String, Vec<u8>>;
pub(crate) const BUDGET: u64 = 512 * 1024 * 1024;

fn safe(s: &str) -> Option<String> {
    let path = s.replace('\\', "/");
    if path.starts_with('/')
        || path
            .split('/')
            .any(|p| p == ".." || p.contains([':', '\0']))
    {
        return None;
    }
    let path = path
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect::<Vec<_>>()
        .join("/");
    (!path.is_empty()).then_some(path)
}

pub(crate) fn seven(data: Vec<u8>, budget: &mut u64) -> Result<Files, String> {
    let mut reader = sevenz_rust2::ArchiveReader::new_with_memory_limit(
        Cursor::new(data),
        sevenz_rust2::Password::empty(),
        256 * 1024,
    )
    .map_err(|e| e.to_string())?;
    if reader.archive().files.len() > 100_000 {
        return Err("Too many 7-Zip entries".into());
    }
    let mut files = Files::new();
    reader
        .for_each_entries(|e, r| {
            if e.is_directory || e.is_anti_item {
                return Ok(true);
            }
            let Some(name) = safe(&e.name) else {
                return Ok(true);
            };
            if e.size > *budget {
                return Err(io::Error::other("Comic is too large").into());
            }
            let mut bytes = Vec::new();
            r.take(e.size + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 != e.size {
                return Err(io::Error::other("7-Zip member size mismatch").into());
            }
            *budget -= e.size;
            files.insert(name, bytes);
            Ok(true)
        })
        .map_err(|e| e.to_string())?;
    Ok(files)
}
pub(crate) fn rar(data: Vec<u8>, budget: &mut u64) -> Result<Files, String> {
    let mut options = rars::ArchiveReadOptions::default();
    options.max_header_count = Some(100_000);
    options.max_header_bytes = Some(32 * 1024 * 1024);
    options.max_member_output_bytes = Some(*budget);
    options.max_total_output_bytes = Some(*budget);
    options.max_reader_workspace_bytes = Some(256 * 1024 * 1024);
    let reader =
        rars::ArchiveReader::read_owned_with_options(data, options).map_err(|e| e.to_string())?;
    let mut names = BTreeMap::new();
    for (i, item) in reader.member_refs().enumerate() {
        if item.is_directory() || item.is_redirection() {
            continue;
        }
        let raw = item.name_bytes();
        let name = String::from_utf8_lossy(raw);
        if let Some(name) = safe(&name) {
            names.insert(i, name);
        }
    }
    let selected: Vec<_> = names.keys().copied().collect();
    let mut files = Files::new();
    for entry in reader
        .read_members_iter(&selected, options)
        .map_err(|e| e.to_string())?
    {
        let (i, bytes) = entry.map_err(|e| e.to_string())?;
        *budget = budget
            .checked_sub(bytes.len() as u64)
            .ok_or("RAR book is too large")?;
        if let Some(name) = names.remove(&i) {
            files.insert(name, bytes);
        }
    }
    Ok(files)
}
pub(crate) fn rar_book(path: &Path, title: &str) -> Result<Book, String> {
    let mut budget = BUDGET;
    let files = rar(fs::read(path).map_err(|e| e.to_string())?, &mut budget)?;
    let books: Vec<_> = files
        .iter()
        .filter(|(p, _)| {
            p.rsplit_once('.').is_some_and(|(_, ext)| {
                matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "epub" | "mobi" | "azw3" | "fb2" | "pdf" | "docx" | "odt"
                )
            })
        })
        .collect();
    if let [(path, data)] = books.as_slice() {
        return Book::from_bytes_with_title(
            data,
            Path::new(path)
                .file_stem()
                .and_then(|v| v.to_str())
                .unwrap_or(title),
        )
        .map_err(|e| e.to_string());
    }
    if files.keys().all(|p| {
        let base = p.rsplit('/').next().unwrap_or(p);
        EpubArchive::get_mime_type(p).starts_with("image/")
            || p.to_ascii_lowercase().ends_with("comicinfo.xml")
            || p.split('/')
                .any(|seg| seg.starts_with('.') || seg == "__MACOSX")
            || base.eq_ignore_ascii_case("thumbs.db")
            || base.eq_ignore_ascii_case("desktop.ini")
    }) {
        return crate::comics::from_volumes(title, vec![(title.to_owned(), files)]);
    }
    let mut archive = EpubArchive::empty();
    for (p, bytes) in files {
        archive.insert(p, bytes);
    }
    ebook_rs::formats::parse_zip_ebook(&archive, title).map_err(|e| e.to_string())
}
