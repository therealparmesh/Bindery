//! Kindle bookmark imports for MOBI (MBP), PDF (PDR) and Topaz (TAN).
mod topaz;
use super::{AnnotationKind, DeviceAnnotation};
use crate::{DeviceBook, folder};
use bindery_catalogue::{self as catalogue, library::Library};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

// Sort bookmarks before annotations at the same offset without moving them
// across a displayed location boundary (one location is 150 bytes in MOBI).
type Entries = BTreeMap<(u32, bool), (AnnotationKind, String)>;

fn word(data: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        data.get(offset..)?.get(..4)?.try_into().ok()?,
    ))
}

fn pdf(data: &[u8]) -> Option<(Entries, i64)> {
    let mut offset = 0;
    let mut marks = Entries::new();
    let mut rest = data.get(13..)?;
    for _ in 0..word(data, 9)? {
        let size = usize::from(u16::from_be_bytes(rest.get(5..7)?.try_into().ok()?));
        let label = std::str::from_utf8(rest.get(7..7 + size)?).ok()?;
        if let Ok(page) = label.parse::<u32>() {
            offset = i64::from(word(rest, 1)?) - i64::from(page);
            marks.insert(
                (page, false),
                (AnnotationKind::Bookmark, format!("Page {page}")),
            );
        }
        rest = rest.get(7 + size..)?;
    }
    Some((marks, i64::from(word(data, 5)?) - offset))
}

fn mobi(data: &[u8]) -> Option<(Entries, u32)> {
    let header = data.get(word(data, 0x4e)? as usize..)?;
    let last = word(header, 12)?;
    let mut rest = header.get(8..)?.get(word(header, 4)? as usize..)?;
    let mut location = None;
    let mut kind = None;
    let mut marks = Entries::new();
    while rest.starts_with(b"DATA") || rest.starts_with(b"BKMK") {
        let size = word(rest, 4)? as usize;
        let bookmark = rest.starts_with(b"BKMK");
        let (body, tail) = rest.get(8..)?.split_at_checked(size)?;
        rest = tail;
        if bookmark {
            let end = word(body, 8)?;
            if let Some(entry) = marks.remove(&(end, true)) {
                marks.insert((word(body, 0)?, true), entry);
            } else if end != last {
                marks.insert(
                    (end, false),
                    (
                        AnnotationKind::Bookmark,
                        format!("Location {}", end / 150 + 1),
                    ),
                );
            }
        } else if body.starts_with(b"EBAR") {
            location = Some(word(body, 44)?);
            kind = Some(AnnotationKind::Highlight);
        } else if body.is_empty() {
            kind = Some(AnnotationKind::Note);
        } else if let (Some(pos), Some(kind)) = (location, kind.take()) {
            let (units, remainder) = body.as_chunks::<2>();
            if remainder.is_empty() {
                let text = char::decode_utf16(units.iter().copied().map(u16::from_be_bytes))
                    .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
                    .collect();
                marks.insert((pos, true), (kind, text));
            }
        }
    }
    Some((marks, last))
}

fn companion<'a>(path: &Path, formats: &[&'a str]) -> Option<(&'a str, PathBuf)> {
    let find_in = |dir: &Path, stem: &std::ffi::OsStr| -> Option<(&'a str, PathBuf)> {
        formats.iter().find_map(|&ext| {
            [ext.to_owned(), ext.to_ascii_uppercase()]
                .into_iter()
                .find_map(|suffix| {
                    let mut name = stem.to_os_string();
                    name.push(".");
                    name.push(&suffix);
                    let file = dir.join(name);
                    file.symlink_metadata()
                        .is_ok_and(|m| m.is_file())
                        .then_some((ext, file))
                })
        })
    };
    if let (Some(parent), Some(stem)) = (path.parent(), path.file_stem())
        && let Some(found) = find_in(parent, stem)
    {
        return Some(found);
    }
    let parent = path.parent()?;
    if parent
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("sdr"))
        && let Some(grandparent) = parent.parent()
    {
        if let Some(sdr_stem) = parent.file_stem()
            && let Some(found) = find_in(grandparent, sdr_stem)
        {
            return Some(found);
        }
        if let Some(file_stem) = path.file_stem()
            && parent.file_stem() != Some(file_stem)
            && let Some(found) = find_in(grandparent, file_stem)
        {
            return Some(found);
        }
    }
    None
}

