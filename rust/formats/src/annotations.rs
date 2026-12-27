//! Format-agnostic annotation extraction, parsing, and export helpers
//! (PDF `/Annots` via `lopdf`, EPUB `META-INF/calibre_bookmarks.txt`,
//! Kindle `My Clippings.txt`, KOReader `.sdr/*.lua`,
//! W3C Web Annotation JSON-LD, and Markdown).

use base64::{
    Engine as _, alphabet,
    engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig},
};
use chrono::{DateTime, NaiveDate, NaiveDateTime};
use lopdf::{Document, Object};
use serde_json::{Map, Value, json};
use std::io::Read;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnnotationKind {
    Highlight,
    Underline,
    Bookmark,
    Note,
}

impl AnnotationKind {
    pub fn as_label(self) -> &'static str {
        match self {
            Self::Highlight => "highlight",
            Self::Underline => "underline",
            Self::Bookmark => "bookmark",
            Self::Note => "note",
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
    /// Calibre viewer range, style, and identity, which a display location cannot represent.
    pub calibre_highlight: Option<Value>,
}

fn parse_iso_pdf_date(s: &str) -> Option<String> {
    let b = s.as_bytes();
    if b.len() < 10
        || !b[0..4].iter().all(u8::is_ascii_digit)
        || b[4] != b'-'
        || !b[5..7].iter().all(u8::is_ascii_digit)
        || b[7] != b'-'
        || !b[8..10].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(if dt.offset().local_minus_utc() == 0 {
            dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()
        } else {
            dt.format("%Y-%m-%dT%H:%M:%S%:z").to_string()
        });
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%z",
        "%Y-%m-%d %H:%M:%S%z",
        "%Y-%m-%dT%H:%M:%S%.f%z",
        "%Y-%m-%d %H:%M:%S%.f%z",
        "%Y-%m-%dT%H:%M%:z",
        "%Y-%m-%d %H:%M%:z",
        "%Y-%m-%dT%H:%M%z",
        "%Y-%m-%d %H:%M%z",
    ] {
        if let Ok(dt) = DateTime::parse_from_str(s, fmt) {
            return Some(if dt.offset().local_minus_utc() == 0 {
                dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()
            } else {
                dt.format("%Y-%m-%dT%H:%M:%S%:z").to_string()
            });
        }
    }
    if let Some(without_z) = s.strip_suffix(['Z', 'z']) {
        for fmt in ["%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M"] {
            if let Ok(dt) = NaiveDateTime::parse_from_str(without_z, fmt) {
                return Some(dt.format("%Y-%m-%dT%H:%M:%SZ").to_string());
            }
        }
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(s, fmt) {
            return Some(dt.format("%Y-%m-%dT%H:%M:%SZ").to_string());
        }
    }
    if let Ok(date) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        return Some(
            date.and_hms_opt(0, 0, 0)?
                .format("%Y-%m-%dT%H:%M:%SZ")
                .to_string(),
        );
    }
    None
}

fn parse_pdf_tz(rest: &str) -> Option<String> {
    if rest.is_empty()
        || rest.eq_ignore_ascii_case("Z")
        || matches!(
            rest,
            "Z00'00'" | "Z00'00" | "Z00:00" | "Z0000" | "z00'00'" | "z00'00" | "z00:00" | "z0000"
        )
    {
        return Some("Z".to_owned());
    }
    let b = rest.as_bytes();
    let sign = match *b.first()? {
        b'+' => '+',
        b'-' => '-',
        _ => return None,
    };
    let tail = &b[1..];
    let (hh, mm) = match tail {
        [h1, h2] if h1.is_ascii_digit() && h2.is_ascii_digit() => (&rest[1..3], "00"),
        [h1, h2, b'\''] if h1.is_ascii_digit() && h2.is_ascii_digit() => (&rest[1..3], "00"),
        [h1, h2, b'\'' | b':', m1, m2]
            if h1.is_ascii_digit()
                && h2.is_ascii_digit()
                && m1.is_ascii_digit()
                && m2.is_ascii_digit() =>
        {
            (&rest[1..3], &rest[4..6])
        }
        [h1, h2, b'\'', m1, m2, b'\'']
            if h1.is_ascii_digit()
                && h2.is_ascii_digit()
                && m1.is_ascii_digit()
                && m2.is_ascii_digit() =>
        {
            (&rest[1..3], &rest[4..6])
        }
        [h1, h2, m1, m2]
            if h1.is_ascii_digit()
                && h2.is_ascii_digit()
                && m1.is_ascii_digit()
                && m2.is_ascii_digit() =>
        {
            (&rest[1..3], &rest[3..5])
        }
        _ => return None,
    };
    let tz_h: u32 = hh.parse().ok()?;
    let tz_m: u32 = mm.parse().ok()?;
    if tz_h > 23 || tz_m > 59 {
        return None;
    }
    Some(format!("{sign}{hh}:{mm}"))
}

fn pdf_date_to_iso(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let body = trimmed.strip_prefix("D:").unwrap_or(trimmed);
    if let Some(iso) = parse_iso_pdf_date(body) {
        return Some(iso);
    }
    let lead = body.bytes().take_while(u8::is_ascii_digit).count();
    let used = match lead {
        4 | 6 | 8 | 10 | 12 | 14 => lead,
        _ => return None,
    };
    let y: i32 = body[0..4].parse().ok()?;
    let m: u32 = if used >= 6 {
        body[4..6].parse().ok()?
    } else {
        1
    };
    let d: u32 = if used >= 8 {
        body[6..8].parse().ok()?
    } else {
        1
    };
    let hh: u32 = if used >= 10 {
        body[8..10].parse().ok()?
    } else {
        0
    };
    let mm: u32 = if used >= 12 {
        body[10..12].parse().ok()?
    } else {
        0
    };
    let ss: u32 = if used >= 14 {
        body[12..14].parse().ok()?
    } else {
        0
    };
    let dt = NaiveDate::from_ymd_opt(y, m, d)?.and_hms_opt(hh, mm, ss)?;
    let tz = parse_pdf_tz(&body[used..])?;
    Some(format!("{}{tz}", dt.format("%Y-%m-%dT%H:%M:%S")))
}

fn pdf_color_hex(obj: &Object) -> Option<String> {
    let arr = obj.as_array().ok()?;
    let to_f64 = |o: &Object| -> Option<f64> {
        let f = match o {
            Object::Real(v) => *v,
            Object::Integer(v) => *v as f64,
            _ => return None,
        };
        Some(f.clamp(0.0, 1.0))
    };
    let to_u8 = |f: f64| (f * 255.0).round() as u8;
    match arr.as_slice() {
        [r, g, b] => Some(format!(
            "#{:02x}{:02x}{:02x}",
            to_u8(to_f64(r)?),
            to_u8(to_f64(g)?),
            to_u8(to_f64(b)?)
        )),
        [gray] => {
            let v = to_u8(to_f64(gray)?);
            Some(format!("#{v:02x}{v:02x}{v:02x}"))
        }
        [c, m, y, k] => {
            let (c, m, y, k) = (to_f64(c)?, to_f64(m)?, to_f64(y)?, to_f64(k)?);
            let r = to_u8((1.0 - c) * (1.0 - k));
            let g = to_u8((1.0 - m) * (1.0 - k));
            let b = to_u8((1.0 - y) * (1.0 - k));
            Some(format!("#{r:02x}{g:02x}{b:02x}"))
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
                .and_then(|(_, o)| lopdf::decode_text_string(o).ok())
                .map(|s| s.trim().to_owned())
                .unwrap_or_default();
            let author = dict
                .get(b"T")
                .ok()
                .and_then(|o| doc.dereference(o).ok())
                .and_then(|(_, o)| lopdf::decode_text_string(o).ok())
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let timestamp = dict
                .get(b"M")
                .ok()
                .and_then(|o| doc.dereference(o).ok())
                .and_then(|(_, o)| lopdf::decode_text_string(o).ok())
                .and_then(|s| pdf_date_to_iso(&s));
            let color = dict
                .get(b"C")
                .ok()
                .and_then(|o| doc.dereference(o).ok())
                .and_then(|(_, o)| pdf_color_hex(o));
            let (text, note) = match kind {
                AnnotationKind::Note => (String::new(), contents),
                _ => (format!("PDF {subtype} on page {page_num}"), contents),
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
                calibre_highlight: None,
            });
        }
    }
    Ok(out)
}

const CALIBRE_BM_FIELD_SEP: &str = "*|!|?|*";
const CALIBRE_BM_LEGACY_ESC: &str = "esc-text-%&*#%(){}ads19-end-esc";
const CALIBRE_CURRENT_PAGE_BM: &str = "calibre_current_page_bookmark";
const CALIBRE_B64_PREFIX: &str = "encoding=json+base64:";
const CALIBRE_B64_ENGINE: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

fn calibre_json_str(obj: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        obj.get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    })
}

