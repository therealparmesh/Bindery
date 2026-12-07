//! Format-agnostic annotation extraction, parsing, and export helpers
//! (PDF `/Annots` via `lopdf`, Kindle `My Clippings.txt`, KOReader `.sdr/*.lua`,
//! W3C Web Annotation JSON-LD via `ebook-rs`, and Markdown).

use ebook_rs::annotations::{Annotation, AnnotationManager, AnnotationType};
use lopdf::{Document, Object};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnnotationKind {
    Highlight,
    Underline,
    Bookmark,
    Note,
}

impl AnnotationKind {
    pub fn as_calibre_type(self) -> &'static str {
        match self {
            Self::Highlight | Self::Underline | Self::Note => "highlight",
            Self::Bookmark => "bookmark",
        }
    }

    pub fn as_label(self) -> &'static str {
        match self {
            Self::Highlight => "highlight",
            Self::Underline => "underline",
            Self::Bookmark => "bookmark",
            Self::Note => "note",
        }
    }

    fn to_ebook_rs(self) -> AnnotationType {
        match self {
            Self::Highlight => AnnotationType::Highlight,
            Self::Underline => AnnotationType::Underline,
            Self::Bookmark => AnnotationType::Bookmark,
            Self::Note => AnnotationType::Note,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedAnnotation {
    pub kind: AnnotationKind,
    pub text: String,
    pub note: String,
    pub color: Option<String>,
    pub location: String,
    pub author: Option<String>,
    pub timestamp: Option<String>,
    pub book_title: Option<String>,
    pub book_author: Option<String>,
}

fn decode_pdf_text(obj: &Object) -> Option<String> {
    lopdf::decode_text_string(obj).ok()
}

fn pdf_date_to_iso(raw: &str) -> Option<String> {
    let digits = raw.trim().strip_prefix("D:").unwrap_or(raw.trim());
    if digits.len() < 8 || !digits.as_bytes()[..8].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let y = &digits[0..4];
    let m = &digits[4..6];
    let d = &digits[6..8];
    let (hh, mm, ss, rest) =
        if digits.len() >= 14 && digits.as_bytes()[8..14].iter().all(u8::is_ascii_digit) {
            (
                &digits[8..10],
                &digits[10..12],
                &digits[12..14],
                &digits[14..],
            )
        } else {
            ("00", "00", "00", &digits[8..])
        };
    let tz = if let Some(sign) = rest.chars().next().filter(|&c| c == '+' || c == '-') {
        let tz_digits: String = rest[1..].chars().filter(char::is_ascii_digit).collect();
        if tz_digits.len() >= 4 {
            format!("{sign}{}:{}", &tz_digits[0..2], &tz_digits[2..4])
        } else if tz_digits.len() >= 2 {
            format!("{sign}{}:00", &tz_digits[0..2])
        } else {
            "Z".to_owned()
        }
    } else {
        "Z".to_owned()
    };
    Some(format!("{y}-{m}-{d}T{hh}:{mm}:{ss}{tz}"))
}

fn pdf_color_hex(obj: &Object) -> Option<String> {
    let arr = obj.as_array().ok()?;
    let to_u8 = |o: &Object| -> Option<u8> {
        let f = match o {
            Object::Real(v) => *v,
            Object::Integer(v) => *v as f64,
            _ => return None,
        };
        Some((f.clamp(0.0, 1.0) * 255.0).round() as u8)
    };
    match arr.as_slice() {
        [r, g, b] => Some(format!(
            "#{:02x}{:02x}{:02x}",
            to_u8(r)?,
            to_u8(g)?,
            to_u8(b)?
        )),
        [gray] => {
            let v = to_u8(gray)?;
            Some(format!("#{v:02x}{v:02x}{v:02x}"))
        }
        _ => None,
    }
}

/// Extract embedded highlights, underlines, and notes from a PDF file via `lopdf`.
pub fn extract_pdf_annotations(path: &Path) -> Result<Vec<ExtractedAnnotation>, String> {
    let doc = Document::load(path).map_err(|e| format!("Could not open PDF: {e}"))?;
    let mut out = Vec::new();
    for (page_num, page_id) in doc.get_pages() {
        let Ok(page_dict) = doc.get_dictionary(page_id) else {
            continue;
        };
        let Ok(annots_obj) = page_dict.get(b"Annots") else {
            continue;
        };
        let Ok((_, resolved_annots)) = doc.dereference(annots_obj) else {
            continue;
        };
        let Ok(annots) = resolved_annots.as_array() else {
            continue;
        };
        for item in annots {
            let Ok((_, obj)) = doc.dereference(item) else {
                continue;
            };
            let Ok(dict) = obj.as_dict() else {
                continue;
            };
            let subtype = dict
                .get(b"Subtype")
                .ok()
                .and_then(|o| doc.dereference(o).ok())
                .and_then(|(_, o)| o.as_name().ok())
                .map(|n| String::from_utf8_lossy(n).into_owned())
                .unwrap_or_default();
            let kind = match subtype.as_str() {
                "Highlight" => AnnotationKind::Highlight,
                "Underline" | "Squiggly" | "StrikeOut" => AnnotationKind::Underline,
                "Text" | "FreeText" => AnnotationKind::Note,
                _ => continue,
            };
            let contents = dict
                .get(b"Contents")
                .ok()
                .and_then(|o| doc.dereference(o).ok())
                .and_then(|(_, o)| decode_pdf_text(o))
                .map(|s| s.trim().to_owned())
                .unwrap_or_default();
            let author = dict
                .get(b"T")
                .ok()
                .and_then(|o| doc.dereference(o).ok())
                .and_then(|(_, o)| decode_pdf_text(o))
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let timestamp = dict
                .get(b"M")
                .ok()
                .and_then(|o| doc.dereference(o).ok())
                .and_then(|(_, o)| decode_pdf_text(o))
                .and_then(|s| pdf_date_to_iso(&s));
            let color = dict
                .get(b"C")
                .ok()
                .and_then(|o| doc.dereference(o).ok())
                .and_then(|(_, o)| pdf_color_hex(o));
            let (text, note) = match kind {
                AnnotationKind::Note => (String::new(), contents),
                _ => {
                    if contents.is_empty() {
                        (format!("PDF {subtype} on page {page_num}"), String::new())
                    } else {
                        (contents, String::new())
                    }
                }
            };
            if text.is_empty() && note.is_empty() {
                continue;
            }
            out.push(ExtractedAnnotation {
                kind,
                text,
                note,
                color,
                location: format!("page:{page_num}"),
                author,
                timestamp,
                book_title: None,
                book_author: None,
            });
        }
    }
    Ok(out)
}

fn split_kindle_title_author(header: &str) -> (String, Option<String>) {
    let trimmed = header.trim().trim_start_matches('\u{feff}');
    if let Some(open) = trimmed.rfind(" (")
        && trimmed.ends_with(')')
    {
        let title = trimmed[..open].trim().to_owned();
        let author = trimmed[open + 2..trimmed.len() - 1].trim().to_owned();
        if !title.is_empty() && !author.is_empty() {
            return (title, Some(author));
        }
    }
    (trimmed.to_owned(), None)
}

/// Parse Kindle `My Clippings.txt` highlights, notes, and bookmarks.
pub fn parse_kindle_clippings(raw: &str) -> Vec<ExtractedAnnotation> {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = Vec::new();
    for block in normalized.split("==========") {
        let lines: Vec<&str> = block
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        if lines.len() < 2 {
            continue;
        }
        let (title, author) = split_kindle_title_author(lines[0]);
        let meta = lines[1];
        let meta_lower = meta.to_ascii_lowercase();
        let kind = if meta_lower.contains("bookmark") {
            AnnotationKind::Bookmark
        } else if meta_lower.contains("note") {
            AnnotationKind::Note
        } else {
            AnnotationKind::Highlight
        };
        let parts: Vec<&str> = meta.split('|').map(str::trim).collect();
        let location = parts
            .iter()
            .find(|p| {
                let l = p.to_ascii_lowercase();
                l.contains("location") || l.contains("page")
            })
            .map(|s| s.trim_start_matches('-').trim().to_owned())
            .unwrap_or_default();
        let timestamp = parts
            .iter()
            .find(|p| p.to_ascii_lowercase().contains("added on"))
            .map(|s| s.trim().to_owned());
        let body = if lines.len() > 2 {
            lines[2..].join("\n")
        } else {
            String::new()
        };
        let (text, note) = match kind {
            AnnotationKind::Note => (String::new(), body),
            AnnotationKind::Bookmark => (
                if body.is_empty() {
                    if location.is_empty() {
                        "Bookmark".to_owned()
                    } else {
                        location.clone()
                    }
                } else {
                    body
                },
                String::new(),
            ),
            _ => (body, String::new()),
        };
        if text.is_empty() && note.is_empty() {
            continue;
        }
        out.push(ExtractedAnnotation {
            kind,
            text,
            note,
            color: None,
            location,
            author: None,
            timestamp,
            book_title: (!title.is_empty()).then_some(title),
            book_author: author,
        });
    }
    out
}

fn unescape_lua_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some('\'') => out.push('\''),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn extract_lua_field(block: &str, key: &str) -> Option<String> {
    let pat = format!(r#"\["{key}"\]\s*=\s*"((?:[^"\\]|\\.)*)""#);
    let re = regex::Regex::new(&pat).ok()?;
    re.captures(block)
        .and_then(|c| c.get(1))
        .map(|m| unescape_lua_string(m.as_str()))
}

fn extract_lua_number(block: &str, key: &str) -> Option<String> {
    let pat = format!(r#"\["{key}"\]\s*=\s*(\d+)"#);
    let re = regex::Regex::new(&pat).ok()?;
    re.captures(block)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_owned())
}

/// Parse KOReader `.sdr/metadata.*.lua` highlights, notes, and bookmarks.
pub fn parse_koreader_lua(raw: &str) -> Vec<ExtractedAnnotation> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    // Track `(start_byte, has_nested_table)` so we ONLY inspect leaf entry tables
    // (preventing outer container tables from combining fields across separate entries).
    let bytes = raw.as_bytes();
    let mut stack: Vec<(usize, bool)> = Vec::new();
    let mut in_str = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' => {
                if let Some(parent) = stack.last_mut() {
                    parent.1 = true;
                }
                stack.push((i, false));
            }
            b'}' => {
                if let Some((start, has_nested)) = stack.pop() {
                    if has_nested {
                        continue;
                    }
                    let block = &raw[start..=i];
                    if block.contains("[\"datetime\"]")
                        && (block.contains("[\"text\"]")
                            || block.contains("[\"note\"]")
                            || block.contains("[\"notes\"]"))
                    {
                        let text = extract_lua_field(block, "text").unwrap_or_default();
                        let note_field = extract_lua_field(block, "note");
                        let notes_field = extract_lua_field(block, "notes");
                        let has_notes_only = text.is_empty()
                            && note_field.is_none()
                            && notes_field.as_deref().is_some_and(|s| !s.trim().is_empty());
                        let note = note_field.or(notes_field).unwrap_or_default();
                        let drawer = extract_lua_field(block, "drawer").unwrap_or_default();
                        let color = extract_lua_field(block, "color");
                        let chapter = extract_lua_field(block, "chapter").unwrap_or_default();
                        let datetime = extract_lua_field(block, "datetime");
                        let page = extract_lua_field(block, "pos0")
                            .or_else(|| extract_lua_field(block, "page"))
                            .or_else(|| {
                                extract_lua_number(block, "page").map(|p| format!("page:{p}"))
                            })
                            .unwrap_or_default();
                        if text.is_empty() && note.is_empty() {
                            continue;
                        }
                        let key = (
                            text.clone(),
                            note.clone(),
                            datetime.clone().unwrap_or_default(),
                        );
                        if !seen.insert(key) {
                            continue;
                        }
                        let (kind, final_text, final_note) = if has_notes_only && drawer.is_empty()
                        {
                            (AnnotationKind::Bookmark, note, String::new())
                        } else {
                            let kind = match drawer.as_str() {
                                "underscore" | "underline" => AnnotationKind::Underline,
                                "" if text.is_empty() => AnnotationKind::Note,
                                _ => AnnotationKind::Highlight,
                            };
                            (kind, text, note)
                        };
                        let location = if !chapter.is_empty() && !page.is_empty() {
                            format!("{chapter} ({page})")
                        } else if !chapter.is_empty() {
                            chapter
                        } else {
                            page
                        };
                        out.push(ExtractedAnnotation {
                            kind,
                            text: final_text,
                            note: final_note,
                            color,
                            location,
                            author: None,
                            timestamp: datetime,
                            book_title: None,
                            book_author: None,
                        });
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Export annotations as W3C Web Annotation Data Model (JSON-LD) via `ebook-rs`.
pub fn to_w3c_json(source_iri: &str, items: &[ExtractedAnnotation]) -> Result<String, String> {
    let mut mgr = AnnotationManager::new();
    for (idx, item) in items.iter().enumerate() {
        mgr.add(Annotation {
            id: format!("ann-{idx}"),
            cfi_range: item.location.clone(),
            type_: item.kind.to_ebook_rs(),
            color: item.color.clone().unwrap_or_else(|| "yellow".to_owned()),
            note: (!item.note.trim().is_empty()).then(|| item.note.clone()),
            selected_text: (!item.text.trim().is_empty()).then(|| item.text.clone()),
            created_at: item.timestamp.clone().unwrap_or_default(),
        });
    }
    mgr.to_w3c_json_with_source(source_iri)
}

/// Format annotations cleanly as Markdown.
pub fn to_markdown(book_title: &str, items: &[ExtractedAnnotation]) -> String {
    let mut out = String::new();
    if !book_title.trim().is_empty() {
        out.push_str("# ");
        out.push_str(book_title.trim());
        out.push_str("\n\n");
    }
    for item in items {
        let mut header_parts = vec![item.kind.as_label().to_owned()];
        if !item.location.trim().is_empty() {
            header_parts.push(item.location.trim().to_owned());
        }
        if let Some(ts) = item.timestamp.as_deref().filter(|s| !s.trim().is_empty()) {
            header_parts.push(ts.trim().to_owned());
        }
        out.push_str("## ");
        out.push_str(&header_parts.join(" · "));
        out.push_str("\n\n");
        if !item.text.trim().is_empty() {
            for line in item.text.trim().lines() {
                out.push_str("> ");
                out.push_str(line);
                out.push('\n');
            }
            out.push('\n');
        }
        if !item.note.trim().is_empty() {
            out.push_str(item.note.trim());
            out.push_str("\n\n");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{Dictionary, Object, Stream, dictionary};

    #[test]
    fn extracts_pdf_highlights_and_notes() {
        let dir = tempfile::tempdir().unwrap();
        let pdf_path = dir.path().join("annotated.pdf");
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let content_id = doc.add_object(Stream::new(dictionary! {}, b"BT ET".to_vec()));
        let hl_id = doc.add_object(Object::Dictionary(dictionary! {
            "Type" => "Annot",
            "Subtype" => "Highlight",
            "Contents" => Object::string_literal("Key insight about engines"),
            "T" => Object::string_literal("Ada"),
            "M" => Object::string_literal("D:20260401123000Z"),
            "C" => vec![1.0.into(), 1.0.into(), 0.0.into()],
        }));
        let note_id = doc.add_object(Object::Dictionary(dictionary! {
            "Type" => "Annot",
            "Subtype" => "Text",
            "Contents" => Object::string_literal("Follow up on chapter 2"),
        }));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Annots" => vec![hl_id.into(), note_id.into()],
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }),
        );
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        doc.trailer.set("Root", catalog_id);
        let _ = Dictionary::new();
        doc.save(&pdf_path).unwrap();

        let anns = extract_pdf_annotations(&pdf_path).unwrap();
        assert_eq!(anns.len(), 2);
        assert_eq!(anns[0].kind, AnnotationKind::Highlight);
        assert_eq!(anns[0].text, "Key insight about engines");
        assert_eq!(anns[0].color.as_deref(), Some("#ffff00"));
        assert_eq!(anns[0].author.as_deref(), Some("Ada"));
        assert_eq!(anns[0].timestamp.as_deref(), Some("2026-04-01T12:30:00Z"));
        assert_eq!(anns[0].location, "page:1");
        assert_eq!(anns[1].kind, AnnotationKind::Note);
        assert_eq!(anns[1].note, "Follow up on chapter 2");

        let w3c = to_w3c_json("urn:book:test", &anns).unwrap();
        assert!(w3c.contains("http://www.w3.org/ns/anno.jsonld"));
        assert!(w3c.contains("Key insight about engines"));
        let md = to_markdown("Test Book", &anns);
        assert!(md.contains("> Key insight about engines"));
        assert!(md.contains("Follow up on chapter 2"));
    }

    #[test]
    fn parses_kindle_clippings_and_koreader_lua() {
        let clippings = "\u{feff}Dune (Frank Herbert)\r\n\
- Your Highlight on page 12 | Location 180-185 | Added on Monday, April 1, 2026 10:00:00 AM\r\n\
\r\n\
Fear is the mind-killer.\r\n\
==========\r\n\
Dune (Frank Herbert)\r\n\
- Your Note on Location 185 | Added on Monday, April 1, 2026 10:01:00 AM\r\n\
\r\n\
Litany against fear.\r\n\
==========\r\n";
        let parsed = parse_kindle_clippings(clippings);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].book_title.as_deref(), Some("Dune"));
        assert_eq!(parsed[0].book_author.as_deref(), Some("Frank Herbert"));
        assert_eq!(parsed[0].kind, AnnotationKind::Highlight);
        assert_eq!(parsed[0].text, "Fear is the mind-killer.");
        assert_eq!(parsed[1].kind, AnnotationKind::Note);
        assert_eq!(parsed[1].note, "Litany against fear.");

        let lua = r#"return {
    ["highlight"] = {
        [14] = {
            [1] = {
                ["chapter"] = "Chapter 1",
                ["datetime"] = "2026-04-02 14:22:00",
                ["drawer"] = "lighten",
                ["color"] = "yellow",
                ["pos0"] = "/body/p[2].0",
                ["text"] = "The lantern glowed.",
                ["note"] = "Opening image",
            },
        },
    },
}"#;
        let ko = parse_koreader_lua(lua);
        assert_eq!(ko.len(), 1);
        assert_eq!(ko[0].kind, AnnotationKind::Highlight);
        assert_eq!(ko[0].text, "The lantern glowed.");
        assert_eq!(ko[0].note, "Opening image");
        assert_eq!(ko[0].color.as_deref(), Some("yellow"));
        assert!(ko[0].location.contains("Chapter 1"));
    }
}
