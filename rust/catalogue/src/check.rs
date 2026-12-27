//! Compare the library's registered files with the author and book folders on disk.
use crate::{
    Result, journal,
    library::{Book, Library},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

pub const REPORTS: &[(&str, &str)] = &[
    ("invalid_titles", "Invalid titles"),
    ("extra_titles", "Extra titles"),
    ("invalid_authors", "Invalid authors"),
    ("extra_authors", "Extra authors"),
    ("missing_formats", "Missing book formats"),
    ("extra_formats", "Extra book formats"),
    ("extra_files", "Unknown files in books"),
    ("missing_covers", "Missing cover files"),
    ("extra_covers", "Cover files not in database"),
    ("malformed_formats", "Malformed formats"),
    ("malformed_paths", "Malformed book paths"),
    ("failed_folders", "Folders raising exception"),
];
const BOOK_EXTENSIONS: &str = "rar zip rtf lit txt txtz text htm xhtm html htmlz xhtml pdf pdb updb pdr prc mobi azw azw1 doc epub fb2 fbz djv djvu cbr cb7 cbz cbc oebzip rb imp odt chm pml pmlz mbp tan snb xps oxps azw4 book zbf pobi docx docm md textile markdown ibook ibooks iba azw3 ps kepub kfx kfx-zip kpf lrf lrx tpz";
pub type Report = BTreeMap<&'static str, Vec<(String, String)>>;

fn issue(report: &mut Report, kind: &'static str, label: &str, path: &Path) {
    report
        .entry(kind)
        .or_default()
        .push((label.into(), path.to_string_lossy().into_owned()));
}
fn format_files(book: &Book) -> Vec<String> {
    book.formats
        .iter()
        .map(|f| format!("{}.{}", f.stem, f.name.to_lowercase()))
        .collect()
}
fn basename(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}
fn is_file_manager_entry(entry: &fs::DirEntry) -> std::io::Result<bool> {
    Ok(crate::config::file_manager_metadata(&entry.file_name()) && entry.file_type()?.is_file())
}
fn is_case_alias(sensitive: bool, expected: &Path, actual: &Path) -> bool {
    !sensitive
        && expected.to_string_lossy().replace('\\', "/").to_lowercase()
            == actual.to_string_lossy().replace('\\', "/").to_lowercase()
}

fn inspect_book(
    root: &Path,
    dir: &Path,
    book: &Book,
    cover: bool,
    sensitive: bool,
    report: &mut Report,
) -> Result<()> {
    let label = basename(dir);
    let normalize = |s: &str| {
        if sensitive {
            s.to_owned()
        } else {
            s.to_lowercase()
        }
    };
    let mut files = BTreeMap::new();
    let folder = journal::path_inside(root, dir)?;
    if folder.is_dir() {
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            if is_file_manager_entry(&entry)? {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            files.insert(normalize(&name), name);
        }
    }
    let expected: BTreeSet<_> = format_files(book)
        .into_iter()
        .map(|s| normalize(&s))
        .collect();
    let lc_files: BTreeSet<_> = files.keys().map(|s| s.to_lowercase()).collect();
    let lc_expected: BTreeSet<_> = expected.iter().map(|s| s.to_lowercase()).collect();
    for name in format_files(book) {
        if !lc_files.contains(&name.to_lowercase()) {
            issue(report, "missing_formats", &label, &dir.join(name));
        }
    }
    let actual_cover = files.contains_key("cover.jpg");
    if cover != actual_cover {
        issue(
            report,
            if cover {
                "missing_covers"
            } else {
                "extra_covers"
            },
            &label,
            &dir.join("cover.jpg"),
        );
    }
    for (key, name) in files {
        if expected.contains(&key) || matches!(key.as_str(), "cover.jpg" | "metadata.opf" | "data")
        {
            continue;
        }
        let suffix = Path::new(&name)
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        let kind = if BOOK_EXTENSIONS
            .split_ascii_whitespace()
            .any(|f| f == suffix.trim_start_matches("original_"))
        {
            if lc_expected.contains(&key.to_lowercase()) {
                "malformed_formats"
            } else {
                "extra_formats"
            }
        } else {
            "extra_files"
        };
        issue(report, kind, &label, &dir.join(name));
    }
    Ok(())
}
pub fn library(root: &Path) -> Result<Report> {
    let library = Library::open(root)?;
    let by_id: BTreeMap<_, _> = library.books.iter().map(|b| (b.id, b)).collect();
    let sensitive = !same_file::is_same_file(root.join("metadata.db"), root.join("METADATA.DB"))
        .unwrap_or(false);
    let mut seen = BTreeSet::new();
    let mut report = Report::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if is_file_manager_entry(&entry)? {
            continue;
        }
        let author = entry.file_name().to_string_lossy().into_owned();
        let is_pre_restore = author == "metadata_pre_restore.db"
            || author
                .strip_prefix("metadata_pre_restore_")
                .and_then(|s| s.strip_suffix(".db"))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        if is_pre_restore
            || matches!(
                author.as_str(),
                "metadata.db"
                    | "metadata.db-shm"
                    | "metadata.db-wal"
                    | "metadata.db-journal"
                    | "metadata_db_prefs_backup.json"
                    | "full-text-search.db"
                    | "full-text-search.db-wal"
                    | "full-text-search.db-shm"
                    | "full-text-search.db-journal"
                    | ".caltrash"
                    | ".calnotes"
                    | ".bindery.lock"
                    | ".bindery-pending"
            )
        {
            continue;
        }
        let rel = PathBuf::from(&author);
        if !entry.file_type()?.is_dir() {
            issue(&mut report, "invalid_authors", &author, &rel);
            continue;
        }
        let Ok(children) = fs::read_dir(entry.path()) else {
            issue(&mut report, "failed_folders", &author, &rel);
            continue;
        };
        let mut has_books = false;
        for child in children {
            let child = child?;
            if is_file_manager_entry(&child)? {
                continue;
            }
            let title = child.file_name().to_string_lossy().into_owned();
            let dir = rel.join(&title);
            let id = title
                .strip_suffix(')')
                .and_then(|s| s.rsplit_once(" ("))
                .filter(|(_, s)| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|(_, s)| s.parse::<i64>().ok())
                .filter(|v| *v > 0);
            if id.is_none() || !child.file_type()?.is_dir() {
                issue(&mut report, "invalid_titles", &author, &dir);
                continue;
            }
            let Some(book) = id.and_then(|v| by_id.get(&v)) else {
                issue(&mut report, "extra_titles", &title, &dir);
                continue;
            };
            let case_alias = is_case_alias(sensitive, &book.directory, &dir);
            if book.directory != dir && !case_alias {
                let Ok(expected) = journal::path_inside(root, &book.directory) else {
                    has_books = true;
                    seen.insert(book.id);
                    issue(&mut report, "malformed_paths", &dir.to_string_lossy(), &dir);
                    continue;
                };
                if sensitive && !expected.exists() {
                    issue(&mut report, "malformed_paths", &dir.to_string_lossy(), &dir);
                } else {
                    issue(&mut report, "extra_titles", &title, &dir);
                    continue;
                }
            }
            has_books = true;
            seen.insert(book.id);
            if inspect_book(
                root,
                &dir,
                book,
                book.extra.contains_key("cover"),
                sensitive,
                &mut report,
            )
            .is_err()
            {
                issue(&mut report, "failed_folders", &title, &dir);
            }
        }
        if !has_books {
            issue(&mut report, "extra_authors", &author, &rel);
        }
    }
    for book in library.books.iter().filter(|b| !seen.contains(&b.id)) {
        if journal::path_inside(root, &book.directory).is_err() {
            issue(&mut report, "malformed_paths", &book.title, &book.directory);
            continue;
        }
        if inspect_book(
            root,
            &book.directory,
            book,
            book.extra.contains_key("cover"),
            sensitive,
            &mut report,
        )
        .is_err()
        {
            issue(&mut report, "failed_folders", &book.title, &book.directory);
        }
    }
    for rows in report.values_mut() {
        rows.sort();
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_numbered_pre_restore_backups_and_fts_wal_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        for name in [
            "metadata_pre_restore.db",
            "metadata_pre_restore_1.db",
            "metadata_pre_restore_23.db",
            "full-text-search.db-wal",
            "full-text-search.db-shm",
            "full-text-search.db-journal",
        ] {
            fs::write(root.join(name), b"").unwrap();
        }
        let report = library(&root).unwrap();
        assert!(report.is_empty(), "{report:?}");
    }

    #[test]
    fn case_alias_normalizes_backslashes_on_case_insensitive_fs() {
        assert!(is_case_alias(
            false,
            Path::new("Author/Title (1)"),
            Path::new(r"author\title (1)"),
        ));
        assert!(!is_case_alias(
            true,
            Path::new("Author/Title (1)"),
            Path::new(r"author\title (1)"),
        ));
        assert!(!is_case_alias(
            false,
            Path::new("Author/Other (1)"),
            Path::new(r"author\title (1)"),
        ));
    }

    #[test]
    fn malformed_book_path_is_reported_without_aborting_library_check() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        fs::write(&src, b"body").unwrap();
        let bad_id = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Broken".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
        )
        .unwrap();
        crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Healthy".into(),
                authors: vec!["Other".into()],
                ..Default::default()
            },
        )
        .unwrap();

        {
            let db = crate::connect(&root).unwrap();
            db.execute("UPDATE books SET path='../escape' WHERE id=?", [bad_id])
                .unwrap();
        }

        let report = library(&root).unwrap();
        assert!(report.contains_key("malformed_paths"), "{report:?}");
        assert!(
            !report
                .values()
                .flatten()
                .any(|(label, path)| label.contains("Healthy") || path.contains("Healthy")),
            "{report:?}"
        );
    }
}
