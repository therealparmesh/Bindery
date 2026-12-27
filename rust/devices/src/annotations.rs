//! Extract annotations (highlights, notes, bookmarks) from mounted e-readers
//! (Kobo `KoboReader.sqlite`, Kindle `My Clippings.txt` and `.mbp`/`.pdr`/`.tan`
//! sidecars, and KOReader `.sdr` sidecars) and import them into Bindery's
//! Calibre-compatible `annotations` table.

mod kindle;

use bindery_catalogue::annotations::{
    AnnotationBooks, NewAnnotation, import_extracted_batch, parse_timestamp_str,
};
use bindery_formats::annotations::{
    AnnotationKind, ExtractedAnnotation, koreader_sidecar_format, parse_kindle_clippings,
    parse_koreader_lua,
};
use std::{fs, io, path::Path};

#[derive(Debug)]
struct DeviceAnnotation {
    book_uuid: Option<String>,
    book_title: String,
    book_author: Option<String>,
    format: String,
    source_user: String,
    kind: AnnotationKind,
    text: String,
    note: String,
    color: Option<String>,
    location: String,
    annot_id: Option<String>,
    timestamp: Option<f64>,
}

fn format_from_volume_id(volume_id: &str) -> String {
    let lower = volume_id.to_ascii_lowercase();
    if lower.ends_with(".kepub.epub") || lower.ends_with(".kepub") {
        "KEPUB".to_owned()
    } else if let Some((_, ext)) = lower.rsplit_once('.')
        && ext.len() <= 6
        && ext.chars().all(|c| c.is_ascii_alphanumeric())
    {
        ext.to_ascii_uppercase()
    } else {
        "EPUB".to_owned()
    }
}

fn kobo_color_name(code: Option<i64>) -> Option<String> {
    match code {
        Some(0) => Some("yellow".to_owned()),
        Some(1) => Some("pink".to_owned()),
        Some(2) => Some("blue".to_owned()),
        Some(3) => Some("green".to_owned()),
        _ => None,
    }
}

/// Read highlights, notes, and bookmarks from a mounted Kobo reader's `.kobo/KoboReader.sqlite`.
fn read_kobo(device_root: &Path) -> io::Result<Vec<DeviceAnnotation>> {
    let root = device_root.canonicalize()?;
    if !crate::kobo_db::present(&root)? {
        return Ok(Vec::new());
    }
    let db = &crate::kobo_db::read(&root)?.db;
    let has_col = |column: &str| -> io::Result<bool> {
        match crate::device_db::has(db, "Bookmark", column) {
            Ok(v) => Ok(v),
            Err(e) if crate::kobo_db::is_corruption_error(&e) => Err(crate::kobo_db::map_error(e)),
            Err(_) => Ok(false),
        }
    };
    let has_color = has_col("Color")?;
    let has_type = has_col("Type")?;
    let has_date_created = has_col("DateCreated")?;
    let has_date_modified = has_col("DateModified")?;
    let has_hidden = has_col("Hidden")?;
    let type_expr = if has_type {
        "COALESCE(b.Type, '')"
    } else {
        "''"
    };
    let color_expr = if has_color { "b.Color" } else { "NULL" };
    let date_expr = match (has_date_modified, has_date_created) {
        (true, true) => {
            "CAST(COALESCE(NULLIF(TRIM(b.DateModified), ''), NULLIF(TRIM(b.DateCreated), ''), '') AS TEXT)"
        }
        (true, false) => "CAST(COALESCE(TRIM(b.DateModified), '') AS TEXT)",
        (false, true) => "CAST(COALESCE(TRIM(b.DateCreated), '') AS TEXT)",
        (false, false) => "''",
    };
    let has_book_id = crate::device_db::has(db, "content", "BookID").unwrap_or(false);
    let content_filter = if has_book_id {
        "c.BookID IS NULL"
    } else {
        "c.ContentType IN (6, 16)"
    };
    let hidden_clause = if has_hidden {
        "WHERE lower(CAST(COALESCE(b.Hidden, 'false') AS TEXT)) NOT IN ('true', '1')"
    } else {
        ""
    };
    let sql = format!(
        "SELECT b.BookmarkID, b.VolumeID, COALESCE(c.Title, ''), c.Attribution,
                COALESCE(b.Text, ''), COALESCE(b.Annotation, ''), {type_expr},
                COALESCE(b.StartContainerPath, ''), {color_expr}, {date_expr}
         FROM Bookmark b
         LEFT JOIN content c ON c.ContentID = b.VolumeID AND {content_filter}
         {hidden_clause}"
    );
    let mut stmt = match db.prepare(&sql) {
        Ok(stmt) => stmt,
        Err(e) if crate::kobo_db::is_corruption_error(&e) => {
            return Err(crate::kobo_db::map_error(e));
        }
        Err(_) => return Ok(Vec::new()),
    };
    struct KoboRow {
        bookmark_id: String,
        volume_id: String,
        title: String,
        author: Option<String>,
        text: String,
        note: String,
        kind_str: String,
        loc: String,
        color: Option<String>,
        date_str: String,
    }
    let rows = stmt
        .query_map([], |r| {
            let color = match r.get_ref(8)? {
                rusqlite::types::ValueRef::Integer(n) => kobo_color_name(Some(n)),
                rusqlite::types::ValueRef::Text(bytes) => {
                    let s = String::from_utf8_lossy(bytes).trim().to_ascii_lowercase();
                    if s.is_empty() {
                        None
                    } else if let Ok(n) = s.parse::<i64>() {
                        kobo_color_name(Some(n))
                    } else {
                        Some(s)
                    }
                }
                _ => None,
            };
            Ok(KoboRow {
                bookmark_id: r.get(0)?,
                volume_id: r.get(1)?,
                title: r.get(2)?,
                author: r.get(3)?,
                text: r.get(4)?,
                note: r.get(5)?,
                kind_str: r.get(6)?,
                loc: r.get(7)?,
                color,
                date_str: r.get(9)?,
            })
        })
        .map_err(crate::kobo_db::map_error)?;
    let mut out = Vec::new();
    for row in rows {
        let KoboRow {
            bookmark_id,
            volume_id,
            title,
            author,
            text,
            note,
            kind_str,
            loc,
            color,
            date_str,
        } = row.map_err(crate::kobo_db::map_error)?;
        let mut text = text.trim().to_owned();
        let note = note.trim().to_owned();
        let kind = match kind_str.to_ascii_lowercase().as_str() {
            "note" => AnnotationKind::Note,
            "dogear" | "bookmark" => AnnotationKind::Bookmark,
            "" if text.is_empty() && note.is_empty() => AnnotationKind::Bookmark,
            "" if text.is_empty() => AnnotationKind::Note,
            _ => AnnotationKind::Highlight,
        };
        if text.is_empty() && note.is_empty() {
            if kind == AnnotationKind::Bookmark {
                text = if loc.trim().is_empty() {
                    "Bookmark".to_owned()
                } else {
                    loc.trim().to_owned()
                };
            } else {
                continue;
            }
        }
        let resolved_title = if title.trim().is_empty() {
            let stem = Path::new(&volume_id)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(&volume_id);
            let stem = if volume_id.to_ascii_lowercase().ends_with(".kepub.epub")
                && stem.len() > 6
                && stem.as_bytes()[stem.len() - 6..].eq_ignore_ascii_case(b".kepub")
            {
                &stem[..stem.len() - 6]
            } else {
                stem
            };
            stem.to_owned()
        } else {
            title.trim().to_owned()
        };
        out.push(DeviceAnnotation {
            book_uuid: None,
            book_title: resolved_title,
            book_author: author.filter(|a| !a.trim().is_empty()),
            format: format_from_volume_id(&volume_id),
            source_user: "kobo".to_owned(),
            kind,
            text,
            note,
            color,
            location: loc,
            annot_id: Some(format!("kobo:{bookmark_id}")),
            timestamp: parse_timestamp_str(&date_str),
        });
    }
    Ok(out)
}