pub(super) fn read(
    root: &Path,
    files: Vec<PathBuf>,
    clippings: &[DeviceAnnotation],
    out: &mut Vec<DeviceAnnotation>,
) -> Vec<Report> {
    let mut reports = Vec::new();
    if files.is_empty() {
        return reports;
    }
    let cache = folder::read_device_json::<Vec<serde_json::Value>>(root, "metadata.calibre", None)
        .unwrap_or_default()
        .iter()
        .filter_map(|v| DeviceBook::from_metadata(v).ok())
        .map(|book| (book.path.clone(), book))
        .collect::<BTreeMap<_, _>>();
    for path in files {
        let is_pdf = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("pdr"));
        let is_topaz = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("tan"));
        let formats: &[&str] = if is_topaz {
            &["tpz", "azw1"]
        } else if is_pdf {
            &["pdf"]
        } else {
            &["azw3", "azw", "mobi", "prc", "txt"]
        };
        let Some((format, source)) = companion(&path, formats) else {
            continue;
        };
        let Ok(meta) = path.symlink_metadata() else {
            continue;
        };
        if !meta.is_file() || meta.len() > 16 * 1024 * 1024 {
            continue;
        }
        let Ok(data) = fs::read(&path) else { continue };
        let Ok(rel) = source.strip_prefix(root) else {
            continue;
        };
        let rel = rel.to_string_lossy().replace('\\', "/");
        let book = cache
            .get(&rel)
            .cloned()
            .unwrap_or_else(|| folder::scan_book(&source, root, "KINDLE", rel));
        let location = |pos| {
            if is_topaz {
                topaz::location(pos)
            } else {
                pos / 150 + 1
            }
        };
        let (entries, position, percent, timestamp) = if is_pdf {
            let Some((entries, page)) = pdf(&data) else {
                continue;
            };
            (entries, page.to_string(), 0, modified(&meta))
        } else {
            let (parsed, len, timestamp) = if is_topaz {
                (
                    topaz::marks(&data, &book.title, clippings),
                    topaz::length(&source).unwrap_or(0),
                    modified(&meta),
                )
            } else {
                (
                    mobi(&data),
                    crate::kindle::Mobi::read(&source)
                        .ok()
                        .flatten()
                        .map_or(0, |b| b.length),
                    word(&data, 0x24).map(f64::from),
                )
            };
            let Some((entries, last)) = parsed else {
                continue;
            };
            let percent = (100 * u64::from(last))
                .checked_div(u64::from(len))
                .unwrap_or(0)
                .min(100);
            (
                entries,
                format!("Location {}", location(last)),
                percent,
                timestamp,
            )
        };
        let start = out.len();
        for ((pos, _), (kind, text)) in entries {
            let location = if is_pdf {
                format!("Page {pos}")
            } else {
                format!("Location {}", location(pos))
            };
            let (text, note) = if kind == AnnotationKind::Note {
                (String::new(), text)
            } else {
                (text, String::new())
            };
            out.push(DeviceAnnotation {
                book_uuid: book.uuid.clone(),
                book_title: book.title.clone(),
                book_author: (!book.authors.is_empty()).then(|| book.authors.join(" & ")),
                format: format.to_ascii_uppercase(),
                source_user: "kindle".into(),
                kind,
                text,
                note,
                color: None,
                location,
                annot_id: Some(format!("kindle-{format}-{pos}")),
                timestamp,
            });
        }
        let html = summary_html(&out[start..], timestamp, &position, percent);
        reports.push(Report { book, path, html });
    }
    reports
}

