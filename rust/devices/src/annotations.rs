//! Extract annotations (highlights, notes, bookmarks) from mounted e-readers
//! (Kobo `KoboReader.sqlite`, Kindle `My Clippings.txt`, and KOReader `.sdr` sidecars)
//! and import them into Bindery's Calibre-compatible `annotations` table.

use bindery_catalogue::annotations::{NewAnnotation, add_many};
use bindery_formats::annotations::{
    AnnotationKind, ExtractedAnnotation, parse_kindle_clippings, parse_koreader_lua,
};
use rusqlite::OpenFlags;
use std::{fs, io, path::Path};

#[derive(Debug, Clone, PartialEq, Eq)]
struct DeviceAnnotation {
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
    let db_path = device_root.join(".kobo").join("KoboReader.sqlite");
    if !db_path.is_file() {
        return Ok(Vec::new());
    }
    let db = crate::folder::open_sqlite(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(io::Error::other)?;
    let (has_color, has_type) = db
        .prepare("PRAGMA table_info(Bookmark)")
        .and_then(|mut s| {
            let mut rows = s.query([])?;
            let mut color = false;
            let mut kind = false;
            while let Some(r) = rows.next()? {
                let col: String = r.get(1)?;
                if col.eq_ignore_ascii_case("Color") {
                    color = true;
                } else if col.eq_ignore_ascii_case("Type") {
                    kind = true;
                }
            }
            Ok((color, kind))
        })
        .unwrap_or((false, false));
    let type_expr = if has_type {
        "COALESCE(b.Type, '')"
    } else {
        "''"
    };
    let color_expr = if has_color { "b.Color" } else { "NULL" };
    let sql = format!(
        "SELECT b.BookmarkID, b.VolumeID, COALESCE(c.Title, ''), c.Attribution,
                COALESCE(b.Text, ''), COALESCE(b.Annotation, ''), {type_expr},
                COALESCE(b.StartContainerPath, ''), {color_expr}
         FROM Bookmark b
         LEFT JOIN content c ON c.ContentID = b.VolumeID AND c.ContentType = 6
         WHERE lower(CAST(COALESCE(b.Hidden, 'false') AS TEXT)) NOT IN ('true', '1')"
    );
    let Ok(mut stmt) = db.prepare(&sql) else {
        return Ok(Vec::new());
    };
    let rows = stmt
        .query_map([], |r| {
            let bookmark_id: String = r.get(0)?;
            let volume_id: String = r.get(1)?;
            let title: String = r.get(2)?;
            let author: Option<String> = r.get(3)?;
            let text: String = r.get(4)?;
            let note: String = r.get(5)?;
            let kind_str: String = r.get(6)?;
            let loc: String = r.get(7)?;
            let color: Option<i64> = r.get(8)?;
            Ok((
                bookmark_id,
                volume_id,
                title,
                author,
                text,
                note,
                kind_str,
                loc,
                color,
            ))
        })
        .map_err(io::Error::other)?;
    let mut out = Vec::new();
    for row in rows {
        let (bookmark_id, volume_id, title, author, text, note, kind_str, loc, color) =
            row.map_err(io::Error::other)?;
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
            Path::new(&volume_id)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(&volume_id)
                .to_owned()
        } else {
            title.trim().to_owned()
        };
        out.push(DeviceAnnotation {
            book_title: resolved_title,
            book_author: author.filter(|a| !a.trim().is_empty()),
            format: format_from_volume_id(&volume_id),
            source_user: "kobo".to_owned(),
            kind,
            text,
            note,
            color: kobo_color_name(color),
            location: loc,
            annot_id: Some(format!("kobo:{bookmark_id}")),
        });
    }
    Ok(out)
}

/// Read highlights, notes, and bookmarks from a mounted Kindle's `documents/My Clippings.txt`.
fn read_kindle_clippings(device_root: &Path) -> io::Result<Vec<DeviceAnnotation>> {
    let candidates = [
        device_root.join("documents").join("My Clippings.txt"),
        device_root.join("My Clippings.txt"),
    ];
    let Some(path) = candidates.into_iter().find(|p| p.is_file()) else {
        return Ok(Vec::new());
    };
    let raw = fs::read_to_string(path)?;
    let items: Vec<ExtractedAnnotation> = parse_kindle_clippings(&raw);
    Ok(items
        .into_iter()
        .filter_map(|item| {
            let title = item.book_title?;
            let id = format!(
                "kindle:{}:{}:{}:{}",
                title,
                item.location,
                item.text.chars().take(48).collect::<String>(),
                item.note.chars().take(48).collect::<String>(),
            );
            Some(DeviceAnnotation {
                book_title: title,
                book_author: item.book_author,
                format: "AZW3".to_owned(),
                source_user: "kindle".to_owned(),
                kind: item.kind,
                text: item.text,
                note: item.note,
                color: item.color,
                location: item.location,
                annot_id: Some(id),
            })
        })
        .collect())
}

/// Scan KOReader `.sdr/metadata.*.lua` sidecars on a mounted reader (bounded depth).
fn read_koreader_sidecars(device_root: &Path) -> Vec<DeviceAnnotation> {
    let mut out = Vec::new();
    let mut stack = vec![(device_root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > 4 {
            continue;
        }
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
                stack.push((path, depth + 1));
            } else if ft.is_file()
                && dir
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("sdr"))
                && let Some(name) = path.file_name().and_then(|n| n.to_str())
                && name.starts_with("metadata.")
                && name.ends_with(".lua")
                && let Ok(raw) = fs::read_to_string(&path)
            {
                let fmt = name
                    .strip_prefix("metadata.")
                    .and_then(|s| s.strip_suffix(".lua"))
                    .unwrap_or("epub")
                    .to_ascii_uppercase();
                let stem = dir
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default()
                    .to_owned();
                for item in parse_koreader_lua(&raw) {
                    let id = format!(
                        "koreader:{}:{}:{}",
                        stem,
                        item.location,
                        item.text.chars().take(48).collect::<String>()
                    );
                    let book_title = item.book_title.unwrap_or_else(|| stem.clone());
                    out.push(DeviceAnnotation {
                        book_title,
                        book_author: item.book_author,
                        format: fmt.clone(),
                        source_user: "koreader".to_owned(),
                        kind: item.kind,
                        text: item.text,
                        note: item.note,
                        color: item.color,
                        location: item.location,
                        annot_id: Some(id),
                    });
                }
            }
        }
    }
    out
}

