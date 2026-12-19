//! Read and edit embedded RTF `\info` metadata, matching calibre 9.20's RTF metadata codec.
use crate::metadata::{BookMetadata, save_edited};
use encoding_rs::Encoding;
use std::{collections::BTreeMap, fs, io::Write, path::Path};

pub(crate) const FIELDS: &[&str] = &["title", "authors", "comments", "tags", "publisher"];

fn get_document_info(src: &[u8]) -> Option<(usize, usize)> {
    let mut escaped = false;
    let mut depth = 0usize;
    let mut i = 0;
    let start = loop {
        if i >= src.len() {
            return None;
        }
        let b = src[i];
        if !escaped
            && depth == 1
            && b == b'\\'
            && src[i..].starts_with(br"\sect")
            && src.get(i + 5).is_none_or(|c| !c.is_ascii_alphabetic())
        {
            return None;
        }
        if b == b'\\' {
            escaped = !escaped;
            i += 1;
            continue;
        }
        if !escaped {
            if b == b'{' {
                if depth == 1
                    && src[i..].starts_with(br"{\info")
                    && src.get(i + 6).is_none_or(|c| !c.is_ascii_alphabetic())
                {
                    break i;
                }
                depth += 1;
            } else if b == b'}' {
                depth = depth.saturating_sub(1);
            }
        }
        escaped = false;
        i += 1;
    };
    let mut pos = start;
    let mut group_escaped = false;
    let mut group_depth = 0usize;
    while pos < src.len() {
        let b = src[pos];
        if b == b'\\' {
            group_escaped = !group_escaped;
        } else {
            if !group_escaped {
                if b == b'{' {
                    group_depth += 1;
                } else if b == b'}' {
                    group_depth -= 1;
                    if group_depth == 0 {
                        return Some((start, pos + 1));
                    }
                }
            }
            group_escaped = false;
        }
        pos += 1;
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
            match num {
                "65001" => return Some(encoding_rs::UTF_8),
                "932" => return Some(encoding_rs::SHIFT_JIS),
                "936" => return Some(encoding_rs::GBK),
                "949" => return Some(encoding_rs::EUC_KR),
                "950" => return Some(encoding_rs::BIG5),
                "1200" => return Some(encoding_rs::UTF_16LE),
                "1201" => return Some(encoding_rs::UTF_16BE),
                _ => {}
            }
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

fn detect_scope_uc(src: &[u8], initial_uc: usize) -> usize {
    let mut uc = initial_uc;
    let mut depth = 0i32;
    let mut i = 0;
    while i < src.len() {
        match src[i] {
            b'{' => {
                depth += 1;
                i += 1;
            }
            b'}' => {
                depth = (depth - 1).max(0);
                i += 1;
            }
            b'\\' => {
                if i + 1 >= src.len() {
                    break;
                }
                if matches!(src[i + 1], b'\\' | b'{' | b'}') {
                    i += 2;
                    continue;
                }
                if depth == 1 && src[i..].starts_with(br"\uc") {
                    let mut k = i + 3;
                    if k < src.len() && src[k] == b'-' {
                        k += 1;
                    }
                    let dstart = k;
                    while k < src.len() && src[k].is_ascii_digit() {
                        k += 1;
                    }
                    if k > dstart
                        && let Ok(s) = std::str::from_utf8(&src[i + 3..k])
                        && let Ok(val) = s.parse::<i32>()
                    {
                        uc = val.max(0) as usize;
                        i = k;
                        continue;
                    }
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    uc
}

fn encode(value: &str, scope_uc: usize) -> String {
    let needs_uc_reset = scope_uc != 1 && value.chars().any(|c| (c as u32) >= 128);
    let mut out = String::with_capacity(value.len() + if needs_uc_reset { 5 } else { 0 });
    if needs_uc_reset {
        out.push_str("\\uc1 ");
    }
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

fn decode(raw: &str, codec: Option<&'static Encoding>, initial_uc: usize) -> String {
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    let mut uc_stack = vec![initial_uc];
    let mut pending_surrogate: Option<u16> = None;
    let flush_surrogate = |pending: &mut Option<u16>, out: &mut String| {
        if pending.take().is_some() {
            out.push('\u{FFFD}');
        }
    };
    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                let cur = *uc_stack.last().unwrap_or(&1);
                uc_stack.push(cur);
                i += 1;
                continue;
            }
            b'}' => {
                if uc_stack.len() > 1 {
                    uc_stack.pop();
                }
                i += 1;
                continue;
            }
            b'\\' if i + 1 < bytes.len() => match bytes[i + 1] {
                b'\\' | b'{' | b'}' => {
                    flush_surrogate(&mut pending_surrogate, &mut out);
                    out.push(bytes[i + 1] as char);
                    i += 2;
                    continue;
                }
                b'\''
                    if codec.is_some()
                        && i + 3 < bytes.len()
                        && bytes[i + 2].is_ascii_hexdigit()
                        && bytes[i + 3].is_ascii_hexdigit() =>
                {
                    flush_surrogate(&mut pending_surrogate, &mut out);
                    let codec = codec.unwrap();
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
                    out.push_str(&decoded);
                    continue;
                }
                b'l' if i + 4 < bytes.len()
                    && &bytes[i + 1..i + 5] == b"line"
                    && bytes.get(i + 5).is_none_or(|b| !b.is_ascii_alphabetic()) =>
                {
                    flush_surrogate(&mut pending_surrogate, &mut out);
                    out.push('\n');
                    i += 5;
                    if i < bytes.len() && bytes[i] == b' ' {
                        i += 1;
                    }
                    continue;
                }
                b'u' if i + 2 < bytes.len() && bytes[i + 2] == b'c' => {
                    let mut k = i + 3;
                    if k < bytes.len() && bytes[k] == b'-' {
                        k += 1;
                    }
                    let digit_start = k;
                    while k < bytes.len() && bytes[k].is_ascii_digit() {
                        k += 1;
                    }
                    if k > digit_start
                        && let Ok(num_str) = std::str::from_utf8(&bytes[i + 3..k])
                        && let Ok(val) = num_str.parse::<i32>()
                    {
                        if let Some(top) = uc_stack.last_mut() {
                            *top = val.max(0) as usize;
                        }
                        i = if k < bytes.len() && bytes[k] == b' ' {
                            k + 1
                        } else {
                            k
                        };
                        continue;
                    }
                }
                b'u' => {
                    let mut k = i + 2;
                    if k < bytes.len() && bytes[k] == b'-' {
                        k += 1;
                    }
                    let digit_start = k;
                    while k < bytes.len() && bytes[k].is_ascii_digit() && k - digit_start < 6 {
                        k += 1;
                    }
                    if k > digit_start
                        && let Ok(num_str) = std::str::from_utf8(&bytes[i + 2..k])
                        && let Ok(val) = num_str.parse::<i32>()
                    {
                        let mut after = if k < bytes.len() && bytes[k] == b' ' {
                            k + 1
                        } else {
                            k
                        };
                        let skip_count = *uc_stack.last().unwrap_or(&1);
                        for _ in 0..skip_count {
                            if after >= bytes.len() || bytes[after] == b'}' {
                                break;
                            }
                            if after + 3 < bytes.len()
                                && bytes[after] == b'\\'
                                && bytes[after + 1] == b'\''
                                && bytes[after + 2].is_ascii_hexdigit()
                                && bytes[after + 3].is_ascii_hexdigit()
                            {
                                after += 4;
                            } else if after + 1 < bytes.len()
                                && bytes[after] == b'\\'
                                && matches!(bytes[after + 1], b'\\' | b'{' | b'}')
                            {
                                after += 2;
                            } else if let Some(ch) = raw[after..].chars().next() {
                                after += ch.len_utf8();
                            } else {
                                break;
                            }
                        }
                        if (-32768..=65535).contains(&val) {
                            let u = val as u16;
                            if (0xD800..=0xDBFF).contains(&u) {
                                flush_surrogate(&mut pending_surrogate, &mut out);
                                pending_surrogate = Some(u);
                            } else if (0xDC00..=0xDFFF).contains(&u)
                                && let Some(hi) = pending_surrogate.take()
                            {
                                let cp = 0x10000
                                    + (((u32::from(hi) - 0xD800) << 10) | (u32::from(u) - 0xDC00));
                                out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                            } else {
                                flush_surrogate(&mut pending_surrogate, &mut out);
                                out.push(char::from_u32(u32::from(u)).unwrap_or('?'));
                            }
                            i = after;
                            continue;
                        } else if val > 65535
                            && let Some(ch) = char::from_u32(val as u32)
                        {
                            flush_surrogate(&mut pending_surrogate, &mut out);
                            out.push(ch);
                            i = after;
                            continue;
                        }
                    }
                }
                _ => {}
            },
            _ => {}
        }
        let Some(ch) = raw[i..].chars().next() else {
            break;
        };
        flush_surrogate(&mut pending_surrogate, &mut out);
        out.push(ch);
        i += ch.len_utf8();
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
    let mut escaped = false;
    let mut depth = 0usize;
    let mut i = 0;
    while i < info.len() {
        let b = info[i];
        if b == b'\\' {
            escaped = !escaped;
            i += 1;
            continue;
        }
        if !escaped {
            if b == b'{' {
                if depth == 1
                    && info[i..].starts_with(&needle)
                    && info
                        .get(i + needle.len())
                        .is_none_or(|c| !c.is_ascii_alphabetic())
                {
                    let body_start = i + needle.len();
                    let mut pos = body_start;
                    let mut tag_escaped = false;
                    let mut tag_depth = 0usize;
                    while pos < info.len() {
                        let tb = info[pos];
                        if tb == b'\\' {
                            tag_escaped = !tag_escaped;
                        } else {
                            if !tag_escaped {
                                if tb == b'{' {
                                    tag_depth += 1;
                                } else if tb == b'}' {
                                    if tag_depth == 0 {
                                        return Some((i, body_start, pos));
                                    }
                                    tag_depth -= 1;
                                }
                            }
                            tag_escaped = false;
                        }
                        pos += 1;
                    }
                    return None;
                }
                depth += 1;
            } else if b == b'}' {
                depth = depth.saturating_sub(1);
            }
        }
        escaped = false;
        i += 1;
    }
    None
}

fn extract_tag_bytes<'a>(info: &'a [u8], name: &[u8]) -> Option<(usize, &'a [u8])> {
    let (tag_start, body_start, close_pos) = find_tag_bytes(info, name)?;
    Some((tag_start, &info[body_start..close_pos]))
}

fn decode_tag(raw: &[u8], codec: Option<&'static Encoding>, initial_uc: usize) -> String {
    let text = match std::str::from_utf8(raw) {
        Ok(s) => std::borrow::Cow::Borrowed(s),
        Err(_) => match codec {
            Some(c) => c.decode(raw).0,
            None => String::from_utf8_lossy(raw),
        },
    };
    decode(text.trim(), codec, initial_uc)
}

fn replace_or_create_bytes(src: &[u8], name: &[u8], value: &str, header_uc: usize) -> Vec<u8> {
    if let Some((tag_start, _, close_pos)) = find_tag_bytes(src, name) {
        let scope_uc = detect_scope_uc(&src[..tag_start], header_uc);
        let encoded = encode(value, scope_uc);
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
        let scope_uc = detect_scope_uc(&src[..end], header_uc);
        let encoded = encode(value, scope_uc);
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
    let header_uc = detect_scope_uc(&raw[..start], 1);
    let mut meta = BookMetadata::default();
    if let Some((pos, t)) = extract_tag_bytes(info, b"title") {
        meta.title = decode_tag(t, codec, detect_scope_uc(&info[..pos], header_uc));
    }
    if let Some((pos, a)) = extract_tag_bytes(info, b"author") {
        let authors: Vec<String> = decode_tag(a, codec, detect_scope_uc(&info[..pos], header_uc))
            .split(',')
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        if !authors.is_empty() {
            meta.authors = authors;
        }
    }
    if let Some((pos, c)) = extract_tag_bytes(info, b"subject") {
        let decoded = decode_tag(c, codec, detect_scope_uc(&info[..pos], header_uc));
        if !decoded.trim().is_empty() {
            meta.comments = Some(decoded);
        }
    }
    // Only accept explicitly typed metadata keywords. Numbers in body text
    // and subject lines can refer to other editions or entirely different books.
    if let Some((pos, raw)) = extract_tag_bytes(info, b"keywords") {
        let keywords = decode_tag(raw, codec, detect_scope_uc(&info[..pos], header_uc));
        for kind in ["isbn", "asin"] {
            let mut values = keywords
                .split([',', ';'])
                .filter_map(|tag| tag.split_once(':'))
                .filter(|(key, _)| key.trim().eq_ignore_ascii_case(kind))
                .map(|(_, value)| value.trim())
                .filter(|value| !value.is_empty());
            if let Some(first) = values.next()
                && values.all(|v| v == first)
            {
                meta.identifiers.insert(kind.into(), first.into());
            }
        }
    }
    if let Some((pos, tags)) = extract_tag_bytes(info, b"category") {
        meta.tags = decode_tag(tags, codec, detect_scope_uc(&info[..pos], header_uc))
            .split(',')
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
    }
    if let Some((pos, p)) = extract_tag_bytes(info, b"manager") {
        let decoded = decode_tag(p, codec, detect_scope_uc(&info[..pos], header_uc));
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
        let header_uc = detect_scope_uc(&raw[..start], 1);
        let mut info = raw[start..end].to_vec();
        if let Some(v) = fields.get("title") {
            info = replace_or_create_bytes(&info, b"title", v, header_uc);
        }
        if let Some(v) = fields.get("comments") {
            info = replace_or_create_bytes(&info, b"subject", v, header_uc);
        }
        if let Some(v) = &authors_joined {
            info = replace_or_create_bytes(&info, b"author", v, header_uc);
        }
        if let Some(v) = &tags_joined {
            info = replace_or_create_bytes(&info, b"category", v, header_uc);
        }
        if let Some(v) = fields.get("publisher") {
            info = replace_or_create_bytes(&info, b"manager", v, header_uc);
        }
        let mut out = Vec::with_capacity(raw.len() + info.len());
        out.extend_from_slice(&raw[..start]);
        out.extend_from_slice(&info);
        out.extend_from_slice(&raw[end..]);
        out
    } else {
        let split = find_info_insert_offset(&raw);
        let header_uc = detect_scope_uc(&raw[..split], 1);
        let mut md = vec![String::from("{\\info")];
        if let Some(v) = fields.get("title").filter(|s| !s.is_empty()) {
            md.push(format!("{{\\title {}}}", encode(v, header_uc)));
        }
        if let Some(v) = authors_joined.as_deref().filter(|s| !s.is_empty()) {
            md.push(format!("{{\\author {}}}", encode(v, header_uc)));
        }
        if let Some(v) = fields.get("comments").filter(|s| !s.is_empty()) {
            md.push(format!("{{\\subject {}}}", encode(v, header_uc)));
        }
        if let Some(v) = fields.get("publisher").filter(|s| !s.is_empty()) {
            md.push(format!("{{\\manager {}}}", encode(v, header_uc)));
        }
        if let Some(v) = tags_joined.as_deref().filter(|s| !s.is_empty()) {
            md.push(format!("{{\\category {}}}", encode(v, header_uc)));
        }
        if md.len() > 1 {
            md.push(String::from("}"));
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

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_braces_balanced(src: &[u8]) {
        let mut escaped = false;
        let mut depth = 0i32;
        for &b in src {
            if b == b'\\' {
                escaped = !escaped;
                continue;
            }
            if !escaped {
                if b == b'{' {
                    depth += 1;
                } else if b == b'}' {
                    depth -= 1;
                    assert!(depth >= 0, "unbalanced closing brace in RTF");
                }
            }
            escaped = false;
        }
        assert_eq!(depth, 0, "unbalanced braces in RTF");
    }

    #[test]
    fn escaped_tag_in_earlier_info_field_is_ignored_on_read_and_edit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("escaped.rtf");
        let rtf = br"{\rtf1\ansi{\info{\subject A \{\title B\}}{\title Real}}Body}";
        fs::write(&path, rtf).unwrap();

        let meta = read(&path).unwrap();
        assert_eq!(meta.title, "Real");
        assert_eq!(meta.comments.as_deref(), Some("A {\\title B}"));

        let mut fields = BTreeMap::new();
        fields.insert("title".into(), "Updated".into());
        edit(&path, &fields).unwrap();

        let raw = fs::read(&path).unwrap();
        assert_braces_balanced(&raw);
        let after = read(&path).unwrap();
        assert_eq!(after.title, "Updated");
        assert_eq!(after.comments.as_deref(), Some("A {\\title B}"));
    }

    #[test]
    fn nested_groups_inside_info_do_not_shadow_direct_children() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested.rtf");
        let rtf = br"{\rtf1\ansi{\info{\*\userprops {\title Fake}}{\title Real}}Body}";
        fs::write(&path, rtf).unwrap();

        let meta = read(&path).unwrap();
        assert_eq!(meta.title, "Real");

        let mut fields = BTreeMap::new();
        fields.insert("title".into(), "Edited".into());
        edit(&path, &fields).unwrap();

        let raw = fs::read(&path).unwrap();
        assert_braces_balanced(&raw);
        assert!(
            std::str::from_utf8(&raw)
                .unwrap()
                .contains(r"{\*\userprops {\title Fake}}"),
            "nested userprops group must remain intact"
        );
        let after = read(&path).unwrap();
        assert_eq!(after.title, "Edited");
    }

    #[test]
    fn document_info_ignores_escaped_or_nested_info_and_nested_sect() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("header.rtf");
        let rtf = br"{\rtf1\ansi{\*\ignore \sect {\info{\title Nested}}} \{\info{\title Escaped}\} {\info{\title Real}}\sect Body}";
        fs::write(&path, rtf).unwrap();

        let meta = read(&path).unwrap();
        assert_eq!(meta.title, "Real");

        // Top-level \sect before \info still aborts info detection.
        let after_sect = br"{\rtf1\ansi\sect {\info{\title Late}}}";
        assert!(get_document_info(after_sect).is_none());
    }
}
