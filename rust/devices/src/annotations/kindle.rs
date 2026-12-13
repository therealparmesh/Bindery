//! Older Kindle readers store MOBI annotations in MBP and PDF bookmarks in PDR.
use super::{AnnotationKind, DeviceAnnotation};
use crate::{DeviceBook, folder};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

type Entries = BTreeMap<u32, (AnnotationKind, String)>;

fn word(data: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        data.get(offset..)?.get(..4)?.try_into().ok()?,
    ))
}

fn pdf(data: &[u8]) -> Option<Entries> {
    let mut marks = Entries::new();
    let mut rest = data.get(13..)?;
    for _ in 0..word(data, 9)? {
        let size = usize::from(u16::from_be_bytes(rest.get(5..7)?.try_into().ok()?));
        let label = std::str::from_utf8(rest.get(7..7 + size)?).ok()?;
        if let Ok(page) = label.parse::<u32>() {
            marks.insert(page, (AnnotationKind::Bookmark, format!("Page {page}")));
        }
        rest = rest.get(7 + size..)?;
    }
    Some(marks)
}

fn mobi(data: &[u8]) -> Option<Entries> {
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
            if let Some(entry) = marks.remove(&end) {
                marks.insert(word(body, 0)?, entry);
            } else if end != last {
                marks.insert(
                    end,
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
                marks.insert(pos, (kind, text));
            }
        }
    }
    Some(marks)
}

pub(super) fn read(root: &Path, files: Vec<PathBuf>, out: &mut Vec<DeviceAnnotation>) {
    if files.is_empty() {
        return;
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
        let formats: &[&str] = if is_pdf {
            &["pdf"]
        } else {
            &["azw", "mobi", "prc", "txt"]
        };
        let Some((format, source)) = formats.iter().find_map(|ext| {
            [ext.to_string(), ext.to_uppercase()]
                .into_iter()
                .find_map(|suffix| {
                    let file = path.with_extension(suffix);
                    fs::symlink_metadata(&file)
                        .is_ok_and(|m| m.is_file())
                        .then_some((*ext, file))
                })
        }) else {
            continue;
        };
        let Ok(meta) = path.symlink_metadata() else {
            continue;
        };
        if !meta.is_file() || meta.len() > 16 * 1024 * 1024 {
            continue;
        }
        let Ok(data) = fs::read(&path) else { continue };
        let (entries, timestamp) = if is_pdf {
            (
                pdf(&data),
                meta.modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs_f64()),
            )
        } else {
            (mobi(&data), word(&data, 0x24).map(f64::from))
        };
        let Some(entries) = entries else { continue };
        let Ok(rel) = source.strip_prefix(root) else {
            continue;
        };
        let rel = rel.to_string_lossy().replace('\\', "/");
        let book = cache
            .get(&rel)
            .cloned()
            .unwrap_or_else(|| folder::scan_book(&source, root, "KINDLE", rel));
        for (pos, (kind, text)) in entries {
            let location = if is_pdf {
                format!("Page {pos}")
            } else {
                format!("Location {}", pos / 150 + 1)
            };
            let (text, note) = if kind == AnnotationKind::Note {
                (String::new(), text)
            } else {
                (text, String::new())
            };
            out.push(DeviceAnnotation {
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
    }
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
        for (start, end) in [(300u32, 450u32), (600, 600), (750, 750)] {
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
        let mut entries = super::super::read_sidecars(dir.path());
        entries.sort_by_key(|e| e.location.clone());
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].book_title, "Book A");
        assert_eq!(entries[0].timestamp, Some(1600000000.));
        assert_eq!(entries[0].location, "Location 3");
        assert_eq!(entries[0].text, "Hello");
        assert_eq!(entries[1].location, "Location 6");
        assert_eq!(entries[1].kind, AnnotationKind::Bookmark);
        assert_eq!(entries[2].location, "Location 7");
        assert_eq!(entries[2].note, "Note");
        assert_eq!(entries[3].location, "Page 12");
        assert_eq!(entries[3].book_title, "Book B");
        assert!(mobi(&mbp[..mbp.len() - 1]).is_none());
        assert!(pdf(&pdr[..pdr.len() - 1]).is_none());
        mbp[78..82].fill(255);
        assert!(mobi(&mbp).is_none());
    }
}