/// Read highlights, notes, and bookmarks from a mounted Kindle's `documents/My Clippings.txt`.
fn clippings_path(device_root: &Path) -> io::Result<Option<std::path::PathBuf>> {
    let root = device_root.canonicalize()?;
    let candidates = [
        root.join("documents").join("My Clippings.txt"),
        root.join("Documents").join("My Clippings.txt"),
        root.join("My Clippings.txt"),
    ];
    let mut resolved = None;
    for candidate in candidates {
        match fs::symlink_metadata(&candidate) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(io::Error::other(
                    "Refusing to follow symlink for My Clippings.txt",
                ));
            }
            Ok(meta) if meta.file_type().is_file() => {
                resolved = Some(crate::folder::verify_no_symlinks_within(&root, &candidate)?);
                break;
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(resolved)
}

fn read_kindle_clippings(path: &Path) -> io::Result<Vec<DeviceAnnotation>> {
    let raw_bytes = fs::read(path)?;
    let raw = String::from_utf8_lossy(&raw_bytes);
    let items: Vec<ExtractedAnnotation> = parse_kindle_clippings(&raw);
    Ok(items
        .into_iter()
        .filter_map(|item| {
            let title = item.book_title?;
            let timestamp = item.timestamp.as_deref().and_then(parse_timestamp_str);
            Some(DeviceAnnotation {
                book_uuid: None,
                book_title: title,
                book_author: item.book_author,
                format: "AZW3".to_owned(),
                source_user: "kindle".to_owned(),
                kind: item.kind,
                text: item.text,
                note: item.note,
                color: item.color,
                location: item.location,
                annot_id: None,
                timestamp,
            })
        })
        .collect())
}

/// Scan Kindle and KOReader sidecars on a mounted reader without following symlinks.
fn read_sidecars(
    device_root: &Path,
    clippings: &[DeviceAnnotation],
) -> (Vec<DeviceAnnotation>, Vec<kindle::Report>) {
    let mut out = Vec::new();
    let mut kindle_files = Vec::new();
    let mut stack = vec![device_root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                if !crate::folder::is_ignored_system_dir(&entry.file_name().to_string_lossy()) {
                    stack.push(path);
                }
            } else if ft.is_file()
                && path.extension().is_some_and(|e| {
                    e.eq_ignore_ascii_case("mbp")
                        || e.eq_ignore_ascii_case("pdr")
                        || e.eq_ignore_ascii_case("tan")
                })
            {
                kindle_files.push(path);
            } else if ft.is_file()
                && dir
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("sdr"))
                && let Some(name) = path.file_name().and_then(|n| n.to_str())
                && let Some(raw_fmt) = koreader_sidecar_format(name)
                && let Ok(raw_bytes) = fs::read(&path)
            {
                let raw = String::from_utf8_lossy(&raw_bytes);
                let fmt = raw_fmt.to_ascii_uppercase();
                let stem = dir
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default()
                    .to_owned();
                for item in parse_koreader_lua(&raw) {
                    let timestamp = item.timestamp.as_deref().and_then(parse_timestamp_str);
                    let book_title = item.book_title.unwrap_or_else(|| stem.clone());
                    out.push(DeviceAnnotation {
                        book_uuid: None,
                        book_title,
                        book_author: item.book_author,
                        format: fmt.clone(),
                        source_user: "koreader".to_owned(),
                        kind: item.kind,
                        text: item.text,
                        note: item.note,
                        color: item.color,
                        location: item.location,
                        annot_id: None,
                        timestamp,
                    });
                }
            }
        }
    }
    let reports = kindle::read(device_root, kindle_files, clippings, &mut out);
    (out, reports)
}

