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
const BOOK_EXTENSIONS: &str = "lrf rar zip rtf lit txt txtz text htm xhtm html htmlz xhtml pdf pdb updb pdr prc mobi azw doc epub fb2 fbz djv djvu lrx cbr cb7 cbz cbc oebzip rb imp odt chm tpz azw1 pml pmlz mbp tan snb xps oxps azw4 book zbf pobi docx docm md textile markdown ibook ibooks iba azw3 ps kepub kfx kpf";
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
            let name = entry?.file_name().to_string_lossy().into_owned();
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
    let library = Library::open(root).map_err(std::io::Error::other)?;
    let by_id: BTreeMap<_, _> = library.books.iter().map(|b| (b.id, b)).collect();
    let sensitive = !same_file::is_same_file(root.join("metadata.db"), root.join("METADATA.DB"))
        .unwrap_or(false);
    let mut seen = BTreeSet::new();
    let mut report = Report::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let author = entry.file_name().to_string_lossy().into_owned();
        if matches!(
            author.as_str(),
            "metadata.db"
                | "metadata.db-shm"
                | "metadata.db-wal"
                | "metadata.db-journal"
                | "metadata_db_prefs_backup.json"
                | "metadata_pre_restore.db"
                | "full-text-search.db"
                | ".caltrash"
                | ".calnotes"
                | ".calibre-rune.lock"
                | ".calibre-rune-pending"
        ) {
            continue;
        }
        let rel = PathBuf::from(&author);
        if !entry.file_type()?.is_dir() {
            issue(&mut report, "invalid_authors", &author, &rel);
            continue;
        }
        let children = match fs::read_dir(entry.path()) {
            Ok(entries) => entries,
            Err(_) => {
                issue(&mut report, "failed_folders", &author, &rel);
                continue;
            }
        };
        let mut has_books = false;
        for child in children {
            let child = child?;
            let title = child.file_name().to_string_lossy().into_owned();
            let dir = rel.join(&title);
            let id = title
                .strip_suffix(')')
                .and_then(|s| s.rsplit_once(" ("))
                .and_then(|(_, s)| s.parse::<i64>().ok());
            if id.is_none() || !child.file_type()?.is_dir() {
                issue(&mut report, "invalid_titles", &author, &dir);
                continue;
            }
            let Some(book) = id.and_then(|v| by_id.get(&v)) else {
                issue(&mut report, "extra_titles", &title, &dir);
                continue;
            };
            let case_alias = !sensitive
                && book.directory.to_string_lossy().to_lowercase()
                    == dir.to_string_lossy().to_lowercase();
            if book.directory != dir && !case_alias {
                let expected = journal::path_inside(root, &book.directory)?;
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
