//! Read and edit embedded RTF `\info` metadata, matching calibre 9.20's RTF metadata codec.
use crate::metadata::{BookMetadata, save_edited};
use encoding_rs::Encoding;
use std::{collections::BTreeMap, fs, io::Write, path::Path};

pub(crate) const FIELDS: &[&str] = &["title", "authors", "comments", "tags", "publisher"];

fn get_document_info(src: &[u8]) -> Option<(usize, usize)> {
    let mut i = 0;
    let start = loop {
        if i + 6 > src.len() {
            return None;
        }
        if &src[i..i + 6] == br"{\info" {
            break i;
        }
        if src[i..].starts_with(br"\sect") {
            return None;
        }
        i += 1;
    };
    let mut pos = start;
    let mut depth = 0i32;
    while pos < src.len() {
        let b = src[pos];
        if b == b'\\' {
            pos = (pos + 2).min(src.len());
            continue;
        }
        if b == b'{' {
            depth += 1;
        } else if b == b'}' {
            depth -= 1;
        }
        pos += 1;
        if depth == 0 {
            return Some((start, pos));
        }
    }
    None
}

fn detect_codepage(src: &[u8]) -> Option<&'static Encoding> {
    let head = &src[..src.len().min(512)];
    let needle = br"\ansicpg";
    let idx = head.windows(needle.len()).position(|w| w == needle)?;
    let digits_start = idx + needle.len();
    let digits_end = head[digits_start..]
        .iter()
        .position(|b| !b.is_ascii_digit())
        .map_or(head.len(), |n| digits_start + n);
    let num = std::str::from_utf8(&head[digits_start..digits_end]).ok()?;
    let label = if num == "0" { "windows-1252" } else { num };
    Encoding::for_label(format!("cp{label}").as_bytes())
        .or_else(|| Encoding::for_label(format!("windows-{label}").as_bytes()))
        .or_else(|| Encoding::for_label(label.as_bytes()))
}

fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        if (c as u32) < 128 {
            out.push(c);
        } else {
            out.push_str(&format!("\\u{}?", c as u32));
        }
    }
    out
}

fn decode(raw: &str, codec: Option<&'static Encoding>) -> String {
    let mut step1 = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if codec.is_some()
            && i + 3 < bytes.len()
            && bytes[i] == b'\\'
            && bytes[i + 1] == b'\''
            && bytes[i + 2].is_ascii_hexdigit()
            && bytes[i + 3].is_ascii_hexdigit()
        {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 2..i + 4])
                && let Ok(byte) = u8::from_str_radix(hex, 16)
            {
                let single = [byte];
                let (decoded, _, _) = codec.unwrap().decode(&single);
                step1.push_str(&decoded);
                i += 4;
                continue;
            }
        }
        let ch = raw[i..].chars().next().unwrap();
        step1.push(ch);
        i += ch.len_utf8();
    }
    let mut out = String::with_capacity(step1.len());
    let chars: Vec<char> = step1.chars().collect();
    let mut j = 0;
    while j < chars.len() {
        if chars[j] == '\\' && j + 1 < chars.len() && chars[j + 1] == 'u' {
            let mut k = j + 2;
            while k < chars.len() && chars[k].is_ascii_digit() && k - (j + 2) < 5 {
                k += 1;
            }
            let digits = k - (j + 2);
            if (3..=5).contains(&digits) && k < chars.len() {
                let num_str: String = chars[j + 2..k].iter().collect();
                let ch = num_str
                    .parse::<u32>()
                    .ok()
                    .and_then(char::from_u32)
                    .unwrap_or('?');
                out.push(ch);
                j = k + 1; // skip the fallback placeholder character
                continue;
            }
        }
        out.push(chars[j]);
        j += 1;
    }
    out
}

fn extract_tag<'a>(info: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!("{{\\{name}");
    let start = info.find(&needle)? + needle.len();
    let bytes = info.as_bytes();
    let mut pos = start;
    while pos < bytes.len() {
        if bytes[pos] == b'}' && (pos == start || bytes[pos - 1] != b'\\') {
            return Some(info[start..pos].trim());
        }
        pos += 1;
    }
    None
}

fn replace_or_create(src: &str, name: &str, value: &str) -> String {
    let encoded = encode(value);
    let needle = format!("{{\\{name}");
    if let Some(tag_start) = src.find(&needle) {
        let body_start = tag_start + needle.len();
        let bytes = src.as_bytes();
        let mut pos = body_start;
        while pos < bytes.len() {
            if bytes[pos] == b'}' && (pos == body_start || bytes[pos - 1] != b'\\') {
                let mut out = String::with_capacity(src.len() + encoded.len());
                out.push_str(&src[..tag_start]);
                out.push_str(&format!("{{\\{name} {encoded}}}"));
                out.push_str(&src[pos + 1..]);
                return out;
            }
            pos += 1;
        }
    }
    if let Some(end) = src.rfind('}') {
        let mut out = String::with_capacity(src.len() + name.len() + encoded.len() + 6);
        out.push_str(&src[..end]);
        out.push_str(&format!("{{\\{name} {encoded}}}}}"));
        out.push_str(&src[end + 1..]);
        out
    } else {
        src.to_owned()
    }
}