/// Import annotations from a mounted reader (Kobo, Kindle, or KOReader) into Bindery's library,
/// matching each entry to a library book by normalized title (and author when ambiguous).
pub fn import_from_mounted(
    device_root: &Path,
    library_root: &Path,
) -> bindery_catalogue::Result<(usize, usize)> {
    let mut all = read_kobo(device_root)?;
    let clippings = clippings_path(device_root)?;
    if let Some(path) = &clippings {
        all.extend(read_kindle_clippings(path)?);
    }
    let (sidecars, reports) = read_sidecars(device_root, &all);
    all.extend(sidecars);
    if all.is_empty() && reports.is_empty() && clippings.is_none() {
        return Ok((0, 0));
    }
    let lib = bindery_catalogue::library::Library::open(library_root)?;
    let books = AnnotationBooks::new(&lib.books);
    let mut batch = Vec::with_capacity(all.len());
    let mut unmatched = 0usize;
    for ann in all {
        let (title, text) = if ann.kind == AnnotationKind::Bookmark {
            (ann.text.clone(), String::new())
        } else {
            (String::new(), ann.text.clone())
        };
        if text.trim().is_empty() && ann.note.trim().is_empty() && title.trim().is_empty() {
            continue;
        }
        let Some(book) = books.for_device(
            ann.book_uuid.as_deref(),
            &ann.book_title,
            ann.book_author.as_deref(),
        ) else {
            unmatched += 1;
            continue;
        };
        let format = book
            .formats
            .iter()
            .find(|f| f.name.eq_ignore_ascii_case(&ann.format))
            .map(|f| f.name.to_ascii_uppercase())
            .or_else(|| book.formats.first().map(|f| f.name.to_ascii_uppercase()))
            .unwrap_or_else(|| ann.format.clone());
        batch.push(NewAnnotation {
            book_id: book.id,
            format,
            annot_type: ann.kind.as_label().to_owned(),
            highlighted_text: text,
            notes: ann.note,
            title,
            color: ann.color.unwrap_or_else(|| "yellow".to_owned()),
            location: ann.location,
            annot_id: ann.annot_id,
            calibre_highlight: None,
            timestamp: ann.timestamp,
            user: Some(ann.source_user),
        });
    }
    let imported = import_extracted_batch(library_root, batch)?;
    for report in reports {
        report.save(library_root, &lib)?;
    }
    if let Some(path) = clippings {
        kindle::save_clippings(library_root, &lib, &path)?;
    }
    crate::diag::record(
        "annotations",
        "import_ok",
        format_args!(
            "root={} imported={imported} unmatched={unmatched}",
            crate::diag::quote(&device_root.display().to_string()),
        ),
    );
    Ok((imported, unmatched))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_fire_clippings_and_deeply_nested_bookmarks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let docs = root.join("Documents");
        let books = docs.join("Library/Author/Series/Volume");
        fs::create_dir_all(&books).unwrap();
        let txt = docs.join("My Clippings.txt");
        fs::write(&txt, "").unwrap();
        assert_eq!(clippings_path(&root).unwrap(), Some(txt));
        fs::write(books.join("A.pdf"), b"book").unwrap();
        fs::write(books.join("A.pdr"), [0; 13]).unwrap();
        assert_eq!(read_sidecars(&root, &[]).1.len(), 1);
    }

    fn dune_library(dir: &Path) -> (std::path::PathBuf, i64) {
        let lib = dir.join("Lib");
        bindery_catalogue::create(&lib).unwrap();
        let src = dir.join("dune.epub");
        fs::write(&src, b"dummy").unwrap();
        let book_id = bindery_catalogue::add(
            &lib,
            &src,
            &bindery_catalogue::Import {
                title: "Dune".into(),
                authors: vec!["Frank Herbert".into()],
                ..Default::default()
            },
        )
        .unwrap();
        (lib, book_id)
    }

    #[test]
    fn imports_kobo_sqlite_and_kindle_clippings_into_library() {
        let dir = tempfile::tempdir().unwrap();
        let (lib, book_id) = dune_library(dir.path());

        let dev = dir.path().join("Reader");
        fs::create_dir_all(dev.join(".kobo")).unwrap();
        fs::create_dir_all(dev.join("documents")).unwrap();
        let db = rusqlite::Connection::open(dev.join(".kobo/KoboReader.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE content (ContentID TEXT, ContentType INTEGER, Title TEXT, Attribution TEXT);
             CREATE TABLE Bookmark (BookmarkID TEXT, VolumeID TEXT, Text TEXT, Annotation TEXT, Type TEXT, StartContainerPath TEXT, Hidden INTEGER, Color INTEGER);
             INSERT INTO content VALUES ('file:///mnt/onboard/Dune.kepub.epub', 6, 'Dune', 'Frank Herbert');
             INSERT INTO Bookmark VALUES ('bm-1', 'file:///mnt/onboard/Dune.kepub.epub', 'The spice must flow.', 'Classic line', 'highlight', 'span#kobo.1.1', 0, 3);
             INSERT INTO Bookmark VALUES ('bm-hidden', 'file:///mnt/onboard/Dune.kepub.epub', 'Deleted highlight', '', 'highlight', 'span#kobo.1.2', 1, 0);
             INSERT INTO Bookmark VALUES ('bm-dogear', 'file:///mnt/onboard/Dune.kepub.epub', '', '', 'dogear', 'span#kobo.4.2', 0, NULL);",
        )
        .unwrap();
        drop(db);
        fs::write(
            dev.join("documents/My Clippings.txt"),
            "Dune (Frank Herbert)\n- Your Highlight on Location 12 | Added on Monday, April 1, 2026\n\nFear is the mind-killer.\n==========\n",
        )
        .unwrap();

        let (imported, unmatched) = import_from_mounted(&dev, &lib).unwrap();
        import_from_mounted(&dev, &lib).unwrap();
        let books = bindery_catalogue::library::Library::open(&lib).unwrap();
        let clippings: Vec<_> = books
            .books
            .iter()
            .filter(|b| b.title == "My Clippings")
            .collect();
        assert_eq!(clippings.len(), 1);
        assert_eq!(clippings[0].authors, ["Kindle"]);
        assert_eq!(clippings[0].tags, ["Clippings"]);
        assert_eq!(imported, 3);
        assert_eq!(unmatched, 0);
        let stored = bindery_catalogue::annotations::list(&lib, Some(book_id), None, None).unwrap();
        assert_eq!(stored.len(), 3);
        assert!(
            stored
                .iter()
                .any(|a| a.annot_type == "bookmark" && a.title == "span#kobo.4.2")
        );
        assert!(
            !stored
                .iter()
                .any(|a| a.highlighted_text.contains("Deleted"))
        );
        assert!(stored.iter().any(|a| a.highlighted_text.contains("spice")));
        assert!(stored.iter().any(|a| a.highlighted_text.contains("Fear")));
    }

    #[test]
    fn read_kobo_handles_missing_bookmark_type_and_color_columns() {
        let dir = tempfile::tempdir().unwrap();
        let dev = dir.path().join("OldKobo");
        fs::create_dir_all(dev.join(".kobo")).unwrap();
        let db = rusqlite::Connection::open(dev.join(".kobo/KoboReader.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE content (ContentID TEXT, ContentType INTEGER, Title TEXT, Attribution TEXT);
             CREATE TABLE Bookmark (BookmarkID TEXT, VolumeID TEXT, Text TEXT, Annotation TEXT, StartContainerPath TEXT, Hidden TEXT);
             INSERT INTO content VALUES ('file:///mnt/onboard/OldBook.epub', 6, 'Old Book', 'Author');
             INSERT INTO Bookmark VALUES ('bm-h', 'file:///mnt/onboard/OldBook.epub', 'Highlighted quote', '', 'loc1', 'false');
             INSERT INTO Bookmark VALUES ('bm-n', 'file:///mnt/onboard/OldBook.epub', '', 'Margin note', 'loc2', 'false');
             INSERT INTO Bookmark VALUES ('bm-b', 'file:///mnt/onboard/OldBook.epub', '', '', 'loc3', 'false');",
        )
        .unwrap();
        drop(db);

        let items = read_kobo(&dev).unwrap();
        assert_eq!(items.len(), 3);
        assert!(
            items
                .iter()
                .any(|i| i.kind == AnnotationKind::Highlight && i.text == "Highlighted quote")
        );
        assert!(
            items
                .iter()
                .any(|i| i.kind == AnnotationKind::Note && i.note == "Margin note")
        );
        assert!(
            items
                .iter()
                .any(|i| i.kind == AnnotationKind::Bookmark && i.text == "loc3")
        );
    }

    #[test]
    fn koreader_uses_doc_props_and_longest_title_match() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        bindery_catalogue::create(&lib).unwrap();
        let src = dir.path().join("book.epub");
        fs::write(&src, b"dummy").unwrap();
        let dune_id = bindery_catalogue::add(
            &lib,
            &src,
            &bindery_catalogue::Import {
                title: "Dune".into(),
                authors: vec!["Frank Herbert".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let messiah_id = bindery_catalogue::add(
            &lib,
            &src,
            &bindery_catalogue::Import {
                title: "Dune Messiah".into(),
                authors: vec!["Frank Herbert".into()],
                ..Default::default()
            },
        )
        .unwrap();

        let dev = dir.path().join("Reader");
        // 1. Directory stem does not match book title, but doc_props does!
        let sdr1 = dev.join("books/file_999.sdr");
        fs::create_dir_all(&sdr1).unwrap();
        fs::write(
            sdr1.join("metadata.epub.lua"),
            r#"return {
                ["doc_props"] = {
                    ["title"] = "Dune Messiah",
                    ["authors"] = "Frank Herbert",
                },
                ["annotations"] = {
                    [1] = {
                        ["datetime"] = "2026-04-01 10:00:00",
                        ["text"] = "From doc_props.",
                        ["page"] = 12,
                    },
                },
            }"#,
        )
        .unwrap();
        // 2. Fallback stem without doc_props: "Dune Messiah - Frank Herbert" must match Dune Messiah (longest), not Dune!
        let sdr2 = dev.join("books/Dune Messiah - Frank Herbert.sdr");
        fs::create_dir_all(&sdr2).unwrap();
        fs::write(
            sdr2.join("metadata.epub.lua"),
            r#"return {
                ["annotations"] = {
                    [1] = {
                        ["datetime"] = "2026-04-01 11:00:00",
                        ["text"] = "From longest substring fallback.",
                        ["page"] = 24,
                    },
                },
            }"#,
        )
        .unwrap();

        let (imported, unmatched) = import_from_mounted(&dev, &lib).unwrap();
        assert_eq!(imported, 2);
        assert_eq!(unmatched, 0);
        let dune_annots =
            bindery_catalogue::annotations::list(&lib, Some(dune_id), None, None).unwrap();
        assert!(
            dune_annots.is_empty(),
            "Dune must not steal Dune Messiah annotations"
        );
        let messiah_annots =
            bindery_catalogue::annotations::list(&lib, Some(messiah_id), None, None).unwrap();
        assert_eq!(messiah_annots.len(), 2);
    }

    #[test]
    fn kindle_clippings_matches_last_first_author_and_rejects_wrong_author() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        bindery_catalogue::create(&lib).unwrap();
        let src = dir.path().join("book.epub");
        fs::write(&src, b"dummy").unwrap();
        let frank_id = bindery_catalogue::add(
            &lib,
            &src,
            &bindery_catalogue::Import {
                title: "Dune".into(),
                authors: vec!["Frank Herbert".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let brian_id = bindery_catalogue::add(
            &lib,
            &src,
            &bindery_catalogue::Import {
                title: "Dune".into(),
                authors: vec!["Brian Herbert".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let leguin_id = bindery_catalogue::add(
            &lib,
            &src,
            &bindery_catalogue::Import {
                title: "A Wizard of Earthsea".into(),
                authors: vec!["Ursula K. Le Guin".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let jr_id = bindery_catalogue::add(
            &lib,
            &src,
            &bindery_catalogue::Import {
                title: "Suffix Book".into(),
                authors: vec!["John Smith Jr.".into()],
                ..Default::default()
            },
        )
        .unwrap();

        let dev = dir.path().join("Kindle");
        fs::create_dir_all(dev.join("documents")).unwrap();
        fs::write(
            dev.join("documents/My Clippings.txt"),
            concat!(
                "Dune (Herbert, Frank)\n",
                "- Your Highlight on Location 10 | Added on Monday, April 1, 2026\n\n",
                "Frank highlight.\n",
                "==========\n",
                "Dune (Herbert, Brian)\n",
                "- Your Highlight on Location 20 | Added on Monday, April 1, 2026\n\n",
                "Brian highlight.\n",
                "==========\n",
                "Dune (Someone, Else)\n",
                "- Your Highlight on Location 30 | Added on Monday, April 1, 2026\n\n",
                "Wrong author highlight.\n",
                "==========\n",
                "A Wizard of Earthsea (Le Guin, Ursula K.)\n",
                "- Your Highlight on Location 40 | Added on Monday, April 1, 2026\n\n",
                "Earthsea quote.\n",
                "==========\n",
                "Suffix Book (Smith, John, Jr.)\n",
                "- Your Highlight on Location 50 | Added on Monday, April 1, 2026\n\n",
                "Suffix quote.\n",
                "==========\n",
            ),
        )
        .unwrap();

        let (imported, unmatched) = import_from_mounted(&dev, &lib).unwrap();
        assert_eq!(imported, 4);
        assert_eq!(unmatched, 1);

        let frank_annots =
            bindery_catalogue::annotations::list(&lib, Some(frank_id), None, None).unwrap();
        assert_eq!(frank_annots.len(), 1);
        assert_eq!(frank_annots[0].highlighted_text, "Frank highlight.");

        let brian_annots =
            bindery_catalogue::annotations::list(&lib, Some(brian_id), None, None).unwrap();
        assert_eq!(brian_annots.len(), 1);
        assert_eq!(brian_annots[0].highlighted_text, "Brian highlight.");

        let leguin_annots =
            bindery_catalogue::annotations::list(&lib, Some(leguin_id), None, None).unwrap();
        assert_eq!(leguin_annots.len(), 1);
        assert_eq!(leguin_annots[0].highlighted_text, "Earthsea quote.");

        let jr_annots =
            bindery_catalogue::annotations::list(&lib, Some(jr_id), None, None).unwrap();
        assert_eq!(jr_annots.len(), 1);
        assert_eq!(jr_annots[0].highlighted_text, "Suffix quote.");
    }

    #[test]
    fn kindle_multiple_notes_at_same_location_do_not_collide() {
        let dir = tempfile::tempdir().unwrap();
        let (lib, book_id) = dune_library(dir.path());

        let dev = dir.path().join("Kindle");
        fs::create_dir_all(dev.join("documents")).unwrap();
        let path = dev.join("documents/My Clippings.txt");
        let prefix = "A long margin note with the same beginning. ".repeat(2);
        let clippings = format!(
            "Dune (Frank Herbert)\n- Your Note on Location 185 | Added on Monday, April 1, 2024 10:01:00 AM\n\n{prefix}First.\n==========\n\
             Dune (Frank Herbert)\n- Your Note on Location 185 | Added on Monday, April 1, 2024 10:02:00 AM\n\n{prefix}Second.\n==========\n"
        );
        fs::write(&path, clippings).unwrap();
        assert_eq!(import_from_mounted(&dev, &lib).unwrap(), (2, 0));
        use bindery_catalogue::annotations as a;
        let stored = a::list(&lib, Some(book_id), None, None).unwrap();
        assert_eq!(stored.len(), 2);
        assert!(stored.iter().any(|a| a.notes == format!("{prefix}First.")));
        assert!(stored.iter().any(|a| a.notes == format!("{prefix}Second.")));
        assert_eq!(
            a::import_from_file_scoped(&lib, None, "EPUB", &path).unwrap(),
            (0, 0)
        );
    }

    #[test]
    fn kindle_clipping_gains_a_note_across_import_paths_and_respects_local_changes() {
        use bindery_catalogue::annotations as a;
        let dir = tempfile::tempdir().unwrap();
        let (lib, book_id) = dune_library(dir.path());
        let dev = dir.path().join("Kindle");
        fs::create_dir_all(dev.join("documents")).unwrap();
        let path = dev.join("documents/My Clippings.txt");
        let highlight = "Dune (Frank Herbert)\n- Your Highlight on Location 185 | Added on Monday, April 1, 2024 10:00:00 AM\n\nArrakis.\n==========\n";
        let note = "Dune (Frank Herbert)\n- Your Note on Location 185 | Added on Monday, April 1, 2024 10:01:00 AM\n\nDesert planet.\n==========\n";
        fs::write(&path, highlight).unwrap();
        let from_file = || a::import_from_file_scoped(&lib, Some(book_id), "EPUB", &path).unwrap();
        let stored = || a::list(&lib, Some(book_id), None, None).unwrap();
        assert_eq!(from_file(), (1, 0));
        let first = stored().remove(0);
        fs::write(&path, format!("{highlight}{note}")).unwrap();
        assert_eq!(import_from_mounted(&dev, &lib).unwrap(), (1, 0));
        assert_eq!(stored().len(), 1);
        assert_eq!(stored()[0].id, first.id);
        assert_eq!(stored()[0].notes, "Desert planet.");
        a::update_note(&lib, first.id, "Local note", None).unwrap();
        assert_eq!(from_file(), (0, 0));
        assert_eq!(stored()[0].notes, "Local note");
        a::delete(&lib, first.id).unwrap();
        assert_eq!(import_from_mounted(&dev, &lib).unwrap(), (0, 0));
        assert!(stored().is_empty());
    }

    #[test]
    fn previous_import_ids_retain_local_edits_and_tombstones() {
        use bindery_catalogue::annotations as a;
        let dir = tempfile::tempdir().unwrap();
        let (lib, book_id) = dune_library(dir.path());
        for (user, old_id) in [
            ("kindle", "kindle:Dune: Part One:Location 185::Thought"),
            ("koreader", "koreader:Dune:note:Location 185::Thought"),
            ("viewer", "note:Location 185::Thought"),
        ] {
            let mut note = NewAnnotation {
                book_id,
                user: Some(user.into()),
                format: "EPUB".into(),
                annot_type: "note".into(),
                notes: "Thought".into(),
                location: "Location 185".into(),
                timestamp: Some(1000.0),
                annot_id: Some(old_id.into()),
                ..Default::default()
            };
            let old = a::add(&lib, &note).unwrap();
            note.annot_id = None;
            a::update_note(&lib, old.id, "My edit", None).unwrap();
            assert_eq!(import_extracted_batch(&lib, vec![note.clone()]).unwrap(), 0);
            let stored = a::list(&lib, Some(book_id), None, None).unwrap();
            assert_eq!(stored.len(), 1);
            assert_eq!(stored[0].notes, "My edit");
            assert_eq!(stored[0].annot_id, old_id);
            a::delete(&lib, old.id).unwrap();
            assert_eq!(import_extracted_batch(&lib, vec![note]).unwrap(), 0);
            assert!(a::list(&lib, Some(book_id), None, None).unwrap().is_empty());
        }
    }

    #[test]
    fn partial_bookmark_imports_keep_prior_positions_and_titles() {
        let dir = tempfile::tempdir().unwrap();
        let (lib, book_id) = dune_library(dir.path());
        let bookmark = |location: &str| NewAnnotation {
            book_id,
            user: Some("kobo".into()),
            format: "EPUB".into(),
            annot_type: "bookmark".into(),
            title: "Chapter 1".into(),
            location: location.into(),
            timestamp: Some(1000.0),
            ..Default::default()
        };
        assert_eq!(
            import_extracted_batch(&lib, vec![bookmark("p10")]).unwrap(),
            1
        );
        assert_eq!(
            import_extracted_batch(&lib, vec![bookmark("p20"), bookmark("p10")]).unwrap(),
            1
        );
        assert_eq!(
            import_extracted_batch(&lib, vec![bookmark("p20")]).unwrap(),
            0
        );
        let saved = bindery_catalogue::annotations::list(&lib, Some(book_id), None, None).unwrap();
        assert_eq!(saved.len(), 2);
        assert!(
            saved
                .iter()
                .any(|b| b.location == "p10" && b.title == "Chapter 1")
        );
        assert!(
            saved
                .iter()
                .any(|b| b.location == "p20" && b.title == "Chapter 1 (p20)")
        );
    }

    #[test]
    fn koreader_sidecar_uses_the_attached_format_instead_of_the_first_format() {
        use bindery_catalogue::annotations as a;
        let dir = tempfile::tempdir().unwrap();
        let (lib, book_id) = dune_library(dir.path());
        let pdf = dir.path().join("dune.pdf");
        fs::write(&pdf, b"dummy").unwrap();
        bindery_catalogue::attach_format(&lib, book_id, &pdf, false).unwrap();
        let dev = dir.path().join("reader");
        let sdr = dev.join("Dune.sdr");
        fs::create_dir_all(&sdr).unwrap();
        let path = sdr.join("metadata.pdf.lua");
        fs::write(&path, r#"return { ["annotations"] = { [1] = { ["datetime"] = "2024-03-11 10:05:00", ["note"] = "PDF note", ["page"] = 9 } } }"#).unwrap();
        assert_eq!(
            a::import_from_file_scoped(&lib, Some(book_id), "EPUB", &path).unwrap(),
            (1, 0)
        );
        assert_eq!(
            a::list(&lib, Some(book_id), None, None).unwrap()[0].format,
            "PDF"
        );
        assert_eq!(import_from_mounted(&dev, &lib).unwrap(), (0, 0));
    }

    #[test]
    fn koreader_edge_cases_timestamps_and_bookmark_invariants() {
        let dir = tempfile::tempdir().unwrap();
        let (lib, book_id) = dune_library(dir.path());

        let dev = dir.path().join("Device");
        fs::create_dir_all(dev.join(".kobo")).unwrap();
        fs::create_dir_all(dev.join("documents")).unwrap();

        // Kobo with DateCreated/DateModified and duplicate bookmark titles.
        let db = rusqlite::Connection::open(dev.join(".kobo/KoboReader.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE content (ContentID TEXT, ContentType INTEGER, Title TEXT, Attribution TEXT);
             CREATE TABLE Bookmark (BookmarkID TEXT, VolumeID TEXT, Text TEXT, Annotation TEXT, Type TEXT, StartContainerPath TEXT, Hidden INTEGER, Color INTEGER, DateCreated TEXT, DateModified TEXT);
             INSERT INTO content VALUES ('file:///mnt/onboard/Dune.kepub.epub', 6, 'Dune', 'Frank Herbert');
             INSERT INTO Bookmark VALUES ('bm-ts', 'file:///mnt/onboard/Dune.kepub.epub', 'Kobo timestamped quote', '', 'highlight', 'span#kobo.1.1', 0, 0, '2025-05-10T08:15:00Z', '   ');
             INSERT INTO Bookmark VALUES ('bm-dup-1', 'file:///mnt/onboard/Dune.kepub.epub', 'Chapter 1', '', 'bookmark', 'p10', 0, NULL, '2025-05-10T08:20:00Z', '');
             INSERT INTO Bookmark VALUES ('bm-dup-2', 'file:///mnt/onboard/Dune.kepub.epub', 'Chapter 1', '', 'bookmark', 'p20', 0, NULL, '2025-05-10T08:25:00Z', '');",
        )
        .unwrap();
        drop(db);

        // Kindle clippings with date-only timestamp.
        fs::write(
            dev.join("documents/My Clippings.txt"),
            "Dune (Frank Herbert)\n- Your Highlight on Location 99 | Added on Monday, April 1, 2026\n\nKindle dated quote.\n==========\n",
        )
        .unwrap();

        // KOReader sidecar with:
        // - two notes at the same location (must not collide)
        // - an OCR-less empty highlight (must be skipped without aborting batch)
        // - bogus `metadata.lua` / `metadata. .lua` / `metadata...lua` files (must be ignored)
        let sdr = dev.join("books/Dune.sdr");
        fs::create_dir_all(&sdr).unwrap();
        for bogus in ["metadata.lua", "metadata. .lua", "metadata...lua"] {
            fs::write(
                sdr.join(bogus),
                r#"return {
                    ["annotations"] = {
                        [1] = {
                            ["datetime"] = "2026-04-03 09:00:00",
                            ["text"] = "Should be ignored from bogus sidecar",
                            ["page"] = 1,
                        },
                    },
                }"#,
            )
            .unwrap();
        }
        fs::write(
            sdr.join("metadata.pdf.lua"),
            r#"return {
                ["doc_props"] = {
                    ["title"] = "Dune",
                    ["authors"] = "Frank Herbert",
                },
                ["annotations"] = {
                    [1] = {
                        ["datetime"] = "2026-04-03 10:00:00",
                        ["note"] = "First KOReader note at page 7",
                        ["page"] = 7,
                    },
                    [2] = {
                        ["datetime"] = "2026-04-03 10:05:00",
                        ["note"] = "Second KOReader note at page 7",
                        ["page"] = 7,
                    },
                    [3] = {
                        ["datetime"] = "2026-04-03 10:10:00",
                        ["drawer"] = "lighten",
                        ["text"] = "",
                        ["page"] = 8,
                    },
                },
            }"#,
        )
        .unwrap();

        let (imported, unmatched) = import_from_mounted(&dev, &lib).unwrap();
        assert_eq!(imported, 6);
        assert_eq!(unmatched, 0);

        let stored = bindery_catalogue::annotations::list(&lib, Some(book_id), None, None).unwrap();
        assert_eq!(stored.len(), 6);

        // Bogus sidecar names must be ignored.
        assert!(
            !stored
                .iter()
                .any(|a| a.highlighted_text.contains("bogus sidecar"))
        );

        assert_eq!(
            bindery_catalogue::annotations::import_from_file_scoped(
                &lib,
                Some(book_id),
                "EPUB",
                &sdr.join("metadata.pdf.lua")
            )
            .unwrap(),
            (0, 0)
        );

        // Both KOReader notes at page 7 must exist with distinct annot_ids and preserved timestamps.
        let ko_note_1 = stored
            .iter()
            .find(|a| a.notes == "First KOReader note at page 7")
            .expect("first KOReader note imported");
        let ko_note_2 = stored
            .iter()
            .find(|a| a.notes == "Second KOReader note at page 7")
            .expect("second KOReader note imported");
        assert_ne!(ko_note_1.annot_id, ko_note_2.annot_id);
        assert_eq!(
            ko_note_1.raw_data["timestamp"].as_str(),
            Some("2026-04-03T10:00:00+00:00")
        );
        assert_eq!(
            ko_note_2.raw_data["timestamp"].as_str(),
            Some("2026-04-03T10:05:00+00:00")
        );

        // Kobo & Kindle timestamps preserved.
        let kobo_hl = stored
            .iter()
            .find(|a| a.highlighted_text == "Kobo timestamped quote")
            .unwrap();
        assert_eq!(
            kobo_hl.raw_data["timestamp"].as_str(),
            Some("2025-05-10T08:15:00+00:00")
        );
        let kindle_hl = stored
            .iter()
            .find(|a| a.highlighted_text == "Kindle dated quote.")
            .unwrap();
        assert_eq!(
            kindle_hl.raw_data["timestamp"].as_str(),
            Some("2026-04-01T00:00:00+00:00")
        );

        // Mounted device bookmarks preserve annot_id == annot_data["title"] and disambiguate duplicates.
        let bookmarks: Vec<_> = stored
            .iter()
            .filter(|a| a.annot_type == "bookmark")
            .collect();
        assert_eq!(bookmarks.len(), 2);
        for bm in &bookmarks {
            assert_eq!(bm.annot_id, bm.title);
            assert_eq!(bm.raw_data["title"].as_str(), Some(bm.annot_id.as_str()));
        }
        assert!(bookmarks.iter().any(|b| b.annot_id == "Chapter 1 (p10)"));
        assert!(bookmarks.iter().any(|b| b.annot_id == "Chapter 1 (p20)"));
    }

    #[test]
    fn imports_non_utf8_kindle_clippings_and_legacy_kobo_content_type_16() {
        let dir = tempfile::tempdir().unwrap();
        let (lib, book_id) = dune_library(dir.path());

        let dev = dir.path().join("Reader");
        fs::create_dir_all(dev.join(".kobo")).unwrap();
        fs::create_dir_all(dev.join("documents")).unwrap();

        let db = rusqlite::Connection::open(dev.join(".kobo/KoboReader.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE content (ContentID TEXT, BookID TEXT, ContentType INTEGER, Title TEXT, Attribution TEXT);
             CREATE TABLE Bookmark (BookmarkID TEXT, VolumeID TEXT, Text TEXT, Annotation TEXT, Type TEXT, StartContainerPath TEXT, Hidden INTEGER);
             INSERT INTO content VALUES ('file:///mnt/onboard/legacy_file.epub', NULL, 16, 'Dune', 'Frank Herbert');
             INSERT INTO Bookmark VALUES ('bm-16', 'file:///mnt/onboard/legacy_file.epub', 'Legacy sideload highlight.', '', 'highlight', 'loc1', 0);",
        )
        .unwrap();
        drop(db);

        // Non-UTF-8 Latin-1 byte (0xE9 = 'é') inside My Clippings.txt must not abort import
        let mut clippings = Vec::new();
        clippings.extend_from_slice(b"Dune (Frank Herbert)\n- Your Highlight on Location 5 | Added on Monday, April 1, 2026\n\nCaf");
        clippings.push(0xE9);
        clippings.extend_from_slice(b" on Arrakis.\n==========\n");
        fs::write(dev.join("documents/My Clippings.txt"), clippings).unwrap();

        let (imported, unmatched) = import_from_mounted(&dev, &lib).unwrap();
        assert_eq!(imported, 2);
        assert_eq!(unmatched, 0);
        let stored = bindery_catalogue::annotations::list(&lib, Some(book_id), None, None).unwrap();
        assert_eq!(stored.len(), 2);
        assert!(
            stored
                .iter()
                .any(|a| a.highlighted_text == "Legacy sideload highlight.")
        );
        assert!(
            stored
                .iter()
                .any(|a| a.highlighted_text.contains("on Arrakis."))
        );
    }

    #[test]
    fn imports_non_utf8_koreader_sidecar_and_rejects_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let (lib, book_id) = dune_library(dir.path());

        let dev = dir.path().join("Reader");
        fs::create_dir_all(dev.join("Dune.sdr")).unwrap();
        let mut lua = Vec::new();
        lua.extend_from_slice(
            b"return {\n    [\"doc_props\"] = {\n        [\"title\"] = \"Dune\",\n        [\"authors\"] = \"Frank Herbert\",\n    },\n    [\"annotations\"] = {\n        [1] = {\n            [\"datetime\"] = \"2026-04-03 10:00:00\",\n            [\"drawer\"] = \"lighten\",\n            [\"text\"] = \"Caf",
        );
        lua.push(0xE9);
        lua.extend_from_slice(
            b" on Caladan\",\n            [\"page\"] = 12,\n        },\n    },\n}\n",
        );
        fs::write(dev.join("Dune.sdr/metadata.epub.lua"), lua).unwrap();

        let (imported, unmatched) = import_from_mounted(&dev, &lib).unwrap();
        assert_eq!(imported, 1);
        assert_eq!(unmatched, 0);
        let stored = bindery_catalogue::annotations::list(&lib, Some(book_id), None, None).unwrap();
        assert_eq!(stored.len(), 1);
        assert!(stored[0].highlighted_text.contains("on Caladan"));

        #[cfg(unix)]
        {
            let outside_clip = dir.path().join("outside_clippings.txt");
            fs::write(&outside_clip, b"Dune (Frank Herbert)\n==========\n").unwrap();
            let clip_dev = dir.path().join("ClipLink");
            fs::create_dir_all(clip_dev.join("documents")).unwrap();
            std::os::unix::fs::symlink(&outside_clip, clip_dev.join("documents/My Clippings.txt"))
                .unwrap();
            assert!(import_from_mounted(&clip_dev, &lib).is_err());

            let outside_db = dir.path().join("outside.sqlite");
            fs::write(&outside_db, b"not-a-db").unwrap();
            let kobo_dev = dir.path().join("KoboLink");
            fs::create_dir_all(kobo_dev.join(".kobo")).unwrap();
            std::os::unix::fs::symlink(&outside_db, kobo_dev.join(".kobo/KoboReader.sqlite"))
                .unwrap();
            assert!(import_from_mounted(&kobo_dev, &lib).is_err());
        }
    }

    #[test]
    fn kobo_fallback_title_strips_kepub_epub_double_extension() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        bindery_catalogue::create(&lib).unwrap();
        let src = dir.path().join("it.epub");
        fs::write(&src, b"dummy").unwrap();
        let book_id = bindery_catalogue::add(
            &lib,
            &src,
            &bindery_catalogue::Import {
                title: "It".into(),
                authors: vec!["Stephen King".into()],
                ..Default::default()
            },
        )
        .unwrap();

        let dev = dir.path().join("KoboShort");
        fs::create_dir_all(dev.join(".kobo")).unwrap();
        let db = rusqlite::Connection::open(dev.join(".kobo/KoboReader.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE content (ContentID TEXT, ContentType INTEGER, Title TEXT, Attribution TEXT);
             CREATE TABLE Bookmark (BookmarkID TEXT, VolumeID TEXT, Text TEXT, Annotation TEXT, Type TEXT, StartContainerPath TEXT, Hidden INTEGER, Color INTEGER);
             INSERT INTO Bookmark VALUES ('bm-it', 'file:///mnt/onboard/It.kepub.epub', 'They all float.', '', 'highlight', 'span#kobo.1.1', 0, 0);",
        )
        .unwrap();
        drop(db);

        let (imported, unmatched) = import_from_mounted(&dev, &lib).unwrap();
        assert_eq!(imported, 1);
        assert_eq!(unmatched, 0);
        let stored = bindery_catalogue::annotations::list(&lib, Some(book_id), None, None).unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].highlighted_text, "They all float.");
    }

    #[test]
    fn read_sidecars_skips_trash_and_system_directories() {
        let dir = tempfile::tempdir().unwrap();
        let (lib, book_id) = dune_library(dir.path());
        let dev = dir.path().join("Reader");
        let lua = |quote: &str| {
            format!(
                "return {{\n    [\"doc_props\"] = {{\n        [\"title\"] = \"Dune\",\n        [\"authors\"] = \"Frank Herbert\",\n    }},\n    [\"annotations\"] = {{\n        [1] = {{\n            [\"datetime\"] = \"2026-04-03 10:00:00\",\n            [\"drawer\"] = \"lighten\",\n            [\"text\"] = \"{quote}\",\n            [\"page\"] = 12,\n        }},\n    }},\n}}\n"
            )
        };
        for trash in [
            ".Trashes/501/Dune.sdr",
            ".Trash-1000/files/Dune.sdr",
            "$RECYCLE.BIN/Dune.sdr",
            ".bindery-remove-1/Dune.sdr",
        ] {
            let p = dev.join(trash);
            fs::create_dir_all(&p).unwrap();
            fs::write(p.join("metadata.epub.lua"), lua("Deleted highlight")).unwrap();
        }
        fs::create_dir_all(dev.join("Books/Dune.sdr")).unwrap();
        fs::write(
            dev.join("Books/Dune.sdr/metadata.epub.lua"),
            lua("Active highlight"),
        )
        .unwrap();

        let (imported, unmatched) = import_from_mounted(&dev, &lib).unwrap();
        assert_eq!(imported, 1);
        assert_eq!(unmatched, 0);
        let stored = bindery_catalogue::annotations::list(&lib, Some(book_id), None, None).unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].highlighted_text, "Active highlight");
    }

    #[test]
    fn mounted_import_rejects_sequel_and_substring_false_matches_and_preserves_edited_notes() {
        let dir = tempfile::tempdir().unwrap();
        let (lib, dune_id) = dune_library(dir.path());
        let emma_src = dir.path().join("emma.epub");
        fs::write(&emma_src, b"dummy").unwrap();
        let emma_id = bindery_catalogue::add(
            &lib,
            &emma_src,
            &bindery_catalogue::Import {
                title: "Emma".into(),
                authors: vec!["Jane Austen".into()],
                ..Default::default()
            },
        )
        .unwrap();

        let dev = dir.path().join("Reader");
        fs::create_dir_all(dev.join("documents")).unwrap();
        fs::write(
            dev.join("documents/My Clippings.txt"),
            "Dune (Frank Herbert)\n- Your Highlight on Location 10 | Added on Monday, January 1, 2024\n\nSpice quote\n==========\n\
             Dune Messiah (Frank Herbert)\n- Your Highlight on Location 20 | Added on Monday, January 1, 2024\n\nSequel quote\n==========\n\
             Dune: Special Edition (Frank Herbert)\n- Your Highlight on Location 30 | Added on Monday, January 1, 2024\n\nEdition quote\n==========\n\
             The Dilemma\n- Your Highlight on Location 40 | Added on Monday, January 1, 2024\n\nUnrelated quote\n==========\n",
        )
        .unwrap();

        let (imported, unmatched) = import_from_mounted(&dev, &lib).unwrap();
        assert_eq!(imported, 2);
        assert_eq!(unmatched, 2);
        let dune_anns =
            bindery_catalogue::annotations::list(&lib, Some(dune_id), None, None).unwrap();
        assert_eq!(dune_anns.len(), 2);
        assert!(
            !dune_anns
                .iter()
                .any(|a| a.highlighted_text.contains("Sequel"))
        );
        assert!(
            bindery_catalogue::annotations::list(&lib, Some(emma_id), None, None)
                .unwrap()
                .is_empty()
        );

        // Editing a note in Bindery survives reimporting the exact same mounted Kindle clippings.
        let spice = dune_anns
            .iter()
            .find(|a| a.highlighted_text == "Spice quote")
            .unwrap();
        bindery_catalogue::annotations::update_note(&lib, spice.id, "Preserved edit", None)
            .unwrap();
        import_from_mounted(&dev, &lib).unwrap();
        let after = bindery_catalogue::annotations::list(&lib, Some(dune_id), None, None).unwrap();
        let spice_after = after
            .iter()
            .find(|a| a.highlighted_text == "Spice quote")
            .unwrap();
        assert_eq!(spice_after.notes, "Preserved edit");

        // Multi-delimiter titles (e.g. "Dune: Book 1: Special Edition") generate every
        // delimiter prefix so longest-prefix disambiguation attaches to "Dune: Book 1".
        let book1_src = dir.path().join("dune_book1.epub");
        fs::write(&book1_src, b"dummy").unwrap();
        let book1_id = bindery_catalogue::add(
            &lib,
            &book1_src,
            &bindery_catalogue::Import {
                title: "Dune: Book 1".into(),
                authors: vec!["Frank Herbert".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let dev2 = dir.path().join("ReaderMultiDelim");
        fs::create_dir_all(dev2.join("documents")).unwrap();
        fs::write(
            dev2.join("documents/My Clippings.txt"),
            "Dune: Book 1: Special Edition (Frank Herbert)\n- Your Highlight on Location 55 | Added on Monday, January 2, 2024\n\nBook one quote\n==========\n",
        )
        .unwrap();
        let (imp2, unm2) = import_from_mounted(&dev2, &lib).unwrap();
        assert_eq!((imp2, unm2), (1, 0));
        let book1_anns =
            bindery_catalogue::annotations::list(&lib, Some(book1_id), None, None).unwrap();
        assert_eq!(book1_anns.len(), 1);
        assert_eq!(book1_anns[0].highlighted_text, "Book one quote");
    }

    #[test]
    fn short_substring_author_does_not_false_match_and_kobo_handles_missing_hidden_and_text_color()
    {
        let dir = tempfile::tempdir().unwrap();
        let (lib, dune_id) = dune_library(dir.path());
        // Add a second book with a short author name "Li"
        let short_src = dir.path().join("short.epub");
        fs::write(&short_src, b"dummy").unwrap();
        let li_id = bindery_catalogue::add(
            &lib,
            &short_src,
            &bindery_catalogue::Import {
                title: "Wonderland".into(),
                authors: vec!["Li".into()],
                ..Default::default()
            },
        )
        .unwrap();

        let dev = dir.path().join("ShortAuthorDev");
        fs::create_dir_all(dev.join("documents")).unwrap();
        fs::write(
            dev.join("documents/My Clippings.txt"),
            "Dune (An)\n- Your Highlight on Location 10 | Added on Monday, January 1, 2024\n\nWrong short author\n==========\n\
             Dune (He)\n- Your Highlight on Location 12 | Added on Monday, January 1, 2024\n\nAnother wrong short author\n==========\n\
             Wonderland (Alice Smith)\n- Your Highlight on Location 20 | Added on Monday, January 1, 2024\n\nAlice is not Li\n==========\n\
             Dune (Herbert)\n- Your Highlight on Location 30 | Added on Monday, January 1, 2024\n\nToken subset matches\n==========\n",
        )
        .unwrap();
        let (imported, unmatched) = import_from_mounted(&dev, &lib).unwrap();
        assert_eq!(imported, 1);
        assert_eq!(unmatched, 3);
        let dune_anns =
            bindery_catalogue::annotations::list(&lib, Some(dune_id), None, None).unwrap();
        assert_eq!(dune_anns.len(), 1);
        assert_eq!(dune_anns[0].highlighted_text, "Token subset matches");
        assert!(
            bindery_catalogue::annotations::list(&lib, Some(li_id), None, None)
                .unwrap()
                .is_empty()
        );

        // Legacy Kobo DB without Bookmark.Hidden and with TEXT Bookmark.Color values.
        let kobo = dir.path().join("LegacyKobo");
        fs::create_dir_all(kobo.join(".kobo")).unwrap();
        let db = rusqlite::Connection::open(kobo.join(".kobo/KoboReader.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE content(ContentID TEXT, BookID TEXT, Title TEXT, Attribution TEXT);
             CREATE TABLE Bookmark(BookmarkID TEXT, VolumeID TEXT, Text TEXT, Annotation TEXT, Type TEXT, StartContainerPath TEXT, Color TEXT, DateModified TEXT);
             INSERT INTO content VALUES ('file:///mnt/onboard/Dune.epub', NULL, 'Dune', 'Frank Herbert');
             INSERT INTO Bookmark VALUES ('bm1', 'file:///mnt/onboard/Dune.epub', 'Legacy highlight', 'Note', 'highlight', 'loc1', 'yellow', '2024-01-01T00:00:00Z');
             INSERT INTO Bookmark VALUES ('bm2', 'file:///mnt/onboard/Dune.epub', 'Empty color', '', 'highlight', 'loc2', '', '2024-01-01T00:00:00Z');
             INSERT INTO Bookmark VALUES ('bm3', 'file:///mnt/onboard/Dune.epub', 'Numeric text color', '', 'highlight', 'loc3', '2', '2024-01-01T00:00:00Z');",
        )
        .unwrap();
        drop(db);
        let anns = read_kobo(&kobo).unwrap();
        assert_eq!(anns.len(), 3);
        assert_eq!(anns[0].color.as_deref(), Some("yellow"));
        assert_eq!(anns[1].color, None);
        assert_eq!(anns[2].color.as_deref(), Some("blue"));
    }

    #[test]
    fn nfd_macos_diacritics_match_nfc_library_titles_and_authors() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        bindery_catalogue::create(&lib).unwrap();
        let src = dir.path().join("les_miserables.epub");
        fs::write(&src, b"dummy").unwrap();
        let book_id = bindery_catalogue::add(
            &lib,
            &src,
            &bindery_catalogue::Import {
                title: "Les Misérables".into(),
                authors: vec!["Molière".into()],
                ..Default::default()
            },
        )
        .unwrap();

        let dev = dir.path().join("MacReader");
        fs::create_dir_all(dev.join("Les Mise\u{0301}rables.sdr")).unwrap();
        fs::write(
            dev.join("Les Mise\u{0301}rables.sdr/metadata.epub.lua"),
            "return {\n    [\"doc_props\"] = {\n        [\"authors\"] = \"Molie\u{0300}re\",\n    },\n    [\"annotations\"] = {\n        [1] = {\n            [\"datetime\"] = \"2026-04-03 10:00:00\",\n            [\"drawer\"] = \"lighten\",\n            [\"text\"] = \"NFD sidecar quote\",\n            [\"page\"] = 7,\n        },\n    },\n}\n",
        )
        .unwrap();
        fs::create_dir_all(dev.join("documents")).unwrap();
        fs::write(
            dev.join("documents/My Clippings.txt"),
            "Les Mise\u{0301}rables (Molie\u{0300}re)\n- Your Highlight on Location 15 | Added on Monday, January 1, 2024\n\nNFD clipping quote\n==========\n",
        )
        .unwrap();

        let (imported, unmatched) = import_from_mounted(&dev, &lib).unwrap();
        assert_eq!((imported, unmatched), (2, 0));
        let stored = bindery_catalogue::annotations::list(&lib, Some(book_id), None, None).unwrap();
        assert_eq!(stored.len(), 2);
        assert!(
            stored
                .iter()
                .any(|a| a.highlighted_text == "NFD sidecar quote")
        );
        assert!(
            stored
                .iter()
                .any(|a| a.highlighted_text == "NFD clipping quote")
        );
    }
}