fn normalize_match(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn author_variants(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |s: &str| {
        let norm = normalize_match(s);
        if !norm.is_empty() && !out.contains(&norm) {
            out.push(norm);
        }
    };
    push(raw);
    let multi = raw.contains([';', '&']);
    if !multi {
        if let Some((last, first)) = raw.split_once(',') {
            push(&format!("{first} {last}"));
        }
    } else {
        for part in raw.split([';', '&']) {
            let part = part.trim();
            if normalize_match(part).len() < 3 {
                continue;
            }
            push(part);
            if let Some((last, first)) = part.split_once(',') {
                push(&format!("{first} {last}"));
            }
        }
    }
    out
}

fn author_tokens(raw: &str) -> Vec<String> {
    let mut tokens: Vec<String> = raw
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .collect();
    tokens.sort();
    tokens.dedup();
    tokens
}

/// Import annotations from a mounted reader (Kobo, Kindle, or KOReader) into Bindery's library,
/// matching each entry to a library book by normalized title (and author when ambiguous).
pub fn import_from_mounted(
    device_root: &Path,
    library_root: &Path,
) -> bindery_catalogue::Result<(usize, usize)> {
    let mut all = read_kobo(device_root)?;
    all.extend(read_kindle_clippings(device_root)?);
    all.extend(read_koreader_sidecars(device_root));
    if all.is_empty() {
        return Ok((0, 0));
    }
    let lib = bindery_catalogue::library::Library::open(library_root)?;
    let mut batch = Vec::with_capacity(all.len());
    let mut unmatched = 0usize;
    for ann in all {
        let needle = normalize_match(&ann.book_title);
        if needle.is_empty() {
            unmatched += 1;
            continue;
        }
        let raw_author = ann
            .book_author
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let author_variants_needle = raw_author.map(author_variants).unwrap_or_default();
        let author_tokens_needle = raw_author.map(author_tokens).unwrap_or_default();
        let author_matches = |b: &bindery_catalogue::library::Book| {
            if author_variants_needle.is_empty() {
                return true;
            }
            let candidates = b
                .authors
                .iter()
                .chain(b.extra.get("author_sort").into_iter().flatten());
            let mut any_candidate = false;
            for candidate in candidates {
                let cand_variants = author_variants(candidate);
                if cand_variants.is_empty() {
                    continue;
                }
                any_candidate = true;
                if cand_variants.iter().any(|cv| {
                    author_variants_needle
                        .iter()
                        .any(|nv| cv.contains(nv) || nv.contains(cv))
                }) {
                    return true;
                }
                if !author_tokens_needle.is_empty()
                    && author_tokens(candidate) == author_tokens_needle
                {
                    return true;
                }
            }
            !any_candidate
        };
        let matched = lib
            .books
            .iter()
            .find(|b| normalize_match(&b.title) == needle && author_matches(b))
            .or_else(|| {
                lib.books
                    .iter()
                    .filter(|b| {
                        let bt = normalize_match(&b.title);
                        bt.len() >= 4 && needle.contains(&bt) && author_matches(b)
                    })
                    .max_by_key(|b| normalize_match(&b.title).len())
            });
        let Some(book) = matched else {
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
        let (title, text) = if ann.kind == AnnotationKind::Bookmark {
            (ann.text.clone(), String::new())
        } else {
            (String::new(), ann.text.clone())
        };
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
            user: Some(ann.source_user),
            ..Default::default()
        });
    }
    let imported = add_many(library_root, &batch)?;
    Ok((imported, unmatched))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_kobo_sqlite_and_kindle_clippings_into_library() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        bindery_catalogue::create(&lib).unwrap();
        let src = dir.path().join("dune.epub");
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
        let lib = dir.path().join("Lib");
        bindery_catalogue::create(&lib).unwrap();
        let src = dir.path().join("dune.epub");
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

        let dev = dir.path().join("Kindle");
        fs::create_dir_all(dev.join("documents")).unwrap();
        fs::write(
            dev.join("documents/My Clippings.txt"),
            concat!(
                "Dune (Frank Herbert)\n",
                "- Your Note on Location 185 | Added on Monday, April 1, 2026 10:01:00 AM\n\n",
                "First margin thought.\n",
                "==========\n",
                "Dune (Frank Herbert)\n",
                "- Your Note on Location 185 | Added on Monday, April 1, 2026 10:02:00 AM\n\n",
                "Second margin thought.\n",
                "==========\n",
            ),
        )
        .unwrap();

        let (imported, unmatched) = import_from_mounted(&dev, &lib).unwrap();
        assert_eq!(imported, 2);
        assert_eq!(unmatched, 0);

        let stored = bindery_catalogue::annotations::list(&lib, Some(book_id), None, None).unwrap();
        assert_eq!(stored.len(), 2);
        assert_ne!(stored[0].annot_id, stored[1].annot_id);
        assert!(stored.iter().any(|a| a.notes == "First margin thought."));
        assert!(stored.iter().any(|a| a.notes == "Second margin thought."));
    }
}