fn calibre_json_timestamp(val: &Value) -> Option<String> {
    match val {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        Value::Number(n) => {
            let secs = n.as_f64()?;
            if !secs.is_finite() {
                return None;
            }
            DateTime::from_timestamp(secs.trunc() as i64, 0)
                .map(|dt| dt.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        }
        _ => None,
    }
}

fn format_calibre_legacy_location(spine: &str, pos: &str) -> String {
    let spine = spine.trim();
    let pos = pos.trim();
    if pos.starts_with("epubcfi(") || pos.contains('!') {
        pos.to_owned()
    } else if !spine.is_empty() && !pos.is_empty() {
        format!("{spine}#{pos}")
    } else if !pos.is_empty() {
        pos.to_owned()
    } else {
        spine.to_owned()
    }
}

fn calibre_json_location(obj: &Map<String, Value>) -> String {
    let spine = ["spine", "spine_index", "spine_name"]
        .iter()
        .find_map(|key| match obj.get(*key)? {
            Value::Number(n) => Some(n.to_string()),
            Value::String(s) => {
                let t = s.trim();
                (!t.is_empty()).then(|| t.to_owned())
            }
            _ => None,
        });
    if let Some(pos_val) = obj.get("pos") {
        let pos_str = match pos_val {
            Value::String(s) => {
                let t = s.trim();
                (!t.is_empty()).then(|| t.to_owned())
            }
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        };
        if let Some(pos) = pos_str {
            return match spine {
                Some(sp) => format_calibre_legacy_location(&sp, &pos),
                None => pos,
            };
        }
    }
    if let Some(cfi) = calibre_json_str(obj, &["start_cfi"]) {
        return match spine {
            Some(sp) => format_calibre_legacy_location(&sp, &cfi),
            None => cfi,
        };
    }
    if let Some(loc) = calibre_json_str(obj, &["location"]) {
        return match spine {
            Some(sp) if !loc.contains('#') => format_calibre_legacy_location(&sp, &loc),
            _ => loc,
        };
    }
    spine.unwrap_or_default()
}

fn calibre_json_object_to_annotation(
    outer: &Map<String, Value>,
    default_type: Option<&str>,
) -> Option<ExtractedAnnotation> {
    if outer.get("removed").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let obj = outer
        .get("annotation")
        .and_then(Value::as_object)
        .unwrap_or(outer);
    if obj.get("removed").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let title = calibre_json_str(obj, &["title"]);
    if title
        .as_deref()
        .is_some_and(|t| t.eq_ignore_ascii_case(CALIBRE_CURRENT_PAGE_BM))
    {
        return None;
    }
    let highlighted_text = calibre_json_str(obj, &["highlighted_text", "text"]).unwrap_or_default();
    let notes = calibre_json_str(obj, &["notes", "note"]).unwrap_or_default();
    let raw_type = obj
        .get("type")
        .and_then(Value::as_str)
        .or(default_type)
        .map(str::trim);
    let kind = match raw_type.map(str::to_ascii_lowercase).as_deref() {
        Some("bookmark" | "legacy" | "cfi") => AnnotationKind::Bookmark,
        Some("highlight") => AnnotationKind::Highlight,
        Some("underline") => AnnotationKind::Underline,
        Some("note") => AnnotationKind::Note,
        Some(_) => return None,
        None => {
            if !highlighted_text.is_empty() {
                AnnotationKind::Highlight
            } else if !notes.is_empty() && title.is_none() {
                AnnotationKind::Note
            } else {
                AnnotationKind::Bookmark
            }
        }
    };
    let color = obj
        .get("style")
        .and_then(Value::as_object)
        .and_then(|s| s.get("which"))
        .and_then(Value::as_str)
        .or_else(|| obj.get("color").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let location = calibre_json_location(obj);
    let timestamp = obj
        .get("timestamp")
        .or_else(|| outer.get("timestamp"))
        .and_then(calibre_json_timestamp);
    let author =
        calibre_json_str(obj, &["author"]).or_else(|| calibre_json_str(outer, &["author"]));
    let book_title =
        calibre_json_str(obj, &["book_title"]).or_else(|| calibre_json_str(outer, &["book_title"]));
    let book_author = calibre_json_str(obj, &["book_author"])
        .or_else(|| calibre_json_str(outer, &["book_author"]));

    let title_str = title.unwrap_or_default();
    let (text, note) = match kind {
        AnnotationKind::Bookmark => {
            let label = if !title_str.is_empty() {
                title_str
            } else if !highlighted_text.is_empty() {
                highlighted_text
            } else if !location.is_empty() {
                location.clone()
            } else {
                String::new()
            };
            (label, notes)
        }
        AnnotationKind::Highlight | AnnotationKind::Underline => {
            let quote = if !highlighted_text.is_empty() {
                highlighted_text
            } else {
                title_str
            };
            (quote, notes)
        }
        AnnotationKind::Note => {
            let body = if !notes.is_empty() { notes } else { title_str };
            (highlighted_text, body)
        }
    };
    if text.is_empty() && note.is_empty() {
        return None;
    }
    Some(ExtractedAnnotation {
        kind,
        text,
        note,
        color,
        location,
        author,
        timestamp,
        book_title,
        book_author,
        calibre_highlight: (kind == AnnotationKind::Highlight)
            .then(|| calibre_json_str(obj, &["uuid", "id"]))
            .flatten()
            .map(|uuid| {
                let mut data = serde_json::Map::new();
                data.insert("uuid".into(), Value::String(uuid));
                for key in [
                    "start_cfi",
                    "end_cfi",
                    "spine_index",
                    "spine_name",
                    "style",
                    "color",
                    "toc_family_titles",
                ] {
                    if let Some(v) = obj.get(key) {
                        data.insert(key.into(), v.clone());
                    }
                }
                Value::Object(data)
            }),
    })
}

fn collect_calibre_json_value(
    val: &Value,
    default_type: Option<&str>,
    out: &mut Vec<ExtractedAnnotation>,
) {
    match val {
        Value::Array(items) => {
            for item in items {
                collect_calibre_json_value(item, default_type, out);
            }
        }
        Value::Object(obj) => {
            if let Some(arr) = obj.get("annotations").and_then(Value::as_array) {
                for item in arr {
                    collect_calibre_json_value(item, None, out);
                }
                return;
            }
            if let Some(arr) = obj.get("bookmarks").and_then(Value::as_array) {
                for item in arr {
                    collect_calibre_json_value(item, Some("bookmark"), out);
                }
                return;
            }
            let has_record_field = [
                "type",
                "title",
                "highlighted_text",
                "text",
                "notes",
                "note",
                "pos",
                "start_cfi",
                "annotation",
            ]
            .iter()
            .any(|k| obj.contains_key(*k));
            let is_type_map = !has_record_field
                && obj.iter().any(|(k, v)| {
                    v.is_array()
                        && matches!(
                            k.to_ascii_lowercase().as_str(),
                            "bookmark"
                                | "highlight"
                                | "note"
                                | "underline"
                                | "last-read"
                                | "last_read"
                        )
                });
            if is_type_map {
                for (k, v) in obj {
                    if matches!(k.to_ascii_lowercase().as_str(), "last-read" | "last_read") {
                        continue;
                    }
                    if v.is_array() {
                        collect_calibre_json_value(v, Some(k.as_str()), out);
                    }
                }
                return;
            }
            if let Some(ann) = calibre_json_object_to_annotation(obj, default_type) {
                out.push(ann);
            }
        }
        _ => {}
    }
}

fn parse_spine_hash_pos(s: &str) -> Option<(&str, &str)> {
    let (spine, pos) = s.split_once('#')?;
    let spine_t = spine.trim();
    if !spine_t.is_empty() && spine_t.bytes().all(|b| b.is_ascii_digit()) {
        Some((spine_t, pos.trim()))
    } else {
        None
    }
}

fn parse_calibre_legacy_line(line: &str) -> Option<ExtractedAnnotation> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (raw_title, spine, raw_pos) = if trimmed.contains(CALIBRE_BM_FIELD_SEP) {
        let mut parts = trimmed.splitn(3, CALIBRE_BM_FIELD_SEP);
        let title = parts.next()?.trim();
        let spine = parts.next()?.trim();
        let pos = parts.next()?.trim();
        if spine.is_empty() {
            return None;
        }
        (title, spine, pos)
    } else if trimmed.contains("*^*") {
        let mut parts = trimmed.splitn(3, "*^*");
        let title = parts.next()?.trim();
        let spine = parts.next()?.trim();
        let pos = parts.next()?.trim();
        if spine.is_empty() {
            return None;
        }
        (title, spine, pos)
    } else if trimmed.contains('^') {
        let parsed = trimmed
            .rsplit_once('^')
            .and_then(|(left, right)| {
                if let Some((sp, pos)) = parse_spine_hash_pos(left) {
                    Some((right.trim(), sp, pos))
                } else if let Some((sp, pos)) = parse_spine_hash_pos(right) {
                    Some((left.trim(), sp, pos))
                } else {
                    None
                }
            })
            .or_else(|| {
                trimmed.split_once('^').and_then(|(left, right)| {
                    if let Some((sp, pos)) = parse_spine_hash_pos(right) {
                        Some((left.trim(), sp, pos))
                    } else if let Some((sp, pos)) = parse_spine_hash_pos(left) {
                        Some((right.trim(), sp, pos))
                    } else {
                        None
                    }
                })
            });
        parsed?
    } else {
        return None;
    };

    if raw_title.eq_ignore_ascii_case(CALIBRE_CURRENT_PAGE_BM) {
        return None;
    }
    let unescaped_pos = raw_pos.replace(CALIBRE_BM_LEGACY_ESC, "^");
    let location = format_calibre_legacy_location(spine, &unescaped_pos);
    let text = if !raw_title.is_empty() {
        raw_title.to_owned()
    } else {
        location.clone()
    };
    if text.is_empty() {
        return None;
    }
    Some(ExtractedAnnotation {
        kind: AnnotationKind::Bookmark,
        text,
        note: String::new(),
        color: None,
        location,
        author: None,
        timestamp: None,
        book_title: None,
        book_author: None,
        calibre_highlight: None,
    })
}

/// Parse Calibre `calibre_bookmarks.txt` payloads (Calibre 5+ `encoding=json+base64:`,
/// plain JSON / JSON lines, and legacy `*|!|?|*`, `*^*`, and `^` bookmark lines).
pub fn parse_calibre_bookmarks(bytes: &[u8]) -> Vec<ExtractedAnnotation> {
    let raw = String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes));
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    if trimmed
        .get(..CALIBRE_B64_PREFIX.len())
        .is_some_and(|p| p.eq_ignore_ascii_case(CALIBRE_B64_PREFIX))
    {
        let compact: Vec<u8> = trimmed[CALIBRE_B64_PREFIX.len()..]
            .bytes()
            .filter(|b| !b.is_ascii_whitespace())
            .collect();
        if let Ok(decoded) = CALIBRE_B64_ENGINE.decode(compact) {
            let json_bytes = decoded.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&decoded);
            if let Ok(val) = serde_json::from_slice::<Value>(json_bytes) {
                collect_calibre_json_value(&val, None, &mut out);
            }
        }
        return out;
    }
    if (trimmed.starts_with('{') || trimmed.starts_with('['))
        && let Ok(val) = serde_json::from_str::<Value>(trimmed)
    {
        collect_calibre_json_value(&val, None, &mut out);
        return out;
    }
    for line in trimmed.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if (line.starts_with('{') || line.starts_with('['))
            && let Ok(val) = serde_json::from_str::<Value>(line)
        {
            collect_calibre_json_value(&val, None, &mut out);
        } else if let Some(ann) = parse_calibre_legacy_line(line) {
            out.push(ann);
        }
    }
    out
}

