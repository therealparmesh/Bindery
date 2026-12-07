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
        if &src[i..i + 6] == br"{\info" && src.get(i + 6).is_none_or(|b| !b.is_ascii_alphabetic()) {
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
    if let Some(idx) = head.windows(needle.len()).position(|w| w == needle) {
        let digits_start = idx + needle.len();
        let digits_end = head[digits_start..]
            .iter()
            .position(|b| !b.is_ascii_digit())
            .map_or(head.len(), |n| digits_start + n);
        if let Ok(num) = std::str::from_utf8(&head[digits_start..digits_end]) {
            let label = if num == "0" { "windows-1252" } else { num };
            if let Some(enc) = Encoding::for_label(format!("cp{label}").as_bytes())
                .or_else(|| Encoding::for_label(format!("windows-{label}").as_bytes()))
                .or_else(|| Encoding::for_label(label.as_bytes()))
            {
                return Some(enc);
            }
        }
    }
    let ansi = br"\ansi";
    if head.windows(ansi.len()).enumerate().any(|(pos, w)| {
        w == ansi
            && head
                .get(pos + ansi.len())
                .is_none_or(|b| !b.is_ascii_alphabetic())
    }) {
        return Some(encoding_rs::WINDOWS_1252);
    }
    None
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
                    out.push_str(&format!("\\u{u}?"));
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
                'l' if j + 4 < chars.len()
                    && chars[j + 1..j + 5] == ['l', 'i', 'n', 'e']
                    && chars.get(j + 5).is_none_or(|c| !c.is_ascii_alphabetic()) =>
                {
                    flush_surrogate(&mut pending_surrogate, &mut out);
                    out.push('\n');
                    j += 5;
                    if j < chars.len() && chars[j] == ' ' {
                        j += 1;
                    }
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
                            // Skip the replacement glyph (`\'xx` if undecoded, else 1 char).
                            let after = if next + 3 < chars.len()
                                && chars[next] == '\\'
                                && chars[next + 1] == '\''
                                && chars[next + 2].is_ascii_hexdigit()
                                && chars[next + 3].is_ascii_hexdigit()
                            {
                                next + 4
                            } else if next < chars.len() {
                                next + 1
                            } else {
                                next
                            };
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

fn find_tag_bytes(info: &[u8], name: &[u8]) -> Option<(usize, usize, usize)> {
    let mut needle = Vec::with_capacity(name.len() + 2);
    needle.extend_from_slice(br"{\");
    needle.extend_from_slice(name);
    if info.len() < needle.len() {
        return None;
    }
    let mut i = 0;
    while i + needle.len() <= info.len() {
        if &info[i..i + needle.len()] == needle.as_slice() {
            let body_start = i + needle.len();
            if body_start < info.len() && info[body_start].is_ascii_alphabetic() {
                i += 1;
                continue;
            }
            let mut pos = body_start;
            let mut escaped = false;
            let mut depth = 0usize;
            while pos < info.len() {
                let b = info[pos];
                if b == b'\\' {
                    escaped = !escaped;
                } else {
                    if !escaped {
                        if b == b'{' {
                            depth += 1;
                        } else if b == b'}' {
                            if depth == 0 {
                                return Some((i, body_start, pos));
                            }
                            depth -= 1;
                        }
                    }
                    escaped = false;
                }
                pos += 1;
            }
            return None;
        }
        i += 1;
    }
    None
}

fn extract_tag_bytes<'a>(info: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    let (_, body_start, close_pos) = find_tag_bytes(info, name)?;
    Some(&info[body_start..close_pos])
}

fn decode_tag(raw: &[u8], codec: Option<&'static Encoding>) -> String {
    let text = match std::str::from_utf8(raw) {
        Ok(s) => std::borrow::Cow::Borrowed(s),
        Err(_) => match codec {
            Some(c) => c.decode(raw).0,
            None => String::from_utf8_lossy(raw),
        },
    };
    decode(text.trim(), codec)
}

fn replace_or_create_bytes(src: &[u8], name: &[u8], value: &str) -> Vec<u8> {
    let encoded = encode(value);
    if let Some((tag_start, _, close_pos)) = find_tag_bytes(src, name) {
        let mut out = Vec::with_capacity(src.len() + encoded.len() + 4);
        out.extend_from_slice(&src[..tag_start]);
        out.extend_from_slice(br"{\");
        out.extend_from_slice(name);
        out.push(b' ');
        out.extend_from_slice(encoded.as_bytes());
        out.push(b'}');
        out.extend_from_slice(&src[close_pos + 1..]);
        return out;
    }
    if let Some(end) = src.iter().rposition(|&b| b == b'}') {
        let mut out = Vec::with_capacity(src.len() + name.len() + encoded.len() + 6);
        out.extend_from_slice(&src[..end]);
        out.extend_from_slice(br"{\");
        out.extend_from_slice(name);
        out.push(b' ');
        out.extend_from_slice(encoded.as_bytes());
        out.extend_from_slice(b"}}");
        out.extend_from_slice(&src[end + 1..]);
        out
    } else {
        src.to_vec()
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
    let info = &raw[start..end];
    let codec = detect_codepage(&raw);
    let mut meta = BookMetadata::default();
    if let Some(t) = extract_tag_bytes(info, b"title") {
        meta.title = decode_tag(t, codec);
    }
    if let Some(a) = extract_tag_bytes(info, b"author") {
        let authors: Vec<String> = decode_tag(a, codec)
            .split(',')
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        if !authors.is_empty() {
            meta.authors = authors;
        }
    }
    if let Some(c) = extract_tag_bytes(info, b"subject") {
        let decoded = decode_tag(c, codec);
        if !decoded.trim().is_empty() {
            meta.comments = Some(decoded);
        }
    }
    if let Some(tags) = extract_tag_bytes(info, b"category") {
        meta.tags = decode_tag(tags, codec)
            .split(',')
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
    }
    if let Some(p) = extract_tag_bytes(info, b"manager") {
        let decoded = decode_tag(p, codec);
        if !decoded.trim().is_empty() {
            meta.publisher = Some(decoded);
        }
    }
    Ok(meta)
}

pub(crate) fn edit(path: &Path, fields: &BTreeMap<String, String>) -> Result<(), String> {
    if let Some(k) = fields.keys().find(|k| !FIELDS.contains(&k.as_str())) {
        return Err(format!("RTF cannot write {k}"));
    }
    if fields.is_empty() {
        return Ok(());
    }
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
        let mut info = raw[start..end].to_vec();
        if let Some(v) = fields.get("title") {
            info = replace_or_create_bytes(&info, b"title", v);
        }
        if let Some(v) = fields.get("comments") {
            info = replace_or_create_bytes(&info, b"subject", v);
        }
        if let Some(v) = &authors_joined {
            info = replace_or_create_bytes(&info, b"author", v);
        }
        if let Some(v) = &tags_joined {
            info = replace_or_create_bytes(&info, b"category", v);
        }
        if let Some(v) = fields.get("publisher") {
            info = replace_or_create_bytes(&info, b"manager", v);
        }
        let mut out = Vec::with_capacity(raw.len() + info.len());
        out.extend_from_slice(&raw[..start]);
        out.extend_from_slice(&info);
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