fn summary_html(
    items: &[DeviceAnnotation],
    timestamp: Option<f64>,
    position: &str,
    percent: u64,
) -> String {
    let date = date_string(timestamp, "%x");
    let mut html = format!(
        r#"<div class="user_annotations"><span style="font-weight:bold">{date}<br />Last page read: {position} ({percent}%)</span><br />"#
    );
    for item in items {
        let (label, body) = match item.kind {
            AnnotationKind::Highlight | AnnotationKind::Underline => (
                "Highlight",
                format!("<i>{}</i>", bindery_formats::escape_xml_text(&item.text)),
            ),
            AnnotationKind::Note => ("Note", bindery_formats::escape_xml_text(&item.note)),
            AnnotationKind::Bookmark => ("Bookmark", String::new()),
        };
        html.push_str(&format!("<b>{} &bull; {label}</b><br />", item.location));
        if !body.is_empty() {
            html.push_str(&body);
            html.push_str("<br />");
        }
    }
    html.push_str("</div>");
    html
}

fn modified(meta: &fs::Metadata) -> Option<f64> {
    Some(
        meta.modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_secs_f64(),
    )
}

fn date_string(time: Option<f64>, pattern: &str) -> String {
    time.and_then(|t| chrono::DateTime::from_timestamp(t as i64, 0))
        .map(|t| t.format(pattern).to_string())
        .unwrap_or_default()
}

pub(super) struct Report {
    book: DeviceBook,
    path: PathBuf,
    html: String,
}

impl Report {
    fn comments(&self, original: &str) -> String {
        const START: &str = r#"<div class="user_annotations">"#;
        if let Some((prefix, rest)) = original.split_once(START)
            && let Some((_, suffix)) = rest.split_once("</div>")
        {
            return format!("{prefix}{}{suffix}", self.html);
        }
        if original.is_empty() {
            return self.html.clone();
        }
        format!(
            r#"{original}<hr class="annotations_divider" />{}"#,
            self.html
        )
    }

    pub(super) fn save(self, root: &Path, lib: &Library) -> catalogue::Result<()> {
        // Fuzzy annotation matches aren't sufficient to replace a library file.
        let mut matches = lib.books.iter().filter(|b| match &self.book.uuid {
            Some(uuid) => b
                .extra
                .get("uuid")
                .is_some_and(|ids| ids.iter().any(|id| id.eq_ignore_ascii_case(uuid))),
            None => b.title == self.book.title && b.authors == self.book.authors,
        });
        let Some(book) = matches.next() else {
            return Ok(());
        };
        if matches.next().is_some()
            || book
                .tags
                .iter()
                .any(|t| matches!(t.as_str(), "Catalog" | "Clippings"))
        {
            return Ok(());
        }
        let meta = catalogue::metadata(root, book.id)?;
        let old = meta["comments"].as_str().unwrap_or_default();
        let comments = self.comments(old);
        catalogue::attach_format(root, book.id, &self.path, true)?;
        if comments != old {
            catalogue::edit_checked(
                root,
                book.id,
                &[("comments".into(), comments)].into(),
                None,
                |current, _| {
                    if current["comments"] != meta["comments"] {
                        return Err("Book comments changed during annotation import".into());
                    }
                    Ok(())
                },
            )?;
        }
        Ok(())
    }
}