/// Extract embedded Calibre viewer annotations/bookmarks from an EPUB's
/// `META-INF/calibre_bookmarks.txt` entry (returns an empty list if absent).
pub fn extract_epub_calibre_bookmarks(path: &Path) -> Result<Vec<ExtractedAnnotation>, String> {
    const MAX_BOOKMARKS_BYTES: u64 = 16 * 1024 * 1024;
    let file = std::fs::File::open(path).map_err(|e| format!("Could not open EPUB: {e}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("Could not open EPUB archive: {e}"))?;
    let mut matched_idx = None;
    for i in 0..archive.len() {
        let Ok(entry) = archive.by_index(i) else {
            continue;
        };
        if entry.is_dir() {
            continue;
        }
        let Ok(name) = entry.name() else {
            continue;
        };
        let normalized = name.replace('\\', "/");
        if normalized
            .trim_start_matches('/')
            .eq_ignore_ascii_case("META-INF/calibre_bookmarks.txt")
        {
            matched_idx = Some(i);
            break;
        }
    }
    let Some(idx) = matched_idx else {
        return Ok(Vec::new());
    };
    let entry = archive
        .by_index(idx)
        .map_err(|e| format!("Could not read EPUB bookmarks entry: {e}"))?;
    if entry.size() > MAX_BOOKMARKS_BYTES {
        return Err("EPUB calibre_bookmarks.txt exceeds the size limit".into());
    }
    let mut bytes = Vec::new();
    entry
        .take(MAX_BOOKMARKS_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Could not read EPUB bookmarks entry: {e}"))?;
    if bytes.len() as u64 > MAX_BOOKMARKS_BYTES {
        return Err("EPUB calibre_bookmarks.txt exceeds the size limit".into());
    }
    Ok(parse_calibre_bookmarks(&bytes))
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

fn find_ci_span(haystack: &str, needle: &str, word_boundary: bool) -> Option<(usize, usize)> {
    let needle_lower: Vec<char> = needle.chars().flat_map(char::to_lowercase).collect();
    if needle_lower.is_empty() {
        return None;
    }
    let chars: Vec<(usize, char)> = haystack.char_indices().collect();
    for (i, &(start_byte, _)) in chars.iter().enumerate() {
        if word_boundary && i > 0 && chars[i - 1].1.is_alphanumeric() {
            continue;
        }
        let mut ni = 0usize;
        let mut j = i;
        let mut matched = true;
        while ni < needle_lower.len() {
            if j >= chars.len() {
                matched = false;
                break;
            }
            for lc in chars[j].1.to_lowercase() {
                if ni >= needle_lower.len() || lc != needle_lower[ni] {
                    matched = false;
                    break;
                }
                ni += 1;
            }
            if !matched {
                break;
            }
            j += 1;
        }
        if matched && ni == needle_lower.len() {
            let end_byte = if j < chars.len() {
                chars[j].0
            } else {
                haystack.len()
            };
            if word_boundary
                && needle_lower.last().is_some_and(|c| c.is_alphabetic())
                && j < chars.len()
                && chars[j].1.is_alphabetic()
            {
                continue;
            }
            return Some((start_byte, end_byte));
        }
    }
    None
}

fn trim_cjk_kindle_suffix(s: &str) -> &str {
    const SUFFIXES: &[&str] = &[
        "のハイライト",
        "のメモ",
        "のブックマーク",
        "的标注",
        "的笔记",
        "的书签",
        "的標註",
        "的筆記",
        "的書籤",
        "的重點",
    ];
    let mut cur = s.trim();
    loop {
        let mut changed = false;
        for suf in SUFFIXES {
            if let Some(stripped) = cur.strip_suffix(suf) {
                cur = stripped.trim();
                changed = true;
            }
        }
        let trimmed = cur.trim_end_matches(['）', ')', '(', '（']).trim();
        if trimmed.len() != cur.len() {
            cur = trimmed;
            changed = true;
        }
        if !changed {
            break;
        }
    }
    cur
}

fn extract_kindle_location_marker(part: &str) -> Option<String> {
    let cleaned = part.trim().trim_start_matches('-').trim();
    const WORD_NEEDLES: &[&str] = &[
        "location",
        "loc.",
        "loc",
        "position",
        "pos.",
        "emplacement",
        "empl.",
        "posición",
        "posicion",
        "ubicación",
        "ubicacion",
        "posizione",
        "posição",
        "posicao",
        "место",
        "места",
        "позиция",
        "позиции",
    ];
    for needle in WORD_NEEDLES {
        if let Some((start, _)) = find_ci_span(cleaned, needle, true) {
            let slice = trim_cjk_kindle_suffix(&cleaned[start..]);
            if !slice.is_empty() {
                return Some(slice.to_owned());
            }
        }
    }
    for needle in ["位置no.", "位置"] {
        if let Some((start, _)) = find_ci_span(cleaned, needle, false) {
            let slice = trim_cjk_kindle_suffix(&cleaned[start..]);
            if !slice.is_empty() {
                return Some(slice.to_owned());
            }
        }
    }
    None
}

fn extract_kindle_page_marker(part: &str) -> Option<String> {
    let cleaned = part.trim().trim_start_matches('-').trim();
    const WORD_NEEDLES: &[&str] = &[
        "page",
        "seite",
        "página",
        "pagina",
        "странице",
        "страница",
        "стр.",
        "стр",
    ];
    for needle in WORD_NEEDLES {
        if let Some((start, _)) = find_ci_span(cleaned, needle, true) {
            let slice = trim_cjk_kindle_suffix(&cleaned[start..]);
            if !slice.is_empty() {
                return Some(slice.to_owned());
            }
        }
    }
    if let Some((start, end)) = find_ci_span(cleaned, "ページ", false) {
        let prefix = &cleaned[..start];
        let mut num_start = start;
        for (idx, ch) in prefix.char_indices().rev() {
            if ch.is_ascii_digit() || matches!(ch, '-' | '–' | '—') {
                num_start = idx;
            } else {
                break;
            }
        }
        if num_start < start {
            return Some(cleaned[num_start..end].trim().to_owned());
        }
        let slice = trim_cjk_kindle_suffix(&cleaned[start..]);
        if !slice.is_empty() {
            return Some(slice.to_owned());
        }
    }
    for cjk_page in ["页", "頁"] {
        if let Some((start, end)) = find_ci_span(cleaned, cjk_page, false) {
            let prefix = &cleaned[..start];
            let mut span_start = start;
            for (idx, ch) in prefix.char_indices().rev() {
                if ch.is_ascii_digit() || matches!(ch, ' ' | '-' | '–' | '—' | '第') {
                    span_start = idx;
                    if ch == '第' {
                        break;
                    }
                } else {
                    break;
                }
            }
            let slice = cleaned[span_start..end].trim();
            if !slice.is_empty() {
                return Some(slice.to_owned());
            }
        }
    }
    None
}

const KINDLE_ADDED_PREFIXES: &[&str] = &[
    "added on",
    "hinzugefügt am",
    "hinzugefugt am",
    "ajouté le",
    "ajoute le",
    "añadido el",
    "anadido el",
    "aggiunto in data",
    "aggiunto il",
    "adicionado:",
    "adicionado em",
    "adicionado",
    "作成日:",
    "作成日：",
    "作成日",
    "追加日:",
    "追加日：",
    "追加日",
    "添加于",
    "添加於",
    "新增于",
    "新增於",
    "добавлено:",
    "добавлено",
];

fn strip_kindle_added_prefix(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    for prefix in KINDLE_ADDED_PREFIXES {
        if let Some((_, end)) = find_ci_span(trimmed, prefix, false) {
            return Some(trimmed[end..].trim().trim_start_matches([':', '：']).trim());
        }
    }
    None
}

fn detect_kindle_kind(meta_parts: &[&str]) -> AnnotationKind {
    const BOOKMARK_WORDS: &[&str] = &[
        "bookmark",
        "lesezeichen",
        "signet",
        "marcador",
        "segnalibro",
        "закладка",
        "закладку",
    ];
    const BOOKMARK_CJK: &[&str] = &["ブックマーク", "书签", "書籤"];
    const NOTE_WORDS: &[&str] = &["note", "notiz", "nota", "заметка", "заметку"];
    const NOTE_CJK: &[&str] = &["メモ", "笔记", "筆記"];

    for part in meta_parts {
        if BOOKMARK_WORDS
            .iter()
            .any(|w| find_ci_span(part, w, true).is_some())
            || BOOKMARK_CJK
                .iter()
                .any(|w| find_ci_span(part, w, false).is_some())
        {
            return AnnotationKind::Bookmark;
        }
        if NOTE_WORDS
            .iter()
            .any(|w| find_ci_span(part, w, true).is_some())
            || NOTE_CJK
                .iter()
                .any(|w| find_ci_span(part, w, false).is_some())
        {
            return AnnotationKind::Note;
        }
    }
    AnnotationKind::Highlight
}

fn localized_month_number(token: &str) -> Option<u32> {
    let clean = token
        .trim_matches(|c: char| !c.is_alphabetic())
        .to_lowercase();
    match clean.as_str() {
        "january" | "jan" | "januar" | "jän" | "jänner" | "janvier" | "janv" | "enero" | "ene"
        | "gennaio" | "gen" | "janeiro" | "январь" | "января" | "янв" => Some(1),
        "february" | "feb" | "februar" | "février" | "fevrier" | "févr" | "fevr" | "febrero"
        | "febbraio" | "fevereiro" | "fev" | "февраль" | "февраля" | "фев" => {
            Some(2)
        }
        "march" | "mar" | "märz" | "marz" | "mär" | "mars" | "marzo" | "março" | "marco"
        | "март" | "марта" | "мар" => Some(3),
        "april" | "apr" | "avril" | "avr" | "abril" | "abr" | "aprile" | "апрель" | "апреля"
        | "апр" => Some(4),
        "may" | "mai" | "mayo" | "maggio" | "mag" | "maio" | "май" | "мая" => Some(5),
        "june" | "jun" | "juni" | "juin" | "junio" | "giugno" | "giu" | "junho" | "июнь"
        | "июня" | "июн" => Some(6),
        "july" | "jul" | "juli" | "juillet" | "juil" | "julio" | "luglio" | "lug" | "julho"
        | "июль" | "июля" | "июл" => Some(7),
        "august" | "aug" | "août" | "aout" | "agosto" | "ago" | "август" | "августа" | "авг" => {
            Some(8)
        }
        "september" | "sep" | "sept" | "septembre" | "septiembre" | "settembre" | "set"
        | "setembro" | "сентябрь" | "сентября" | "сен" | "сент" => Some(9),
        "october" | "oct" | "oktober" | "okt" | "octobre" | "octubre" | "ottobre" | "ott"
        | "outubro" | "out" | "октябрь" | "октября" | "окт" => Some(10),
        "november" | "nov" | "novembre" | "noviembre" | "novembro" | "ноябрь" | "ноября"
        | "ноя" | "нояб" => Some(11),
        "december" | "dec" | "dezember" | "dez" | "décembre" | "decembre" | "déc" | "diciembre"
        | "dic" | "dicembre" | "dezembro" | "декабрь" | "декабря" | "дек" => {
            Some(12)
        }
        _ => None,
    }
}

fn parse_hms_token(raw: &str) -> Option<(u32, u32, u32)> {
    let mut parts = raw.split([':', '：']);
    let h: u32 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let s: u32 = match parts.next() {
        Some(sec) => sec.parse().ok()?,
        None => 0,
    };
    if parts.next().is_some() || h > 23 || m > 59 || s > 59 {
        return None;
    }
    Some((h, m, s))
}

fn parse_cjk_kindle_date(s: &str) -> Option<String> {
    let (year_part, after_y) = s.split_once('年')?;
    let (month_part, after_m) = after_y.split_once('月')?;
    let (day_part, after_d) = after_m.split_once('日')?;
    let year_digits: String = year_part
        .chars()
        .rev()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    let year: i32 = year_digits.parse().ok()?;
    let month: u32 = month_part.trim().parse().ok()?;
    let day: u32 = day_part.trim().parse().ok()?;
    let date = NaiveDate::from_ymd_opt(year, month, day)?;

    let rest = after_d.trim();
    let is_pm =
        rest.contains("下午") || rest.contains("午後") || find_ci_span(rest, "pm", true).is_some();
    let is_am =
        rest.contains("上午") || rest.contains("午前") || find_ci_span(rest, "am", true).is_some();

    let mut time_candidate = None;
    let mut cur = String::new();
    for ch in rest.chars() {
        if ch.is_ascii_digit() || matches!(ch, ':' | '：') {
            cur.push(ch);
        } else {
            if cur.contains(':') || cur.contains('：') {
                time_candidate = Some(std::mem::take(&mut cur));
                break;
            }
            cur.clear();
        }
    }
    if time_candidate.is_none() && (cur.contains(':') || cur.contains('：')) {
        time_candidate = Some(cur);
    }

    let (mut h, m, sec) = if let Some(t) = time_candidate {
        parse_hms_token(&t)?
    } else {
        (0, 0, 0)
    };
    if is_pm && (1..=11).contains(&h) {
        h += 12;
    } else if is_am && h == 12 {
        h = 0;
    }
    let dt = date.and_hms_opt(h, m, sec)?;
    Some(dt.format("%Y-%m-%dT%H:%M:%SZ").to_string())
}

fn strip_leading_weekday_comma(s: &str) -> Option<&str> {
    let (head, rest) = s.split_once(',')?;
    let h = head.trim();
    (!h.is_empty()
        && h.chars().all(|c| c.is_alphabetic() || c == '.' || c == '-')
        && h.chars().any(char::is_alphabetic))
    .then(|| rest.trim())
}

fn parse_localized_kindle_date(s: &str) -> Option<String> {
    let s = strip_leading_weekday_comma(s).unwrap_or(s);
    let mut year: Option<i32> = None;
    let mut month: Option<(usize, u32)> = None;
    let mut day: Option<u32> = None;
    let mut time: Option<(u32, u32, u32)> = None;
    let mut saw_colon_token = false;
    let mut is_am = false;
    let mut is_pm = false;

    for (tok_idx, raw_tok) in s
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|t| !t.trim().is_empty())
        .enumerate()
    {
        let tok = raw_tok.trim();
        let lower = tok.to_lowercase();
        if matches!(lower.as_str(), "am" | "a.m." | "a.m") {
            is_am = true;
            continue;
        }
        if matches!(lower.as_str(), "pm" | "p.m." | "p.m") {
            is_pm = true;
            continue;
        }
        if tok.contains(':') || tok.contains('：') {
            saw_colon_token = true;
            let trimmed_time = if let Some(t) = lower.strip_suffix("pm") {
                is_pm = true;
                t
            } else if let Some(t) = lower.strip_suffix("am") {
                is_am = true;
                t
            } else {
                tok
            };
            let cleaned_time = trimmed_time.trim_matches('.');
            time = Some(parse_hms_token(cleaned_time)?);
            continue;
        }
        if let Some(m) = localized_month_number(tok) {
            if month.is_none() || month.is_some_and(|(idx, _)| idx == 0) {
                month = Some((tok_idx, m));
            }
            continue;
        }
        let num_str = lower
            .trim_end_matches('.')
            .strip_suffix("er")
            .unwrap_or_else(|| lower.trim_end_matches('.'));
        if !num_str.is_empty() && num_str.bytes().all(|b| b.is_ascii_digit()) {
            if num_str.len() == 4 && year.is_none() {
                year = num_str.parse().ok();
            } else if day.is_none()
                && let Ok(d) = num_str.parse::<u32>()
                && (1..=31).contains(&d)
            {
                day = Some(d);
            }
        }
    }

    if saw_colon_token && time.is_none() {
        return None;
    }
    let date = NaiveDate::from_ymd_opt(year?, month?.1, day?)?;
    let (mut h, m, sec) = time.unwrap_or((0, 0, 0));
    if is_pm && (1..=11).contains(&h) {
        h += 12;
    } else if is_am && h == 12 {
        h = 0;
    }
    let dt = date.and_hms_opt(h, m, sec)?;
    Some(dt.format("%Y-%m-%dT%H:%M:%SZ").to_string())
}

fn parse_kindle_timestamp(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let date_part = strip_kindle_added_prefix(trimmed).unwrap_or(trimmed);
    if date_part.is_empty() {
        return None;
    }
    if date_part.contains('年')
        && let Some(iso) = parse_cjk_kindle_date(date_part)
    {
        return Some(iso);
    }
    let without_weekday = strip_leading_weekday_comma(date_part);
    const DATETIME_FORMATS: &[&str] = &[
        "%A, %B %d, %Y %I:%M:%S %p",
        "%A, %B %e, %Y %I:%M:%S %p",
        "%A, %B %d, %Y, %I:%M:%S %p",
        "%A, %B %e, %Y, %I:%M:%S %p",
        "%A, %B %d, %Y, %I:%M %p",
        "%A, %B %d, %Y %I:%M %p",
        "%A, %B %d, %Y %H:%M:%S",
        "%A, %B %d, %Y %H:%M",
        "%A, %d %B %Y %H:%M:%S",
        "%A, %d %B %Y %H:%M",
        "%A, %d %B %Y, %H:%M:%S",
        "%A, %d %B %Y, %H:%M",
        "%A, %d %B %Y %I:%M:%S %p",
        "%A, %d %B %Y %I:%M %p",
        "%B %d, %Y, %I:%M:%S %p",
        "%B %e, %Y, %I:%M:%S %p",
        "%B %d, %Y %I:%M:%S %p",
        "%B %e, %Y %I:%M:%S %p",
        "%B %d, %Y, %I:%M %p",
        "%B %d, %Y %I:%M %p",
        "%B %d, %Y %H:%M:%S",
        "%B %d, %Y %H:%M",
        "%d %B %Y %H:%M:%S",
        "%d %B %Y %H:%M",
        "%d %B %Y, %H:%M:%S",
        "%d %B %Y, %H:%M",
        "%d %B %Y %I:%M:%S %p",
        "%d %B %Y %I:%M %p",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
    ];
    const DATE_FORMATS: &[&str] = &[
        "%A, %B %d, %Y",
        "%A, %B %e, %Y",
        "%A, %b %d, %Y",
        "%A, %d %B %Y",
        "%B %d, %Y",
        "%B %e, %Y",
        "%b %d, %Y",
        "%d %B %Y",
        "%Y-%m-%d",
    ];
    for candidate in std::iter::once(date_part).chain(without_weekday) {
        for fmt in DATETIME_FORMATS {
            if let Ok(dt) = NaiveDateTime::parse_from_str(candidate, fmt) {
                return Some(dt.format("%Y-%m-%dT%H:%M:%SZ").to_string());
            }
        }
        for fmt in DATE_FORMATS {
            if let Ok(date) = NaiveDate::parse_from_str(candidate, fmt)
                && let Some(dt) = date.and_hms_opt(0, 0, 0)
            {
                return Some(dt.format("%Y-%m-%dT%H:%M:%SZ").to_string());
            }
        }
    }
    if let Some(iso) = parse_localized_kindle_date(date_part) {
        return Some(iso);
    }
    Some(date_part.to_owned())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct KindleRange {
    start: u64,
    end: u64,
}

impl KindleRange {
    fn overlaps(self, other: Self) -> bool {
        self.start <= other.end && other.start <= self.end
    }
}

#[derive(Debug, Clone, Default)]
struct KindleLocInfo {
    loc: Option<KindleRange>,
    page: Option<KindleRange>,
}

fn parse_first_numeric_range(s: &str) -> Option<KindleRange> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && !bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    let start_begin = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let start_str = &s[start_begin..i];
    let start: u64 = start_str.parse().ok()?;
    let rest = s[i..].trim_start();
    if let Some(after_dash) = rest
        .strip_prefix('-')
        .or_else(|| rest.strip_prefix('–'))
        .or_else(|| rest.strip_prefix('—'))
    {
        let after_dash = after_dash.trim_start();
        let end_len = after_dash.bytes().take_while(u8::is_ascii_digit).count();
        if end_len > 0 {
            let end_str = &after_dash[..end_len];
            if let Ok(mut end) = end_str.parse::<u64>() {
                if end < start && end_str.len() < start_str.len() {
                    let expanded =
                        format!("{}{end_str}", &start_str[..start_str.len() - end_str.len()]);
                    if let Ok(v) = expanded.parse::<u64>() {
                        end = v;
                    }
                }
                return Some(KindleRange {
                    start: start.min(end),
                    end: start.max(end),
                });
            }
        }
    }
    Some(KindleRange { start, end: start })
}

fn kindle_locations_overlap(
    hl_info: &KindleLocInfo,
    hl_location: &str,
    note_info: &KindleLocInfo,
    note_location: &str,
) -> bool {
    if let (Some(hl), Some(nl)) = (hl_info.loc, note_info.loc) {
        return hl.overlaps(nl);
    }
    if let (Some(hp), Some(np)) = (hl_info.page, note_info.page) {
        return hp.overlaps(np);
    }
    let a = hl_location.trim();
    let b = note_location.trim();
    !a.is_empty() && !b.is_empty() && a.to_lowercase() == b.to_lowercase()
}

/// Parse Kindle `My Clippings.txt` highlights, notes, and bookmarks.
pub fn parse_kindle_clippings(raw: &str) -> Vec<ExtractedAnnotation> {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut out: Vec<(ExtractedAnnotation, KindleLocInfo)> = Vec::new();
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
        let parts: Vec<&str> = meta.split('|').map(str::trim).collect();
        let ts_idx = parts
            .iter()
            .position(|p| strip_kindle_added_prefix(p).is_some());
        let non_ts_parts: Vec<&str> = parts
            .iter()
            .enumerate()
            .filter(|(idx, _)| Some(*idx) != ts_idx)
            .map(|(_, p)| *p)
            .collect();
        let kind = detect_kindle_kind(&non_ts_parts);

        let mut page_part = None;
        let mut loc_part = None;
        for part in &non_ts_parts {
            if loc_part.is_none()
                && let Some(found) = extract_kindle_location_marker(part)
            {
                loc_part = Some(found);
            }
            if page_part.is_none()
                && let Some(found) = extract_kindle_page_marker(part)
            {
                page_part = Some(found);
            }
        }
        let loc_info = KindleLocInfo {
            loc: loc_part.as_deref().and_then(parse_first_numeric_range),
            page: page_part.as_deref().and_then(parse_first_numeric_range),
        };
        let location = match (page_part, loc_part) {
            (Some(p), Some(l)) => {
                let p_lower = p.to_lowercase();
                let l_lower = l.to_lowercase();
                if p_lower.contains(&l_lower) {
                    p
                } else if l_lower.contains(&p_lower) {
                    l
                } else {
                    format!("{p}, {l}")
                }
            }
            (None, Some(l)) => l,
            (Some(p), None) => p,
            (None, None) => String::new(),
        };
        let timestamp = ts_idx.and_then(|idx| parse_kindle_timestamp(parts[idx]));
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
        let book_title = (!title.is_empty()).then_some(title);
        if kind == AnnotationKind::Note
            && let Some((prev, prev_loc)) = out.last_mut()
            && prev.kind == AnnotationKind::Highlight
            && prev.book_title == book_title
            && prev.book_author == author
            && kindle_locations_overlap(prev_loc, &prev.location, &loc_info, &location)
        {
            if !note.is_empty() {
                if prev.note.is_empty() {
                    prev.note = note;
                } else if prev.note != note {
                    prev.note.push('\n');
                    prev.note.push_str(&note);
                }
            }
            continue;
        }
        out.push((
            ExtractedAnnotation {
                kind,
                text,
                note,
                color: None,
                location,
                author: None,
                timestamp,
                book_title,
                book_author: author,
                calibre_highlight: None,
            },
            loc_info,
        ));
    }
    out.into_iter().map(|(ann, _)| ann).collect()
}

#[derive(Debug, Clone)]
enum LuaValue {
    String(String),
    Number(String),
    Bool,
    Nil,
    Table(Vec<(Option<String>, LuaValue)>),
}

impl LuaValue {
    fn as_table(&self) -> Option<&[(Option<String>, LuaValue)]> {
        match self {
            Self::Table(entries) => Some(entries),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s),
            _ => None,
        }
    }

    fn as_number(&self) -> Option<&str> {
        match self {
            Self::Number(n) => Some(n),
            _ => None,
        }
    }

    fn get(&self, key: &str) -> Option<&LuaValue> {
        self.as_table()?
            .iter()
            .find(|(k, _)| k.as_deref() == Some(key))
            .map(|(_, v)| v)
    }
}

struct LuaParser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> LuaParser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn long_bracket_level(&self, at: usize) -> Option<(usize, usize)> {
        if self.bytes.get(at) != Some(&b'[') {
            return None;
        }
        let mut p = at + 1;
        while p < self.bytes.len() && self.bytes[p] == b'=' {
            p += 1;
        }
        if self.bytes.get(p) == Some(&b'[') {
            Some((p - at - 1, p + 1))
        } else {
            None
        }
    }

    fn read_long_bracket_content(&mut self, level: usize, content_start: usize) -> String {
        let mut start = content_start;
        if self.bytes.get(start) == Some(&b'\r') && self.bytes.get(start + 1) == Some(&b'\n') {
            start += 2;
        } else if self.bytes.get(start) == Some(&b'\n') {
            start += 1;
        }
        let mut p = start;
        while p < self.bytes.len() {
            if self.bytes[p] == b']' {
                let mut q = p + 1;
                let mut eq = 0;
                while eq < level && self.bytes.get(q) == Some(&b'=') {
                    q += 1;
                    eq += 1;
                }
                if eq == level && self.bytes.get(q) == Some(&b']') {
                    self.pos = q + 1;
                    return self.src[start..p].to_owned();
                }
            }
            p += 1;
        }
        self.pos = self.bytes.len();
        self.src[start..].to_owned()
    }

    fn skip_ws_and_comments(&mut self) {
        loop {
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }
            if self.pos + 1 < self.bytes.len()
                && self.bytes[self.pos] == b'-'
                && self.bytes[self.pos + 1] == b'-'
            {
                self.pos += 2;
                if let Some((level, content_start)) = self.long_bracket_level(self.pos) {
                    let _ = self.read_long_bracket_content(level, content_start);
                } else {
                    while self.pos < self.bytes.len() && self.bytes[self.pos] != b'\n' {
                        self.pos += 1;
                    }
                }
            } else {
                break;
            }
        }
    }

    fn parse_quoted_string(&mut self, quote: u8) -> String {
        self.pos += 1; // skip opening quote
        let mut out: Vec<u8> = Vec::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == quote {
                self.pos += 1;
                break;
            }
            if b == b'\\' && self.pos + 1 < self.bytes.len() {
                self.pos += 1;
                let esc = self.bytes[self.pos];
                match esc {
                    b'n' => {
                        out.push(b'\n');
                        self.pos += 1;
                    }
                    b'r' => {
                        out.push(b'\r');
                        self.pos += 1;
                    }
                    b't' => {
                        out.push(b'\t');
                        self.pos += 1;
                    }
                    b'\\' => {
                        out.push(b'\\');
                        self.pos += 1;
                    }
                    b'"' => {
                        out.push(b'"');
                        self.pos += 1;
                    }
                    b'\'' => {
                        out.push(b'\'');
                        self.pos += 1;
                    }
                    b'a' => {
                        out.push(0x07);
                        self.pos += 1;
                    }
                    b'b' => {
                        out.push(0x08);
                        self.pos += 1;
                    }
                    b'f' => {
                        out.push(0x0c);
                        self.pos += 1;
                    }
                    b'v' => {
                        out.push(0x0b);
                        self.pos += 1;
                    }
                    b'\n' => {
                        out.push(b'\n');
                        self.pos += 1;
                    }
                    b'\r' => {
                        out.push(b'\n');
                        self.pos += 1;
                        if self.peek() == Some(b'\n') {
                            self.pos += 1;
                        }
                    }
                    b'x' if self.pos + 2 < self.bytes.len() => {
                        if let Ok(hex) =
                            std::str::from_utf8(&self.bytes[self.pos + 1..self.pos + 3])
                            && let Ok(val) = u8::from_str_radix(hex, 16)
                        {
                            out.push(val);
                            self.pos += 3;
                        } else {
                            self.pos += 1;
                        }
                    }
                    b'u' if self.bytes.get(self.pos + 1) == Some(&b'{') => {
                        let start = self.pos + 2;
                        if let Some(rel_end) = self.bytes[start..].iter().position(|&c| c == b'}') {
                            if let Ok(hex) =
                                std::str::from_utf8(&self.bytes[start..start + rel_end])
                                && let Ok(code) = u32::from_str_radix(hex, 16)
                                && let Some(ch) = char::from_u32(code)
                            {
                                let mut buf = [0u8; 4];
                                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                            }
                            self.pos = start + rel_end + 1;
                        } else {
                            self.pos += 1;
                        }
                    }
                    b'0'..=b'9' => {
                        let start = self.pos;
                        let mut end = start;
                        while end < self.bytes.len()
                            && self.bytes[end].is_ascii_digit()
                            && end - start < 3
                        {
                            end += 1;
                        }
                        if let Ok(dec) = std::str::from_utf8(&self.bytes[start..end])
                            && let Ok(val) = dec.parse::<u16>()
                            && let Ok(byte) = u8::try_from(val)
                        {
                            out.push(byte);
                        }
                        self.pos = end;
                    }
                    _ => {
                        if let Some(ch) = self.src[self.pos..].chars().next() {
                            let len = ch.len_utf8();
                            out.extend_from_slice(&self.bytes[self.pos..self.pos + len]);
                            self.pos += len;
                        }
                    }
                }
                continue;
            }
            if let Some(ch) = self.src[self.pos..].chars().next() {
                let len = ch.len_utf8();
                out.extend_from_slice(&self.bytes[self.pos..self.pos + len]);
                self.pos += len;
            } else {
                break;
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    fn parse_ident(&mut self) -> String {
        let start = self.pos;
        while self.pos < self.bytes.len()
            && (self.bytes[self.pos].is_ascii_alphanumeric() || self.bytes[self.pos] == b'_')
        {
            self.pos += 1;
        }
        self.src[start..self.pos].to_owned()
    }

    fn parse_number(&mut self) -> String {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        if self.bytes.get(self.pos) == Some(&b'0')
            && matches!(self.bytes.get(self.pos + 1), Some(b'x' | b'X'))
        {
            self.pos += 2;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_hexdigit() {
                self.pos += 1;
            }
            return self.src[start..self.pos].to_owned();
        }
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        self.src[start..self.pos].to_owned()
    }

    fn parse_table(&mut self, depth: usize) -> Option<LuaValue> {
        if depth > 32 || self.peek() != Some(b'{') {
            return None;
        }
        self.pos += 1; // skip '{'
        let mut entries = Vec::new();
        loop {
            self.skip_ws_and_comments();
            let Some(b) = self.peek() else {
                break;
            };
            if b == b'}' {
                self.pos += 1;
                break;
            }
            if b == b',' || b == b';' {
                self.pos += 1;
                continue;
            }
            if b == b'[' && self.long_bracket_level(self.pos).is_none() {
                self.pos += 1; // skip '['
                self.skip_ws_and_comments();
                let key_val = self.parse_value(depth + 1)?;
                self.skip_ws_and_comments();
                if self.peek() == Some(b']') {
                    self.pos += 1;
                }
                self.skip_ws_and_comments();
                if self.peek() == Some(b'=') {
                    self.pos += 1;
                }
                let val = self.parse_value(depth + 1)?;
                let key = match key_val {
                    LuaValue::String(s) | LuaValue::Number(s) => Some(s),
                    _ => None,
                };
                entries.push((key, val));
            } else if b.is_ascii_alphabetic() || b == b'_' {
                let saved = self.pos;
                let ident = self.parse_ident();
                self.skip_ws_and_comments();
                if self.peek() == Some(b'=') {
                    self.pos += 1;
                    let val = self.parse_value(depth + 1)?;
                    entries.push((Some(ident), val));
                } else {
                    self.pos = saved;
                    let val = self.parse_value(depth + 1)?;
                    entries.push((None, val));
                }
            } else {
                let val = self.parse_value(depth + 1)?;
                entries.push((None, val));
            }
            self.skip_ws_and_comments();
            if matches!(self.peek(), Some(b',' | b';')) {
                self.pos += 1;
            }
        }
        Some(LuaValue::Table(entries))
    }

    fn parse_value(&mut self, depth: usize) -> Option<LuaValue> {
        if depth > 32 {
            return None;
        }
        self.skip_ws_and_comments();
        let b = self.peek()?;
        match b {
            b'{' => self.parse_table(depth),
            b'"' | b'\'' => Some(LuaValue::String(self.parse_quoted_string(b))),
            b'[' => {
                let (level, content_start) = self.long_bracket_level(self.pos)?;
                Some(LuaValue::String(
                    self.read_long_bracket_content(level, content_start),
                ))
            }
            b'-' | b'0'..=b'9' => Some(LuaValue::Number(self.parse_number())),
            _ if b.is_ascii_alphabetic() || b == b'_' => {
                let ident = self.parse_ident();
                match ident.as_str() {
                    "true" | "false" => Some(LuaValue::Bool),
                    "nil" => Some(LuaValue::Nil),
                    _ => Some(LuaValue::String(ident)),
                }
            }
            _ => {
                self.pos += self.src[self.pos..]
                    .chars()
                    .next()
                    .map_or(1, char::len_utf8);
                Some(LuaValue::Nil)
            }
        }
    }

    fn parse_root(&mut self) -> Option<LuaValue> {
        if self.src.starts_with('\u{feff}') {
            self.pos += '\u{feff}'.len_utf8();
        }
        self.skip_ws_and_comments();
        if self.src[self.pos..].starts_with("return")
            && self
                .bytes
                .get(self.pos + 6)
                .is_none_or(|b| !b.is_ascii_alphanumeric() && *b != b'_')
        {
            self.pos += 6;
        }
        self.parse_value(0)
    }
}

fn lua_doc_props(root: &LuaValue) -> (Option<String>, Option<String>) {
    let Some(props) = root.get("doc_props") else {
        return (None, None);
    };
    let title = props
        .get("title")
        .and_then(LuaValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let author = props
        .get("authors")
        .or_else(|| props.get("author"))
        .and_then(LuaValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    (title, author)
}

fn is_koreader_annotation_entry(val: &LuaValue, allow_without_datetime: bool) -> bool {
    let has_datetime = val.get("datetime").and_then(LuaValue::as_str).is_some();
    let has_page_scalar = val
        .get("page")
        .is_some_and(|v| v.as_str().is_some() || v.as_number().is_some());
    let has_pageno_scalar = val
        .get("pageno")
        .is_some_and(|v| v.as_str().is_some() || v.as_number().is_some());
    let has_text_or_note = val.get("text").and_then(LuaValue::as_str).is_some()
        || val.get("note").and_then(LuaValue::as_str).is_some()
        || val.get("notes").and_then(LuaValue::as_str).is_some();
    if has_datetime {
        return has_text_or_note
            || has_page_scalar
            || has_pageno_scalar
            || val.get("pos0").is_some();
    }
    if !allow_without_datetime {
        return false;
    }
    let has_drawer = val.get("drawer").and_then(LuaValue::as_str).is_some();
    let looks_like_coord_box = val.get("x").is_some()
        && val.get("y").is_some()
        && !has_text_or_note
        && !has_drawer
        && val.get("pos0").is_none();
    if looks_like_coord_box {
        return false;
    }
    has_text_or_note
        || has_drawer
        || val.get("pos0").is_some()
        || has_page_scalar
        || has_pageno_scalar
}

fn collect_koreader_entries<'a>(
    val: &'a LuaValue,
    allow_without_datetime: bool,
    capture_page_key: bool,
    fallback_page: Option<&'a str>,
    out: &mut Vec<(&'a LuaValue, Option<&'a str>)>,
) {
    if is_koreader_annotation_entry(val, allow_without_datetime) {
        out.push((val, fallback_page));
        return;
    }
    if let Some(entries) = val.as_table() {
        for (key, child) in entries {
            let child_fallback = if fallback_page.is_some() {
                fallback_page
            } else if capture_page_key {
                key.as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            } else {
                None
            };
            collect_koreader_entries(child, allow_without_datetime, false, child_fallback, out);
        }
    }
}

fn koreader_entry_page(entry: &LuaValue, fallback_page: Option<&str>) -> String {
    if let Some(pos0) = entry.get("pos0") {
        if let Some(s) = pos0.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            return s.to_owned();
        }
        if let Some(p) = pos0
            .get("page")
            .and_then(|v| v.as_number().or_else(|| v.as_str()))
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return format!("page:{p}");
        }
    }
    if let Some(page) = entry.get("page") {
        if let Some(s) = page.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            return s.to_owned();
        }
        if let Some(n) = page.as_number().map(str::trim).filter(|s| !s.is_empty()) {
            return format!("page:{n}");
        }
    }
    if let Some(n) = entry
        .get("pageno")
        .and_then(LuaValue::as_number)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return format!("page:{n}");
    }
    if let Some(fallback) = fallback_page.map(str::trim).filter(|s| !s.is_empty()) {
        return format!("page:{fallback}");
    }
    String::new()
}

