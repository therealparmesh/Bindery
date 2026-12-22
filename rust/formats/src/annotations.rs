//! Format-agnostic annotation extraction, parsing, and export helpers
//! (PDF `/Annots` via `lopdf`, Kindle `My Clippings.txt`, KOReader `.sdr/*.lua`,
//! W3C Web Annotation JSON-LD, and Markdown).

use chrono::{DateTime, NaiveDate, NaiveDateTime};
use lopdf::{Document, Object};
use serde_json::{Map, Value, json};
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
        } else if digits.len() >= 12 && digits.as_bytes()[8..12].iter().all(u8::is_ascii_digit) {
            (&digits[8..10], &digits[10..12], "00", &digits[12..])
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

fn extract_kindle_marker(part: &str, needles: &[&str]) -> Option<String> {
    let cleaned = part.trim().trim_start_matches('-').trim();
    let lower = cleaned.to_ascii_lowercase();
    for needle in needles {
        let mut search_from = 0;
        while let Some(rel) = lower[search_from..].find(needle) {
            let idx = search_from + rel;
            let before_ok = idx == 0 || !cleaned.as_bytes()[idx - 1].is_ascii_alphanumeric();
            let after_idx = idx + needle.len();
            let after_ok =
                after_idx >= cleaned.len() || !cleaned.as_bytes()[after_idx].is_ascii_alphabetic();
            if before_ok && after_ok {
                let slice = cleaned[idx..].trim();
                if !slice.is_empty() {
                    return Some(slice.to_owned());
                }
            }
            search_from = idx + 1;
        }
    }
    None
}

fn parse_kindle_timestamp(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let date_part = if let Some(pos) = lower.find("added on") {
        trimmed[pos + "added on".len()..].trim()
    } else {
        trimmed
    };
    if date_part.is_empty() {
        return None;
    }
    let without_weekday = date_part.split_once(',').and_then(|(head, rest)| {
        let h = head.trim();
        (!h.is_empty() && h.bytes().all(|b| b.is_ascii_alphabetic())).then(|| rest.trim())
    });
    const DATETIME_FORMATS: &[&str] = &[
        "%A, %B %d, %Y %I:%M:%S %p",
        "%A, %B %e, %Y %I:%M:%S %p",
        "%A, %d %B %Y %H:%M:%S",
        "%A, %B %d, %Y, %I:%M %p",
        "%A, %B %d, %Y %I:%M %p",
        "%A, %B %d, %Y %H:%M:%S",
        "%B %d, %Y %I:%M:%S %p",
        "%B %e, %Y %I:%M:%S %p",
        "%B %d, %Y, %I:%M %p",
        "%B %d, %Y %I:%M %p",
        "%B %d, %Y %H:%M:%S",
        "%d %B %Y %H:%M:%S",
        "%d %B %Y %I:%M:%S %p",
        "%Y-%m-%d %H:%M:%S",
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
    Some(date_part.to_owned())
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
        let mut page_part = None;
        let mut loc_part = None;
        for part in &parts {
            if loc_part.is_none()
                && let Some(found) = extract_kindle_marker(part, &["location", "loc."])
            {
                loc_part = Some(found);
            }
            if page_part.is_none()
                && let Some(found) = extract_kindle_marker(part, &["page"])
            {
                page_part = Some(found);
            }
        }
        let location = match (page_part, loc_part) {
            (Some(p), Some(l)) => format!("{p}, {l}"),
            (None, Some(l)) => l,
            (Some(p), None) => p,
            (None, None) => String::new(),
        };
        let timestamp = parts
            .iter()
            .find(|p| p.to_ascii_lowercase().contains("added on"))
            .and_then(|s| parse_kindle_timestamp(s));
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

fn is_koreader_annotation_entry(val: &LuaValue) -> bool {
    val.get("datetime").and_then(LuaValue::as_str).is_some()
        && (val.get("text").and_then(LuaValue::as_str).is_some()
            || val.get("note").and_then(LuaValue::as_str).is_some()
            || val.get("notes").and_then(LuaValue::as_str).is_some()
            || val.get("page").is_some()
            || val.get("pageno").is_some()
            || val.get("pos0").is_some())
}

fn collect_koreader_entries<'a>(val: &'a LuaValue, out: &mut Vec<&'a LuaValue>) {
    if is_koreader_annotation_entry(val) {
        out.push(val);
        return;
    }
    if let Some(entries) = val.as_table() {
        for (_, child) in entries {
            collect_koreader_entries(child, out);
        }
    }
}

fn koreader_entry_page(entry: &LuaValue) -> String {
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
    String::new()
}

/// Parse KOReader `.sdr/metadata.*.lua` highlights, notes, and bookmarks.
pub fn parse_koreader_lua(raw: &str) -> Vec<ExtractedAnnotation> {
    let Some(root) = LuaParser::new(raw).parse_root() else {
        return Vec::new();
    };
    let (book_title, book_author) = lua_doc_props(&root);
    let mut entry_nodes: Vec<(&str, &LuaValue)> = Vec::new();
    let mut found_section = false;
    for section_key in ["annotations", "highlight", "bookmarks"] {
        if let Some(section) = root.get(section_key) {
            found_section = true;
            let mut nodes = Vec::new();
            collect_koreader_entries(section, &mut nodes);
            entry_nodes.extend(nodes.into_iter().map(|n| (section_key, n)));
        }
    }
    if !found_section {
        let mut nodes = Vec::new();
        collect_koreader_entries(&root, &mut nodes);
        entry_nodes.extend(nodes.into_iter().map(|n| ("", n)));
    }

    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (section, entry) in entry_nodes {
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
        let datetime = entry
            .get("datetime")
            .and_then(LuaValue::as_str)
            .map(str::to_owned);
        let page = koreader_entry_page(entry);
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
        assert_eq!(parsed[0].location, "page 12, Location 180-185");
        assert_eq!(parsed[0].timestamp.as_deref(), Some("2026-04-01T10:00:00Z"));
        assert_eq!(parsed[1].kind, AnnotationKind::Note);
        assert_eq!(parsed[1].note, "Litany against fear.");
        assert_eq!(parsed[1].location, "Location 185");
        assert_eq!(parsed[1].timestamp.as_deref(), Some("2026-04-01T10:01:00Z"));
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
}