pub(super) fn save_clippings(root: &Path, lib: &Library, path: &Path) -> catalogue::Result<()> {
    let date = date_string(modified(&path.metadata()?), "%x %X");
    let mut fields = BTreeMap::from([("comments".into(), format!("Last modified {date}"))]);
    let mut matches = lib.books.iter().filter(|b| {
        b.title == "My Clippings"
            && b.authors == ["Kindle"]
            && b.tags.iter().any(|t| t == "Clippings")
    });
    if let Some(book) = matches.next() {
        if matches.next().is_some() {
            return Err("Multiple Kindle clippings books match this reader".into());
        }
        catalogue::attach_format(root, book.id, path, true)?;
        catalogue::edit(root, book.id, &fields, None)?;
    } else {
        fields.insert("tags".into(), "Clippings".into());
        catalogue::add(
            root,
            path,
            &catalogue::Import {
                title: "My Clippings".into(),
                authors: vec!["Kindle".into()],
                fields,
                cover: None,
            },
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(bytes: &mut Vec<u8>, tag: &[u8], body: &[u8]) {
        bytes.extend(tag);
        bytes.extend((body.len() as u32).to_be_bytes());
        bytes.extend(body);
    }

    #[test]
    fn legacy_sidecars_match_calibre_bookmark_locations() {
        let dir = tempfile::tempdir().unwrap();
        let docs = dir.path().join("documents");
        fs::create_dir(&docs).unwrap();
        fs::write(dir.path().join("metadata.calibre"),br#"[{"lpath":"documents/A.mobi","title":"Book A","authors":["Ada"]},{"lpath":"documents/B.pdf","title":"Book B"}]"#).unwrap();
        fs::write(docs.join("A.mobi"), b"book").unwrap();
        fs::write(docs.join("B.pdf"), b"book").unwrap();
        let mut mbp = vec![0; 82];
        mbp[36..40].copy_from_slice(&1600000000u32.to_be_bytes());
        mbp[78..].copy_from_slice(&82u32.to_be_bytes());
        block(&mut mbp, b"BPAR", &600u64.to_be_bytes());
        for (pos, text) in [(450u32, "Hello"), (930, "Note")] {
            let mut header = vec![0; 48];
            header[..4].copy_from_slice(b"EBAR");
            header[44..].copy_from_slice(&pos.to_be_bytes());
            block(&mut mbp, b"DATA", &header);
            if pos == 930 {
                block(&mut mbp, b"DATA", &[]);
            }
            block(
                &mut mbp,
                b"DATA",
                &text
                    .encode_utf16()
                    .flat_map(u16::to_be_bytes)
                    .collect::<Vec<_>>(),
            );
        }
        for (start, end) in [(300u32, 300u32), (300, 450), (600, 600), (750, 750)] {
            block(
                &mut mbp,
                b"BKMK",
                &[start, 0, end]
                    .into_iter()
                    .flat_map(u32::to_be_bytes)
                    .collect::<Vec<_>>(),
            );
        }
        fs::write(docs.join("A.MBP"), &mbp).unwrap();
        let mut pdr = vec![0; 5];
        pdr.extend(17u32.to_be_bytes());
        pdr.extend(1u32.to_be_bytes());
        pdr.push(0);
        pdr.extend(20u32.to_be_bytes());
        pdr.extend(b"\x00\x0212");
        fs::write(docs.join("B.pdr"), &pdr).unwrap();
        let (mut entries, reports) = super::super::read_sidecars(dir.path(), &[]);
        assert!(
            reports
                .iter()
                .any(|r| r.html.contains("Last page read: 9 (0%)"))
        );
        let report = reports
            .into_iter()
            .find(|r| r.book.title == "Book A")
            .unwrap();
        assert!(report.html.contains("Last page read: Location 5 (0%)"));
        assert!(report.html.contains("<i>Hello</i>"));
        let library = tempfile::tempdir().unwrap();
        let root = library.path();
        catalogue::create(root).unwrap();
        let id = catalogue::add(
            root,
            &docs.join("A.mobi"),
            &catalogue::Import {
                title: "Book A".into(),
                authors: vec!["Ada".into()],
                fields: [("comments".into(), "Keep this".into())].into(),
                cover: None,
            },
        )
        .unwrap();
        let uuid = catalogue::metadata(root, id).unwrap()["uuid"].clone();
        fs::write(dir.path().join("metadata.calibre"), serde_json::json!([
            {"lpath":"documents/A.mobi","title":"Old title","uuid":uuid},
            {"lpath":"documents/B.pdf","title":"Book A","authors":["Ada"],"uuid":"other-library"}
        ]).to_string()).unwrap();
        for _ in 0..2 {
            super::super::import_from_mounted(dir.path(), root).unwrap();
            let meta = catalogue::metadata(root, id).unwrap();
            let comments = meta["comments"].as_str().unwrap();
            assert!(comments.starts_with("Keep this"));
            assert_eq!(
                comments.matches("user_annotations").count(),
                1,
                "{comments}"
            );
            let lib = Library::open(root).unwrap();
            let book = &lib.books[0];
            assert!(
                !book
                    .formats
                    .iter()
                    .any(|f| f.name.eq_ignore_ascii_case("pdr"))
            );
            let annotations = catalogue::annotations::list(root, Some(id), None, None).unwrap();
            assert_eq!(annotations.len(), 4);
            let fmt = book
                .formats
                .iter()
                .find(|f| f.name.eq_ignore_ascii_case("mbp"))
                .unwrap();
            assert_eq!(fs::read(book.file(root, fmt).unwrap()).unwrap(), mbp);
        }
        entries.sort_by_key(|e| e.location.clone());
        assert_eq!(entries.len(), 5);
        assert_eq!(entries[0].book_title, "Book A");
        assert_eq!(entries[0].timestamp, Some(1600000000.));
        assert_eq!(entries[0].location, "Location 3");
        assert_eq!(entries[0].kind, AnnotationKind::Bookmark);
        assert_eq!(entries[1].location, "Location 3");
        assert_eq!(entries[1].text, "Hello");
        assert_eq!(entries[2].location, "Location 6");
        assert_eq!(entries[2].kind, AnnotationKind::Bookmark);
        assert_eq!(entries[3].location, "Location 7");
        assert_eq!(entries[3].note, "Note");
        assert_eq!(entries[4].location, "Page 12");
        assert_eq!(entries[4].book_title, "Book B");
        assert!(mobi(&mbp[..mbp.len() - 1]).is_none());
        assert!(pdf(&pdr[..pdr.len() - 1]).is_none());
        mbp[78..82].fill(255);
        assert!(mobi(&mbp).is_none());
    }

    #[test]
    fn sdr_nested_mbp_and_pdr_companions_resolve_azw3_and_windows_backslash_cache() {
        let dir = tempfile::tempdir().unwrap();
        let docs = dir.path().join("documents");
        let azw_sdr = docs.join("Book.sdr");
        let pdf_sdr = docs.join("Paper.sdr");
        fs::create_dir_all(&azw_sdr).unwrap();
        fs::create_dir_all(&pdf_sdr).unwrap();
        fs::write(docs.join("Book.azw3"), b"azw3").unwrap();
        fs::write(docs.join("Paper.pdf"), b"%PDF").unwrap();
        fs::write(
            dir.path().join("metadata.calibre"),
            r#"[{"lpath":"documents\\Book.azw3","title":"Azw3 Book","authors":["Ada"]},{"lpath":"documents\\Paper.pdf","title":"Paper Book","authors":["Grace"]}]"#,
        )
        .unwrap();

        let mut mbp = vec![0u8; 0x60];
        mbp[0x24..0x28].copy_from_slice(&1_700_000_000u32.to_be_bytes());
        mbp[0x4e..0x52].copy_from_slice(&0x52u32.to_be_bytes());
        mbp[0x56..0x5a].copy_from_slice(&14u32.to_be_bytes());
        mbp[0x5e..0x60].copy_from_slice(&0u16.to_be_bytes());
        mbp.extend_from_slice(&[0u8; 8]);
        let mut ebar = vec![0u8; 48];
        ebar[..4].copy_from_slice(b"EBAR");
        ebar[44..48].copy_from_slice(&300u32.to_be_bytes());
        let block = |out: &mut Vec<u8>, tag: &[u8; 4], body: &[u8]| {
            out.extend_from_slice(tag);
            out.extend_from_slice(&(body.len() as u32).to_be_bytes());
            out.extend_from_slice(body);
        };
        block(&mut mbp, b"DATA", &ebar);
        block(
            &mut mbp,
            b"DATA",
            &"SDR highlight"
                .encode_utf16()
                .flat_map(u16::to_be_bytes)
                .collect::<Vec<_>>(),
        );
        fs::write(azw_sdr.join("Book_inner.mbp"), &mbp).unwrap();

        let mut pdr = vec![0; 5];
        pdr.extend(17u32.to_be_bytes());
        pdr.extend(1u32.to_be_bytes());
        pdr.push(0);
        pdr.extend(20u32.to_be_bytes());
        pdr.extend(b"\x00\x0212");
        fs::write(pdf_sdr.join("Paper.pdr"), &pdr).unwrap();

        let (entries, reports) = super::super::read_sidecars(dir.path(), &[]);
        assert!(
            entries.iter().any(|e| e.book_title == "Azw3 Book"
                && e.format == "AZW3"
                && e.text == "SDR highlight"),
            "{entries:?}"
        );
        assert!(
            entries
                .iter()
                .any(|e| e.book_title == "Paper Book" && e.format == "PDF"),
            "{entries:?}"
        );
        assert_eq!(reports.len(), 2);
    }
}