/// KOReader encodes the source book format in `metadata.<format>.lua`.
pub fn koreader_sidecar_format(name: &str) -> Option<&str> {
    name.strip_prefix("metadata.")?
        .strip_suffix(".lua")
        .filter(|ext| !ext.is_empty() && ext.bytes().all(|c| c.is_ascii_alphanumeric()))
}

/// Parse KOReader `.sdr/metadata.*.lua` highlights, notes, and bookmarks.
pub fn parse_koreader_lua(raw: &str) -> Vec<ExtractedAnnotation> {
    let Some(root) = LuaParser::new(raw).parse_root() else {
        return Vec::new();
    };
    let (book_title, book_author) = lua_doc_props(&root);
    let mut entry_nodes: Vec<(&str, &LuaValue, Option<&str>)> = Vec::new();
    let mut found_section = false;
    for section_key in ["annotations", "highlight", "bookmarks"] {
        if let Some(section) = root.get(section_key) {
            found_section = true;
            let mut nodes = Vec::new();
            let allow_without_datetime = matches!(section_key, "highlight" | "bookmarks");
            let capture_page_key = section_key == "highlight";
            collect_koreader_entries(
                section,
                allow_without_datetime,
                capture_page_key,
                None,
                &mut nodes,
            );
            entry_nodes.extend(nodes.into_iter().map(|(n, fb)| (section_key, n, fb)));
        }
    }
    if !found_section {
        let mut nodes = Vec::new();
        collect_koreader_entries(&root, false, false, None, &mut nodes);
        entry_nodes.extend(nodes.into_iter().map(|(n, fb)| ("", n, fb)));
    }

    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut emitted_highlights: std::collections::HashSet<(String, Option<String>)> =
        std::collections::HashSet::new();
    for (section, entry, fallback_page) in entry_nodes {
        let text = entry
            .get("text")
            .and_then(LuaValue::as_str)
            .unwrap_or_default()
            .to_owned();
        let note_field = entry
            .get("note")
            .and_then(LuaValue::as_str)
            .map(str::to_owned);
        let notes_field = entry
            .get("notes")
            .and_then(LuaValue::as_str)
            .map(str::to_owned);
        let has_notes_only = text.trim().is_empty()
            && note_field.is_none()
            && notes_field.as_deref().is_some_and(|s| !s.trim().is_empty());
        let datetime = entry
            .get("datetime")
            .and_then(LuaValue::as_str)
            .map(str::to_owned);
        if section == "bookmarks" {
            let notes_match = notes_field
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_some_and(|s| emitted_highlights.contains(&(s.to_owned(), datetime.clone())));
            let text_match = !text.trim().is_empty()
                && emitted_highlights.contains(&(text.trim().to_owned(), datetime.clone()));
            if notes_match || text_match {
                continue;
            }
        }
        let note = note_field.or(notes_field).unwrap_or_default();
        let drawer = entry
            .get("drawer")
            .and_then(LuaValue::as_str)
            .unwrap_or_default()
            .trim();
        let color = entry
            .get("color")
            .and_then(LuaValue::as_str)
            .map(str::to_owned);
        let chapter = entry
            .get("chapter")
            .and_then(LuaValue::as_str)
            .unwrap_or_default()
            .to_owned();
        let page = koreader_entry_page(entry, fallback_page);
        let text_empty = text.trim().is_empty();
        let note_empty = note.trim().is_empty();
        if text_empty && note_empty && page.is_empty() && chapter.is_empty() {
            continue;
        }
        let key = (
            text.clone(),
            note.clone(),
            datetime.clone().unwrap_or_default(),
            page.clone(),
        );
        if !seen.insert(key) {
            continue;
        }
        let has_highlight_marker =
            section == "highlight" || entry.get("pos1").is_some() || entry.get("pboxes").is_some();
        let fallback_title = || {
            if !chapter.is_empty() {
                chapter.clone()
            } else if !page.is_empty() {
                page.clone()
            } else {
                "Bookmark".to_owned()
            }
        };
        let (kind, final_text, final_note) = match drawer {
            "underscore" | "underline" => (AnnotationKind::Underline, text, note),
            d if !d.is_empty() => (AnnotationKind::Highlight, text, note),
            _ if has_notes_only => (AnnotationKind::Bookmark, note, String::new()),
            _ if section == "bookmarks" => {
                let title = if !text_empty { text } else { fallback_title() };
                (AnnotationKind::Bookmark, title, note)
            }
            _ if has_highlight_marker => (AnnotationKind::Highlight, text, note),
            _ if text_empty && !note_empty => (AnnotationKind::Note, String::new(), note),
            _ => {
                let title = if !text_empty { text } else { fallback_title() };
                (AnnotationKind::Bookmark, title, note)
            }
        };
        if matches!(kind, AnnotationKind::Highlight | AnnotationKind::Underline)
            && !final_text.trim().is_empty()
        {
            emitted_highlights.insert((final_text.trim().to_owned(), datetime.clone()));
        }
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
            book_title: book_title.clone(),
            book_author: book_author.clone(),
            calibre_highlight: None,
        });
    }
    out
}

