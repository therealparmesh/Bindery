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
        match c {
            '\\' => out.push_str("\\\\"),
            '{' => out.push_str("\\{"),
            '}' => out.push_str("\\}"),
            '\n' => out.push_str("\\line "),
            '\r' => {}
            _ if (c as u32) < 128 => out.push(c),
            _ => {
                let mut units = [0u16; 2];
                for u in c.encode_utf16(&mut units) {
                    let signed = *u as i16;
                    out.push_str(&format!("\\u{signed}?"));
                }
            }
        }
    }
    out
}

fn decode(raw: &str, codec: Option<&'static Encoding>) -> String {
    let mut step1 = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(codec) = codec
            && i + 3 < bytes.len()
            && bytes[i] == b'\\'
            && bytes[i + 1] == b'\''
            && bytes[i + 2].is_ascii_hexdigit()
            && bytes[i + 3].is_ascii_hexdigit()
        {
            // Collect consecutive \'xx bytes so multi-byte codepages (Shift-JIS, GBK, UTF-8) decode intact.
            let mut run = Vec::new();
            while i + 3 < bytes.len()
                && bytes[i] == b'\\'
                && bytes[i + 1] == b'\''
                && bytes[i + 2].is_ascii_hexdigit()
                && bytes[i + 3].is_ascii_hexdigit()
                && let Ok(hex) = std::str::from_utf8(&bytes[i + 2..i + 4])
                && let Ok(byte) = u8::from_str_radix(hex, 16)
            {
                run.push(byte);
                i += 4;
            }
            let (decoded, _, _) = codec.decode(&run);
            step1.push_str(&decoded);
            continue;
        }
        let Some(ch) = raw[i..].chars().next() else {
            break;
        };
        step1.push(ch);
        i += ch.len_utf8();
    }
    let mut out = String::with_capacity(step1.len());
    let chars: Vec<char> = step1.chars().collect();
    let mut j = 0;
    let mut pending_surrogate: Option<u16> = None;
    let flush_surrogate = |pending: &mut Option<u16>, out: &mut String| {
        if pending.take().is_some() {
            out.push('\u{FFFD}');
        }
    };
    while j < chars.len() {
        if chars[j] == '\\' && j + 1 < chars.len() {
            match chars[j + 1] {
                '\\' | '{' | '}' => {
                    flush_surrogate(&mut pending_surrogate, &mut out);
                    out.push(chars[j + 1]);
                    j += 2;
                    continue;
                }
                'u' => {
                    let mut k = j + 2;
                    if k < chars.len() && chars[k] == '-' {
                        k += 1;
                    }
                    let digit_start = k;
                    while k < chars.len() && chars[k].is_ascii_digit() && k - digit_start < 6 {
                        k += 1;
                    }
                    if k > digit_start {
                        let num_str: String = chars[j + 2..k].iter().collect();
                        if let Ok(val) = num_str.parse::<i32>() {
                            let next = if k < chars.len() && chars[k] == ' ' {
                                k + 1
                            } else {
                                k
                            };
                            // Skip the 1-char replacement glyph (`?` or `\'xx`-decoded char).
                            let after = if next < chars.len() { next + 1 } else { next };
                            if (-32768..=65535).contains(&val) {
                                let u = val as u16;
                                if (0xD800..=0xDBFF).contains(&u) {
                                    flush_surrogate(&mut pending_surrogate, &mut out);
                                    pending_surrogate = Some(u);
                                } else if (0xDC00..=0xDFFF).contains(&u)
                                    && let Some(hi) = pending_surrogate.take()
                                {
                                    let cp = 0x10000
                                        + (((u32::from(hi) - 0xD800) << 10)
                                            | (u32::from(u) - 0xDC00));
                                    out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                                } else {
                                    flush_surrogate(&mut pending_surrogate, &mut out);
                                    out.push(char::from_u32(u32::from(u)).unwrap_or('?'));
                                }
                                j = after;
                                continue;
                            } else if val > 65535
                                && let Some(ch) = char::from_u32(val as u32)
                            {
                                flush_surrogate(&mut pending_surrogate, &mut out);
                                out.push(ch);
                                j = after;
                                continue;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        flush_surrogate(&mut pending_surrogate, &mut out);
        out.push(chars[j]);
        j += 1;
    }
    flush_surrogate(&mut pending_surrogate, &mut out);
    out
}

fn find_info_insert_offset(raw: &[u8]) -> usize {
    // Advance past `{\rtf[N]` and immediate header control words (`\ansi`, `\ansicpgN`, `\deffN`, etc.)
    let mut pos = 5.min(raw.len()); // past "{\rtf"
    while pos < raw.len() && raw[pos].is_ascii_digit() {
        pos += 1;
    }
    loop {
        while pos < raw.len() && raw[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos >= raw.len() || raw[pos] != b'\\' {
            break;
        }
        let start = pos + 1;
        let mut end = start;
        while end < raw.len() && raw[end].is_ascii_alphabetic() {
            end += 1;
        }
        let word = &raw[start..end];
        if !matches!(
            word,
            b"ansi" | b"mac" | b"pc" | b"pca" | b"ansicpg" | b"deff" | b"deflang" | b"uc"
        ) {
            break;
        }
        pos = end;
        if pos < raw.len() && raw[pos] == b'-' {
            pos += 1;
        }
        while pos < raw.len() && raw[pos].is_ascii_digit() {
            pos += 1;
        }
        if pos < raw.len() && raw[pos] == b' ' {
            pos += 1;
        }
    }
    pos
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
    let authors_joined = fields
        .get("authors")
        .map(|s| crate::edit::split_authors(s).join(", "));
    let tags_joined = fields.get("tags").map(|s| {
        s.split(',')
            .map(str::trim)
            .filter(|x| !x.is_empty())
            .collect::<Vec<_>>()
            .join(", ")
    });
    let updated = if let Some((start, end)) = get_document_info(&raw) {
        let mut info = String::from_utf8_lossy(&raw[start..end]).into_owned();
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
            let split = find_info_insert_offset(&raw);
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