pub(crate) fn read(path: &Path) -> Result<BookMetadata, String> {
    let raw = fs::read(path).map_err(|e| e.to_string())?;
    if !raw.starts_with(br"{\rtf") {
        return Ok(BookMetadata::default());
    }
    let Some((start, end)) = get_document_info(&raw) else {
        return Ok(BookMetadata::default());
    };
    let info = String::from_utf8_lossy(&raw[start..end]);
    let codec = detect_codepage(&raw);
    let mut meta = BookMetadata::default();
    if let Some(t) = extract_tag(&info, "title") {
        meta.title = decode(t, codec);
    }
    if let Some(a) = extract_tag(&info, "author") {
        let authors: Vec<String> = decode(a, codec)
            .split(',')
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        if !authors.is_empty() {
            meta.authors = authors;
        }
    }
    if let Some(c) = extract_tag(&info, "subject") {
        meta.comments = Some(decode(c, codec));
    }
    if let Some(tags) = extract_tag(&info, "category") {
        meta.tags = decode(tags, codec)
            .split(',')
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
    }
    if let Some(p) = extract_tag(&info, "manager") {
        meta.publisher = Some(decode(p, codec));
    }
    Ok(meta)
}

pub(crate) fn edit(path: &Path, fields: &BTreeMap<String, String>) -> Result<(), String> {
    let raw = fs::read(path).map_err(|e| e.to_string())?;
    if !raw.starts_with(br"{\rtf") {
        return Err("Not a valid RTF document".into());
    }
    let authors_joined = fields.get("authors").map(|s| {
        s.split('&')
            .map(str::trim)
            .filter(|x| !x.is_empty())
            .collect::<Vec<_>>()
            .join(", ")
    });
    let tags_joined = fields.get("tags").map(|s| {
        s.split(',')
            .map(str::trim)
            .filter(|x| !x.is_empty())
            .collect::<Vec<_>>()
            .join(", ")
    });
    let updated = if let Some((start, end)) = get_document_info(&raw) {
        let mut info = std::str::from_utf8(&raw[start..end])
            .map_err(|_| "RTF info block is not ASCII")?
            .to_owned();
        if let Some(v) = fields.get("title") {
            info = replace_or_create(&info, "title", v);
        }
        if let Some(v) = fields.get("comments") {
            info = replace_or_create(&info, "subject", v);
        }
        if let Some(v) = &authors_joined {
            info = replace_or_create(&info, "author", v);
        }
        if let Some(v) = &tags_joined {
            info = replace_or_create(&info, "category", v);
        }
        if let Some(v) = fields.get("publisher") {
            info = replace_or_create(&info, "manager", v);
        }
        let mut out = Vec::with_capacity(raw.len() + info.len());
        out.extend_from_slice(&raw[..start]);
        out.extend_from_slice(info.as_bytes());
        out.extend_from_slice(&raw[end..]);
        out
    } else {
        let mut md = vec![String::from("{\\info")];
        if let Some(v) = fields.get("title").filter(|s| !s.is_empty()) {
            md.push(format!("{{\\title {}}}", encode(v)));
        }
        if let Some(v) = authors_joined.as_deref().filter(|s| !s.is_empty()) {
            md.push(format!("{{\\author {}}}", encode(v)));
        }
        if let Some(v) = fields.get("comments").filter(|s| !s.is_empty()) {
            md.push(format!("{{\\subject {}}}", encode(v)));
        }
        if let Some(v) = fields.get("publisher").filter(|s| !s.is_empty()) {
            md.push(format!("{{\\manager {}}}", encode(v)));
        }
        if let Some(v) = tags_joined.as_deref().filter(|s| !s.is_empty()) {
            md.push(format!("{{\\category {}}}", encode(v)));
        }
        if md.len() > 1 {
            md.push(String::from("}"));
            let split = raw.len().min(6);
            let block = md.concat();
            let mut out = Vec::with_capacity(raw.len() + block.len());
            out.extend_from_slice(&raw[..split]);
            out.extend_from_slice(block.as_bytes());
            out.extend_from_slice(&raw[split..]);
            out
        } else {
            raw
        }
    };
    save_edited(path, |f| f.write_all(&updated).map_err(|e| e.to_string()))
}