fn is_epub_cfi(loc: &str) -> bool {
    let t = loc.trim();
    t.starts_with("epubcfi(") || (t.starts_with('/') && t.contains('!'))
}

fn normalize_iso_timestamp(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.to_rfc3339());
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M:%S"] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            return Some(dt.format("%Y-%m-%dT%H:%M:%SZ").to_string());
        }
    }
    None
}

/// Export annotations as deterministic, spec-compliant W3C Web Annotation Data Model (JSON-LD).
pub fn to_w3c_json(source_iri: &str, items: &[ExtractedAnnotation]) -> Result<String, String> {
    let mut ordered: Vec<(usize, &ExtractedAnnotation)> = items.iter().enumerate().collect();
    ordered.sort_by(|(idx_a, a), (idx_b, b)| {
        (
            a.book_title.as_deref().unwrap_or(""),
            a.location.as_str(),
            a.timestamp.as_deref().unwrap_or(""),
            *idx_a,
        )
            .cmp(&(
                b.book_title.as_deref().unwrap_or(""),
                b.location.as_str(),
                b.timestamp.as_deref().unwrap_or(""),
                *idx_b,
            ))
    });

    let mut out = Vec::with_capacity(ordered.len());
    for (sorted_idx, (_, item)) in ordered.into_iter().enumerate() {
        let mut selectors = Vec::new();
        let loc = item.location.trim();
        if !loc.is_empty() {
            if is_epub_cfi(loc) {
                selectors.push(json!({
                    "type": "FragmentSelector",
                    "conformsTo": "http://www.idpf.org/epub/linking/cfi/epub-cfi.html",
                    "value": loc,
                }));
            } else {
                selectors.push(json!({
                    "type": "FragmentSelector",
                    "value": loc,
                }));
            }
        }
        let exact = item.text.trim();
        if !exact.is_empty() {
            selectors.push(json!({
                "type": "TextQuoteSelector",
                "exact": exact,
            }));
        }

        let mut target = Map::new();
        target.insert("type".into(), json!("SpecificResource"));
        target.insert("source".into(), json!(source_iri));
        match selectors.len() {
            0 => {}
            1 => {
                target.insert("selector".into(), selectors.remove(0));
            }
            _ => {
                target.insert("selector".into(), Value::Array(selectors));
            }
        }
        if let Some(color) = item
            .color
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            target.insert("styleClass".into(), json!(color));
        } else if item.kind == AnnotationKind::Underline {
            target.insert("styleClass".into(), json!("underline"));
        }

        let motivation = match item.kind {
            AnnotationKind::Highlight | AnnotationKind::Underline => "highlighting",
            AnnotationKind::Bookmark => "bookmarking",
            AnnotationKind::Note => "commenting",
        };

        let mut obj = Map::new();
        obj.insert("@context".into(), json!("http://www.w3.org/ns/anno.jsonld"));
        obj.insert(
            "id".into(),
            json!(format!("urn:annotation:ann-{sorted_idx}")),
        );
        obj.insert("type".into(), json!("Annotation"));
        obj.insert("motivation".into(), json!(motivation));
        obj.insert("target".into(), Value::Object(target));

        let note = item.note.trim();
        if !note.is_empty() {
            obj.insert(
                "body".into(),
                json!({
                    "type": "TextualBody",
                    "value": note,
                    "format": "text/plain",
                    "purpose": "commenting",
                }),
            );
        }
        if let Some(author) = item
            .author
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            obj.insert(
                "creator".into(),
                json!({
                    "type": "Person",
                    "name": author,
                }),
            );
        }
        if let Some(created) = item.timestamp.as_deref().and_then(normalize_iso_timestamp) {
            obj.insert("created".into(), json!(created));
        }
        out.push(Value::Object(obj));
    }

    serde_json::to_string(&out).map_err(|e| e.to_string())
}

/// Format annotations cleanly as Markdown.
/// When items carry `book_title` values that differ from `book_title` (for example,
/// whole-library exports), each book's annotations are labeled with its book title.
pub fn to_markdown(book_title: &str, items: &[ExtractedAnnotation]) -> String {
    let mut out = String::new();
    let heading = book_title.trim();
    if !heading.is_empty() {
        out.push_str("# ");
        out.push_str(heading);
        out.push_str("\n\n");
    }
    let multi_book = items.iter().any(|item| {
        item.book_title
            .as_deref()
            .map(str::trim)
            .is_some_and(|t| !t.is_empty() && t != heading)
    });
    let mut current_book: Option<&str> = None;
    for item in items {
        if multi_book {
            let item_book = item
                .book_title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Untitled book");
            if current_book != Some(item_book) {
                out.push_str("## ");
                out.push_str(item_book);
                out.push_str("\n\n");
                current_book = Some(item_book);
            }
        }
        let mut header_parts = vec![item.kind.as_label().to_owned()];
        if !item.location.trim().is_empty() {
            header_parts.push(item.location.trim().to_owned());
        }
        if let Some(ts) = item.timestamp.as_deref().filter(|s| !s.trim().is_empty()) {
            header_parts.push(ts.trim().to_owned());
        }
        out.push_str(if multi_book { "### " } else { "## " });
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
    use lopdf::{Object, Stream, dictionary};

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
        let ul_id = doc.add_object(Object::Dictionary(dictionary! {
            "Type" => "Annot",
            "Subtype" => "Underline",
            "Contents" => Object::string_literal("Check citation"),
            "M" => Object::string_literal("D:200405"),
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
            "Annots" => vec![hl_id.into(), ul_id.into(), note_id.into()],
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
        doc.save(&pdf_path).unwrap();

        let anns = extract_pdf_annotations(&pdf_path).unwrap();
        assert_eq!(anns.len(), 3);
        assert_eq!(anns[0].kind, AnnotationKind::Highlight);
        assert_eq!(anns[0].text, "PDF Highlight on page 1");
        assert_eq!(anns[0].note, "Key insight about engines");
        assert_eq!(anns[0].color.as_deref(), Some("#ffff00"));
        assert_eq!(anns[0].author.as_deref(), Some("Ada"));
        assert_eq!(anns[0].timestamp.as_deref(), Some("2026-04-01T12:30:00Z"));
        assert_eq!(anns[0].location, "page:1");
        assert_eq!(anns[1].kind, AnnotationKind::Underline);
        assert_eq!(anns[1].text, "PDF Underline on page 1");
        assert_eq!(anns[1].note, "Check citation");
        assert_eq!(anns[1].timestamp.as_deref(), Some("2004-05-01T00:00:00Z"));
        assert_eq!(anns[2].kind, AnnotationKind::Note);
        assert_eq!(anns[2].note, "Follow up on chapter 2");

        let w3c = to_w3c_json("urn:book:test", &anns).unwrap();
        assert!(w3c.contains("http://www.w3.org/ns/anno.jsonld"));
        assert!(w3c.contains("Key insight about engines"));
        assert!(w3c.contains("PDF Highlight on page 1"));
        let md = to_markdown("Test Book", &anns);
        assert!(md.contains("> PDF Highlight on page 1"));
        assert!(md.contains("Key insight about engines"));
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
==========\r\n\
Dune (Frank Herbert)\r\n\
- Your Note on Location 300 | Added on Monday, April 1, 2026 10:05:00 AM\r\n\
\r\n\
Standalone margin thought.\r\n\
==========\r\n";
        let parsed = parse_kindle_clippings(clippings);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].book_title.as_deref(), Some("Dune"));
        assert_eq!(parsed[0].book_author.as_deref(), Some("Frank Herbert"));
        assert_eq!(parsed[0].kind, AnnotationKind::Highlight);
        assert_eq!(parsed[0].text, "Fear is the mind-killer.");
        assert_eq!(parsed[0].note, "Litany against fear.");
        assert_eq!(parsed[0].location, "page 12, Location 180-185");
        assert_eq!(parsed[0].timestamp.as_deref(), Some("2026-04-01T10:00:00Z"));
        assert_eq!(parsed[1].kind, AnnotationKind::Note);
        assert_eq!(parsed[1].note, "Standalone margin thought.");
        assert_eq!(parsed[1].location, "Location 300");
        assert_eq!(parsed[1].timestamp.as_deref(), Some("2026-04-01T10:05:00Z"));
        assert_eq!(
            parse_kindle_timestamp("Added on Monday, April 1, 2026").as_deref(),
            Some("2026-04-01T00:00:00Z")
        );
        assert_eq!(
            parse_kindle_timestamp("Added on Apr 1, 2026").as_deref(),
            Some("2026-04-01T00:00:00Z")
        );
        assert_eq!(
            parse_kindle_timestamp("Added on Monday, Apr 1, 2026").as_deref(),
            Some("2026-04-01T00:00:00Z")
        );
        assert_eq!(
            parse_kindle_timestamp("Added on 2026-04-01").as_deref(),
            Some("2026-04-01T00:00:00Z")
        );
        assert_eq!(parse_kindle_timestamp("Added on   "), None);
        assert_eq!(
            parse_kindle_timestamp("Added on Unknown Date Format").as_deref(),
            Some("Unknown Date Format")
        );

        let lua = r#"-- KOReader sidecar with comments, nested pboxes/pos0, single-quoted and long strings
--[[ block comment with { unmatched brace and "quote ]]
return {
    ["doc_props"] = {
        ["title"] = 'Harbour Lantern',
        ["authors"] = [[Ada Lovelace]],
    },
    ["annotations"] = {
        [1] = {
            ["chapter"] = "Chapter 1",
            ["datetime"] = "2026-04-02 14:22:00",
            ["drawer"] = "lighten",
            ["color"] = "yellow",
            ["pboxes"] = {
                [1] = { ["h"] = 20, ["w"] = 100, ["x"] = 50, ["y"] = 120 },
            },
            ["pos0"] = { ["page"] = 14, ["x"] = 50, ["y"] = 120 },
            ["pos1"] = { ["page"] = 14, ["x"] = 150, ["y"] = 140 },
            ["text"] = "The lantern glowed.",
            ["note"] = [[Opening image]],
        },
        [2] = {
            ["chapter"] = 'Chapter 2',
            ["datetime"] = "2026-04-02 14:25:00",
            ["drawer"] = "underscore",
            ["pos0"] = "/body/p[4].0",
            ["text"] = 'Underlined phrase',
        },
    },
}"#;
        let ko = parse_koreader_lua(lua);
        assert_eq!(ko.len(), 2);
        assert_eq!(ko[0].kind, AnnotationKind::Highlight);
        assert_eq!(ko[0].text, "The lantern glowed.");
        assert_eq!(ko[0].note, "Opening image");
        assert_eq!(ko[0].color.as_deref(), Some("yellow"));
        assert_eq!(ko[0].location, "Chapter 1 (page:14)");
        assert_eq!(ko[0].book_title.as_deref(), Some("Harbour Lantern"));
        assert_eq!(ko[0].book_author.as_deref(), Some("Ada Lovelace"));
        assert_eq!(ko[1].kind, AnnotationKind::Underline);
        assert_eq!(ko[1].text, "Underlined phrase");
        assert_eq!(ko[1].location, "Chapter 2 (/body/p[4].0)");
    }

    #[test]
    fn w3c_json_is_deterministic_and_spec_compliant() {
        let items = vec![
            ExtractedAnnotation {
                kind: AnnotationKind::Underline,
                text: "Second quote".into(),
                note: String::new(),
                color: Some("blue".into()),
                location: "page:12".into(),
                author: Some("Ada".into()),
                timestamp: None,
                book_title: Some("Book B".into()),
                book_author: None,
                calibre_highlight: None,
            },
            ExtractedAnnotation {
                kind: AnnotationKind::Highlight,
                text: "First quote".into(),
                note: "A comment".into(),
                color: Some("yellow".into()),
                location: "epubcfi(/6/4!/4/2/1:0)".into(),
                author: None,
                timestamp: Some("2026-04-02 14:22:00".into()),
                book_title: Some("Book A".into()),
                book_author: None,
                calibre_highlight: None,
            },
        ];
        let json1 = to_w3c_json("urn:book:1", &items).unwrap();
        let json2 = to_w3c_json("urn:book:1", &items).unwrap();
        assert_eq!(json1, json2, "W3C JSON output must be deterministic");

        let parsed: Vec<Value> = serde_json::from_str(&json1).unwrap();
        assert_eq!(parsed.len(), 2);
        // Book A sorts before Book B
        assert_eq!(parsed[0]["motivation"], "highlighting");
        assert_eq!(parsed[0]["created"], "2026-04-02T14:22:00Z");
        assert_eq!(parsed[0]["body"]["value"], "A comment");
        assert_eq!(
            parsed[0]["target"]["selector"][0]["conformsTo"],
            "http://www.idpf.org/epub/linking/cfi/epub-cfi.html"
        );
        // Second item is Underline -> standard "highlighting" (NOT "underlining"), non-CFI -> no epub-cfi conformsTo, empty timestamp -> no "created"
        assert_eq!(parsed[1]["motivation"], "highlighting");
        assert!(parsed[1].get("created").is_none());
        assert!(parsed[1].get("body").is_none());
        assert_eq!(parsed[1]["creator"]["name"], "Ada");
        assert_eq!(parsed[1]["target"]["styleClass"], "blue");
        assert!(
            parsed[1]["target"]["selector"][0]
                .get("conformsTo")
                .is_none()
        );
    }

    #[test]
    fn lua_parser_handles_stray_multibyte_utf8_and_pdf_date_without_seconds() {
        // Unexpected multi-byte UTF-8 outside strings/comments must never panic.
        let malformed = "return { — «bad» [\"annotations\"] = { [1] = { [\"datetime\"] = \"2026-04-02 10:00:00\", [\"text\"] = \"Ok\" } } }";
        let _ = parse_koreader_lua(malformed);
        assert!(parse_koreader_lua("—").is_empty());
        assert_eq!(
            pdf_date_to_iso("D:202604011230+02'00'").as_deref(),
            Some("2026-04-01T12:30:00+02:00")
        );
    }

    #[test]
    fn pdf_color_hex_converts_cmyk_to_rgb() {
        let cyan = Object::Array(vec![1.0.into(), 0.0.into(), 0.0.into(), 0.0.into()]);
        assert_eq!(pdf_color_hex(&cyan).as_deref(), Some("#00ffff"));
        let yellow = Object::Array(vec![0.0.into(), 0.0.into(), 1.0.into(), 0.0.into()]);
        assert_eq!(pdf_color_hex(&yellow).as_deref(), Some("#ffff00"));
        let black = Object::Array(vec![0.0.into(), 0.0.into(), 0.0.into(), 1.0.into()]);
        assert_eq!(pdf_color_hex(&black).as_deref(), Some("#000000"));
        let half_cyan_dark = Object::Array(vec![0.5.into(), 0.0.into(), 0.0.into(), 0.5.into()]);
        assert_eq!(pdf_color_hex(&half_cyan_dark).as_deref(), Some("#408080"));
    }

    #[test]
    fn pdf_date_to_iso_supports_iso_32000_short_dates() {
        assert_eq!(
            pdf_date_to_iso("D:2004").as_deref(),
            Some("2004-01-01T00:00:00Z")
        );
        assert_eq!(
            pdf_date_to_iso("D:200405").as_deref(),
            Some("2004-05-01T00:00:00Z")
        );
        assert_eq!(
            pdf_date_to_iso("D:20040515").as_deref(),
            Some("2004-05-15T00:00:00Z")
        );
        assert_eq!(
            pdf_date_to_iso("D:2004051509").as_deref(),
            Some("2004-05-15T09:00:00Z")
        );
        assert_eq!(
            pdf_date_to_iso("D:2004051509+05'30'").as_deref(),
            Some("2004-05-15T09:00:00+05:30")
        );
        assert_eq!(
            pdf_date_to_iso("D:202604011230-04'00'").as_deref(),
            Some("2026-04-01T12:30:00-04:00")
        );
        assert_eq!(
            pdf_date_to_iso("D:20260401123045Z").as_deref(),
            Some("2026-04-01T12:30:45Z")
        );
        assert_eq!(
            pdf_date_to_iso("200405-02'00'").as_deref(),
            Some("2004-05-01T00:00:00-02:00")
        );
        assert_eq!(pdf_date_to_iso("D:202"), None);
        assert_eq!(pdf_date_to_iso("D:20245"), None);
        assert_eq!(pdf_date_to_iso("not-a-date"), None);
    }

    #[test]
    fn parses_calibre_bookmarks_all_formats_and_extracts_from_epub() {
        use std::io::Write;
        use zip::{ZipWriter, write::SimpleFileOptions};

        // 1. Calibre 5+ encoding=json+base64: (line-wrapped, with UTF-8 BOM)
        let payload_json = json!([
            {
                "type": "highlight",
                "highlighted_text": "The spice must flow.",
                "notes": "Key motif",
                "style": { "kind": "color", "which": "yellow" },
                "start_cfi": "/4/2/1:0",
                "timestamp": "2024-05-01T12:00:00Z"
            },
            {
                "type": "bookmark",
                "title": "Chapter 3",
                "pos": "epubcfi(/6/6!/4/2/1:0)",
                "timestamp": "2024-05-01T12:05:00Z"
            },
            {
                "type": "note",
                "notes": "Check appendix",
                "pos": "epubcfi(/6/8!/4/2/1:0)"
            },
            {
                "type": "bookmark",
                "title": "calibre_current_page_bookmark",
                "pos": "0.5"
            },
            {
                "type": "highlight",
                "highlighted_text": "Deleted quote",
                "removed": true
            },
            {
                "type": "last-read",
                "pos": "0.75"
            }
        ])
        .to_string();
        let b64 = base64::engine::general_purpose::STANDARD.encode(payload_json.as_bytes());
        let wrapped: String = b64
            .as_bytes()
            .chunks(40)
            .map(|c| std::str::from_utf8(c).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        let b64_file = format!("\u{feff}encoding=json+base64:\n{wrapped}\n");
        let parsed_b64 = parse_calibre_bookmarks(b64_file.as_bytes());
        assert_eq!(parsed_b64.len(), 3);
        assert_eq!(parsed_b64[0].kind, AnnotationKind::Highlight);
        assert_eq!(parsed_b64[0].text, "The spice must flow.");
        assert_eq!(parsed_b64[0].note, "Key motif");
        assert_eq!(parsed_b64[0].color.as_deref(), Some("yellow"));
        assert_eq!(parsed_b64[0].location, "/4/2/1:0");
        assert_eq!(
            parsed_b64[0].timestamp.as_deref(),
            Some("2024-05-01T12:00:00Z")
        );
        assert_eq!(parsed_b64[1].kind, AnnotationKind::Bookmark);
        assert_eq!(parsed_b64[1].text, "Chapter 3");
        assert_eq!(parsed_b64[1].location, "epubcfi(/6/6!/4/2/1:0)");
        assert_eq!(parsed_b64[2].kind, AnnotationKind::Note);
        assert_eq!(parsed_b64[2].note, "Check appendix");
        assert_eq!(parsed_b64[2].location, "epubcfi(/6/8!/4/2/1:0)");

        // 2. Plain JSON object map + JSON lines
        let json_lines = concat!(
            "\u{feff}{\"type\":\"bookmark\",\"title\":\"Line BM\",\"pos\":\"0.25\",\"timestamp\":\"2024-01-02T03:04:05Z\"}\n",
            "{\"type\":\"highlight\",\"highlighted_text\":\"Line HL\",\"style\":{\"which\":\"blue\"},\"start_cfi\":\"/2/4\"}\n",
            "{\"type\":\"bookmark\",\"title\":\"calibre_current_page_bookmark\",\"pos\":\"0.9\"}\n"
        );
        let parsed_jl = parse_calibre_bookmarks(json_lines.as_bytes());
        assert_eq!(parsed_jl.len(), 2);
        assert_eq!(parsed_jl[0].kind, AnnotationKind::Bookmark);
        assert_eq!(parsed_jl[0].text, "Line BM");
        assert_eq!(parsed_jl[0].location, "0.25");
        assert_eq!(parsed_jl[1].kind, AnnotationKind::Highlight);
        assert_eq!(parsed_jl[1].text, "Line HL");
        assert_eq!(parsed_jl[1].color.as_deref(), Some("blue"));

        let map_json = json!({
            "bookmark": [{"title": "Mapped BM", "pos": "0.1"}],
            "highlight": [{"highlighted_text": "Mapped HL", "notes": "N"}],
            "last-read": [{"pos": "0.8"}]
        })
        .to_string();
        let parsed_map = parse_calibre_bookmarks(map_json.as_bytes());
        assert_eq!(parsed_map.len(), 2);

        // 3. Legacy text formats: *|!|?|* (with esc unescaping), *^*, title^spine#pos, spine#pos^title
        let legacy = concat!(
            "\u{feff}",
            "calibre_current_page_bookmark*|!|?|*0*|!|?|*/4/2\n",
            "Escaped BM*|!|?|*2*|!|?|*/4/2[aesc-text-%&*#%(){}ads19-end-escb]\n",
            "Star BM*^*1*^*/2/6/1:0\n",
            "Serialized BM^3#/4/8/1:0\n",
            "4#/6/2[x^[y]^Parsed BM\n",
            "calibre_current_page_bookmark^5#0.4\n",
            "6#0.5^calibre_current_page_bookmark\n"
        );
        let parsed_legacy = parse_calibre_bookmarks(legacy.as_bytes());
        assert_eq!(parsed_legacy.len(), 4);
        assert_eq!(parsed_legacy[0].text, "Escaped BM");
        assert_eq!(parsed_legacy[0].location, "2#/4/2[a^b]");
        assert_eq!(parsed_legacy[1].text, "Star BM");
        assert_eq!(parsed_legacy[1].location, "1#/2/6/1:0");
        assert_eq!(parsed_legacy[2].text, "Serialized BM");
        assert_eq!(parsed_legacy[2].location, "3#/4/8/1:0");
        assert_eq!(parsed_legacy[3].text, "Parsed BM");
        assert_eq!(parsed_legacy[3].location, "4#/6/2[x^[y]");

        // 4. EPUB ZIP extraction (case-insensitive lookup + absent file)
        let dir = tempfile::tempdir().unwrap();
        let with_bm = dir.path().join("with_bm.epub");
        {
            let file = std::fs::File::create(&with_bm).unwrap();
            let mut z = ZipWriter::new(file);
            z.start_file(
                "meta-inf/Calibre_Bookmarks.TXT",
                SimpleFileOptions::default(),
            )
            .unwrap();
            z.write_all(b64_file.as_bytes()).unwrap();
            z.finish().unwrap();
        }
        let extracted = extract_epub_calibre_bookmarks(&with_bm).unwrap();
        assert_eq!(extracted.len(), 3);
        assert_eq!(extracted[0].text, "The spice must flow.");

        let without_bm = dir.path().join("without_bm.epub");
        {
            let file = std::fs::File::create(&without_bm).unwrap();
            let mut z = ZipWriter::new(file);
            z.start_file("META-INF/container.xml", SimpleFileOptions::default())
                .unwrap();
            z.write_all(b"<container/>").unwrap();
            z.finish().unwrap();
        }
        assert!(
            extract_epub_calibre_bookmarks(&without_bm)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn parses_legacy_multilingual_kindle_clippings_and_pairs_notes() {
        // Legacy Kindle 1/2/3 single-pipe Page, Loc. (no duplication) + comma-before-time & UK 24h dates
        let legacy = concat!(
            "Dune (Frank Herbert)\n",
            "- Highlight on Page 12, Loc. 180-185 | Added on Tuesday, March 15, 2011, 08:42:15 PM\n\n",
            "Legacy quote.\n",
            "==========\n",
            "Dune (Frank Herbert)\n",
            "- Note on Page 12, Loc. 182 | Added on Tuesday, 15 March 2011 20:43\n\n",
            "First legacy note.\n",
            "==========\n",
            "Dune (Frank Herbert)\n",
            "- Note on Loc. 185 | Added on 15 March 2011 20:44\n\n",
            "Second legacy note.\n",
            "==========\n",
            "Other Book (Other Author)\n",
            "- Note on Loc. 185 | Added on March 15, 2011, 08:45:00 PM\n\n",
            "Different book note must stay separate.\n",
            "==========\n"
        );
        let parsed = parse_kindle_clippings(legacy);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].kind, AnnotationKind::Highlight);
        assert_eq!(parsed[0].location, "Page 12, Loc. 180-185");
        assert_eq!(parsed[0].timestamp.as_deref(), Some("2011-03-15T20:42:15Z"));
        assert_eq!(parsed[0].note, "First legacy note.\nSecond legacy note.");
        assert_eq!(parsed[1].kind, AnnotationKind::Note);
        assert_eq!(parsed[1].book_title.as_deref(), Some("Other Book"));
        assert_eq!(parsed[1].timestamp.as_deref(), Some("2011-03-15T20:45:00Z"));
        let w3c = to_w3c_json("urn:book:dune", &parsed[..1]).unwrap();
        let w3c_val: Vec<Value> = serde_json::from_str(&w3c).unwrap();
        assert_eq!(w3c_val[0]["created"], "2011-03-15T20:42:15+00:00");

        // Page-only Highlight + Note pair, while adjacent standalone Notes remain separate
        let page_and_notes = concat!(
            "Paper (Author)\n- Your Highlight on page 12 | Added on Monday, April 1, 2026\n\nPDF quote\n==========\n",
            "Paper (Author)\n- Your Note on page 12 | Added on Monday, April 1, 2026\n\nPDF note\n==========\n",
            "Paper (Author)\n- Your Note on Location 50 | Added on Monday, April 1, 2026\n\nNote A\n==========\n",
            "Paper (Author)\n- Your Note on Location 50 | Added on Monday, April 1, 2026\n\nNote B\n==========\n"
        );
        let pn = parse_kindle_clippings(page_and_notes);
        assert_eq!(pn.len(), 3);
        assert_eq!(pn[0].kind, AnnotationKind::Highlight);
        assert_eq!(pn[0].text, "PDF quote");
        assert_eq!(pn[0].note, "PDF note");
        assert_eq!(pn[1].kind, AnnotationKind::Note);
        assert_eq!(pn[1].note, "Note A");
        assert_eq!(pn[2].kind, AnnotationKind::Note);
        assert_eq!(pn[2].note, "Note B");

        assert_eq!(
            parse_kindle_timestamp("Ajouté le mar., 15 avril 2026 10:00:00").as_deref(),
            Some("2026-04-15T10:00:00Z")
        );

        assert_eq!(
            parse_kindle_timestamp("Added on Tuesday, 15 March 2011 20:42").as_deref(),
            Some("2011-03-15T20:42:00Z")
        );
        assert_eq!(
            parse_kindle_timestamp("Added on 15 March 2011 20:42").as_deref(),
            Some("2011-03-15T20:42:00Z")
        );
        assert_eq!(
            parse_kindle_timestamp("Added on Tuesday, March 15, 2011, 8:42 PM").as_deref(),
            Some("2011-03-15T20:42:00Z")
        );

        // Multilingual clippings across DE, FR, ES, IT, PT, JA, ZH, RU
        let multi = concat!(
            "Buch (Autor)\n",
            "- Ihre Markierung auf Seite 12 | bei Position 180-185 | Hinzugefügt am Montag, 1. März 2026 10:00:00\n\n",
            "Deutsches Zitat\n==========\n",
            "Buch (Autor)\n",
            "- Ihre Notiz bei Position 185 | Hinzugefügt am Montag, 1. März 2026 10:01:00\n\n",
            "Deutsche Notiz\n==========\n",
            "Buch (Autor)\n",
            "- Ihr Lesezeichen auf Seite 5 | bei Position 80 | Hinzugefügt am Dienstag, 15. Dezember 2025 20:42\n\n\n==========\n",
            "Livre (Auteur)\n",
            "- Votre surlignement sur la page 4 | emplacement 50-55 | Ajouté le lundi 1er février 2026 à 10:00:00\n\n",
            "Citation française\n==========\n",
            "Libro (Autor)\n",
            "- Tu subrayado en la página 9 | posición 100-105 | Añadido el lunes, 1 de abril de 2026 10:00:00\n\n",
            "Cita española\n==========\n",
            "Libro IT (Autore)\n",
            "- Il tuo segnalibro alla pagina 7 | posizione 70 | Aggiunto in data lunedì 1 agosto 2026 18:30:00\n\n\n==========\n",
            "Livro (Autor)\n",
            "- Seu destaque na página 3 | posição 30-35 | Adicionado: segunda-feira, 1 de março de 2026 10:00:00\n\n",
            "Citação portuguesa\n==========\n",
            "日本語の本 (著者)\n",
            "- 12ページ|位置No. 180-185のハイライト | 作成日: 2026年4月1日水曜日 10:00:00\n\n",
            "日本語の引用\n==========\n",
            "日本語の本 (著者)\n",
            "- 位置No. 185のメモ | 作成日: 2026年4月1日水曜日 10:01:00\n\n",
            "日本語のメモ\n==========\n",
            "中文书 (作者)\n",
            "- 您在第 12 页（位置 #180-185）的标注 | 添加于 2026年4月1日星期三 下午2:15:30\n\n",
            "中文高亮\n==========\n",
            "Книга (Автор)\n",
            "- Ваше выделение на стр. 12 | место 180-185 | Добавлено: понедельник, 1 апреля 2026 г. в 10:00:00\n\n",
            "Русская цитата\n==========\n",
            "Книга (Автор)\n",
            "- Ваша закладка на странице 5 | место 80 | Добавлено: необычный формат даты\n\n\n==========\n"
        );
        let items = parse_kindle_clippings(multi);
        assert_eq!(items.len(), 10);

        // DE paired Highlight+Note + Bookmark
        assert_eq!(items[0].kind, AnnotationKind::Highlight);
        assert_eq!(items[0].text, "Deutsches Zitat");
        assert_eq!(items[0].note, "Deutsche Notiz");
        assert_eq!(items[0].location, "Seite 12, Position 180-185");
        assert_eq!(items[0].timestamp.as_deref(), Some("2026-03-01T10:00:00Z"));
        assert_eq!(items[1].kind, AnnotationKind::Bookmark);
        assert_eq!(items[1].location, "Seite 5, Position 80");
        assert_eq!(items[1].timestamp.as_deref(), Some("2025-12-15T20:42:00Z"));

        // FR
        assert_eq!(items[2].kind, AnnotationKind::Highlight);
        assert_eq!(items[2].location, "page 4, emplacement 50-55");
        assert_eq!(items[2].timestamp.as_deref(), Some("2026-02-01T10:00:00Z"));

        // ES
        assert_eq!(items[3].kind, AnnotationKind::Highlight);
        assert_eq!(items[3].location, "página 9, posición 100-105");
        assert_eq!(items[3].timestamp.as_deref(), Some("2026-04-01T10:00:00Z"));

        // IT Bookmark
        assert_eq!(items[4].kind, AnnotationKind::Bookmark);
        assert_eq!(items[4].location, "pagina 7, posizione 70");
        assert_eq!(items[4].timestamp.as_deref(), Some("2026-08-01T18:30:00Z"));

        // PT
        assert_eq!(items[5].kind, AnnotationKind::Highlight);
        assert_eq!(items[5].location, "página 3, posição 30-35");
        assert_eq!(items[5].timestamp.as_deref(), Some("2026-03-01T10:00:00Z"));

        // JA paired Highlight+Note
        assert_eq!(items[6].kind, AnnotationKind::Highlight);
        assert_eq!(items[6].text, "日本語の引用");
        assert_eq!(items[6].note, "日本語のメモ");
        assert_eq!(items[6].location, "12ページ, 位置No. 180-185");
        assert_eq!(items[6].timestamp.as_deref(), Some("2026-04-01T10:00:00Z"));

        // ZH PM time
        assert_eq!(items[7].kind, AnnotationKind::Highlight);
        assert_eq!(items[7].location, "第 12 页, 位置 #180-185");
        assert_eq!(items[7].timestamp.as_deref(), Some("2026-04-01T14:15:30Z"));

        // RU Highlight + Bookmark with unparseable timestamp preserved
        assert_eq!(items[8].kind, AnnotationKind::Highlight);
        assert_eq!(items[8].location, "стр. 12, место 180-185");
        assert_eq!(items[8].timestamp.as_deref(), Some("2026-04-01T10:00:00Z"));
        assert_eq!(items[9].kind, AnnotationKind::Bookmark);
        assert_eq!(items[9].location, "странице 5, место 80");
        assert_eq!(items[9].timestamp.as_deref(), Some("необычный формат даты"));
    }

    #[test]
    fn parses_pre_2023_koreader_lua_highlights_and_deduplicates_companion_bookmarks() {
        let lua = r#"return {
    ["doc_props"] = {
        ["title"] = "Legacy PDF",
        ["authors"] = "Ada",
    },
    ["highlight"] = {
        [12] = {
            [1] = {
                ["chapter"] = "Chapter 2",
                ["datetime"] = "2021-06-15 09:30:00",
                ["drawer"] = "lighten",
                ["pos0"] = { ["x"] = 10, ["y"] = 20 },
                ["pos1"] = { ["x"] = 200, ["y"] = 40 },
                ["text"] = "Highlighted passage on page 12.",
            },
            [2] = {
                ["drawer"] = "underscore",
                ["pos0"] = { ["x"] = 10, ["y"] = 60 },
                ["text"] = "Datetimeless underline on page 12.",
            },
        },
    },
    ["bookmarks"] = {
        [1] = {
            ["page"] = 45,
        },
        [2] = {
            ["chapter"] = "Chapter 2",
            ["datetime"] = "2021-06-15 09:30:00",
            ["notes"] = "Highlighted passage on page 12.",
            ["page"] = 12,
        },
        [3] = {
            ["chapter"] = "Chapter 2",
            ["datetime"] = "2021-06-15 09:30:00",
            ["notes"] = "Highlighted passage on page 12.",
            ["text"] = "Page 12 Highlighted passage on page 12. @ 2021-06-15 09:30:00",
            ["page"] = 12,
        },
        [4] = {
            ["datetime"] = "2021-06-16 11:00:00",
            ["notes"] = "Distinct manual bookmark",
            ["page"] = 50,
        },
    },
}"#;
        let items = parse_koreader_lua(lua);
        assert_eq!(items.len(), 4, "got: {items:?}");

        assert_eq!(items[0].kind, AnnotationKind::Highlight);
        assert_eq!(items[0].text, "Highlighted passage on page 12.");
        assert_eq!(items[0].location, "Chapter 2 (page:12)");
        assert_eq!(items[0].timestamp.as_deref(), Some("2021-06-15 09:30:00"));

        assert_eq!(items[1].kind, AnnotationKind::Underline);
        assert_eq!(items[1].text, "Datetimeless underline on page 12.");
        assert_eq!(items[1].location, "page:12");
        assert_eq!(items[1].timestamp, None);

        assert_eq!(items[2].kind, AnnotationKind::Bookmark);
        assert_eq!(items[2].text, "page:45");
        assert_eq!(items[2].location, "page:45");
        assert_eq!(items[2].timestamp, None);

        assert_eq!(items[3].kind, AnnotationKind::Bookmark);
        assert_eq!(items[3].text, "Distinct manual bookmark");
        assert_eq!(items[3].note, "");
        assert_eq!(items[3].location, "page:50");
        assert_eq!(items[3].timestamp.as_deref(), Some("2021-06-16 11:00:00"));
    }

    #[test]
    fn calibre_json_location_combines_spine_index_and_spine_name_with_start_cfi() {
        let payload = json!([
            {
                "type": "highlight",
                "highlighted_text": "Chapter one quote",
                "spine_index": 2,
                "spine_name": "ch1.xhtml",
                "start_cfi": "/4/2/1:0"
            },
            {
                "type": "highlight",
                "highlighted_text": "Chapter two quote",
                "spine_name": "ch2.xhtml",
                "start_cfi": "/4/2/1:0"
            },
            {
                "type": "highlight",
                "highlighted_text": "Full epubcfi stays intact",
                "spine_index": 2,
                "start_cfi": "epubcfi(/6/6!/4/2/1:0)"
            },
            {
                "type": "highlight",
                "highlighted_text": "Bang CFI stays intact",
                "spine_index": 2,
                "start_cfi": "/6/8!/4/2/1:0"
            }
        ])
        .to_string();
        let b64 = base64::engine::general_purpose::STANDARD.encode(payload.as_bytes());
        let parsed = parse_calibre_bookmarks(format!("encoding=json+base64:\n{b64}\n").as_bytes());
        assert_eq!(parsed.len(), 4);
        assert_eq!(parsed[0].location, "2#/4/2/1:0");
        assert_eq!(parsed[1].location, "ch2.xhtml#/4/2/1:0");
        assert_eq!(parsed[2].location, "epubcfi(/6/6!/4/2/1:0)");
        assert_eq!(parsed[3].location, "/6/8!/4/2/1:0");
    }

    #[test]
    fn french_tuesday_january_kindle_timestamp_and_pdf_iso_dates() {
        assert_eq!(
            parse_kindle_timestamp("Ajouté le mar., 15 janv. 2026 10:00:00").as_deref(),
            Some("2026-01-15T10:00:00Z")
        );
        // Leading weekday "mar.," with an unrecognized month must not corrupt to March.
        assert_eq!(
            parse_kindle_timestamp("Ajouté le mar., 15 foo 2026 10:00:00").as_deref(),
            Some("mar., 15 foo 2026 10:00:00")
        );
        // English "Mar. 15, 2026" still parses as March.
        assert_eq!(
            parse_kindle_timestamp("Added on Mar. 15, 2026").as_deref(),
            Some("2026-03-15T00:00:00Z")
        );

        // Hyphenated ISO-8601 /M dates must not be corrupted into fake PDF timezone offsets.
        assert_eq!(
            pdf_date_to_iso("2024-05-15T12:30:00Z").as_deref(),
            Some("2024-05-15T12:30:00Z")
        );
        assert_eq!(
            pdf_date_to_iso("2024-05-15T12:30:00+02:00").as_deref(),
            Some("2024-05-15T12:30:00+02:00")
        );
        assert_eq!(
            pdf_date_to_iso("2024-05-15").as_deref(),
            Some("2024-05-15T00:00:00Z")
        );
        assert_eq!(
            pdf_date_to_iso("D:2024-05-15T12:30:00Z").as_deref(),
            Some("2024-05-15T12:30:00Z")
        );
        assert_eq!(
            pdf_date_to_iso("D:20240515123045Z00'00'").as_deref(),
            Some("2024-05-15T12:30:45Z")
        );
        // Malformed PDF timezone suffixes and invalid ISO dates must be rejected.
        assert_eq!(pdf_date_to_iso("D:20240515-05-15"), None);
        assert_eq!(pdf_date_to_iso("D:20240515+99'00'"), None);
        assert_eq!(pdf_date_to_iso("D:20240515garbage"), None);
        assert_eq!(pdf_date_to_iso("2024-13-45T12:30:00Z"), None);
    }
}
