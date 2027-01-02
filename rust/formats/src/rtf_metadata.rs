//! Read and edit embedded RTF `\info` metadata, matching calibre 9.21's RTF metadata codec.
use crate::metadata::{BookMetadata, save_edited, split_comma_tags};
use encoding_rs::Encoding;
use std::{collections::BTreeMap, fs, io::Write, path::Path};

pub(crate) const FIELDS: &[&str] = &["title", "authors", "comments", "tags", "publisher"];

const CP437_HIGH: [char; 128] = [
    '\u{00C7}', '\u{00FC}', '\u{00E9}', '\u{00E2}', '\u{00E4}', '\u{00E0}', '\u{00E5}', '\u{00E7}',
    '\u{00EA}', '\u{00EB}', '\u{00E8}', '\u{00EF}', '\u{00EE}', '\u{00EC}', '\u{00C4}', '\u{00C5}',
    '\u{00C9}', '\u{00E6}', '\u{00C6}', '\u{00F4}', '\u{00F6}', '\u{00F2}', '\u{00FB}', '\u{00F9}',
    '\u{00FF}', '\u{00D6}', '\u{00DC}', '\u{00A2}', '\u{00A3}', '\u{00A5}', '\u{20A7}', '\u{0192}',
    '\u{00E1}', '\u{00ED}', '\u{00F3}', '\u{00FA}', '\u{00F1}', '\u{00D1}', '\u{00AA}', '\u{00BA}',
    '\u{00BF}', '\u{2310}', '\u{00AC}', '\u{00BD}', '\u{00BC}', '\u{00A1}', '\u{00AB}', '\u{00BB}',
    '\u{2591}', '\u{2592}', '\u{2593}', '\u{2502}', '\u{2524}', '\u{2561}', '\u{2562}', '\u{2556}',
    '\u{2555}', '\u{2563}', '\u{2551}', '\u{2557}', '\u{255D}', '\u{255C}', '\u{255B}', '\u{2510}',
    '\u{2514}', '\u{2534}', '\u{252C}', '\u{251C}', '\u{2500}', '\u{253C}', '\u{255E}', '\u{255F}',
    '\u{255A}', '\u{2554}', '\u{2569}', '\u{2566}', '\u{2560}', '\u{2550}', '\u{256C}', '\u{2567}',
    '\u{2568}', '\u{2564}', '\u{2565}', '\u{2559}', '\u{2558}', '\u{2552}', '\u{2553}', '\u{256B}',
    '\u{256A}', '\u{2518}', '\u{250C}', '\u{2588}', '\u{2584}', '\u{258C}', '\u{2590}', '\u{2580}',
    '\u{03B1}', '\u{00DF}', '\u{0393}', '\u{03C0}', '\u{03A3}', '\u{03C3}', '\u{00B5}', '\u{03C4}',
    '\u{03A6}', '\u{0398}', '\u{03A9}', '\u{03B4}', '\u{221E}', '\u{03C6}', '\u{03B5}', '\u{2229}',
    '\u{2261}', '\u{00B1}', '\u{2265}', '\u{2264}', '\u{2320}', '\u{2321}', '\u{00F7}', '\u{2248}',
    '\u{00B0}', '\u{2219}', '\u{00B7}', '\u{221A}', '\u{207F}', '\u{00B2}', '\u{25A0}', '\u{00A0}',
];

const CP850_HIGH: [char; 128] = [
    '\u{00C7}', '\u{00FC}', '\u{00E9}', '\u{00E2}', '\u{00E4}', '\u{00E0}', '\u{00E5}', '\u{00E7}',
    '\u{00EA}', '\u{00EB}', '\u{00E8}', '\u{00EF}', '\u{00EE}', '\u{00EC}', '\u{00C4}', '\u{00C5}',
    '\u{00C9}', '\u{00E6}', '\u{00C6}', '\u{00F4}', '\u{00F6}', '\u{00F2}', '\u{00FB}', '\u{00F9}',
    '\u{00FF}', '\u{00D6}', '\u{00DC}', '\u{00F8}', '\u{00A3}', '\u{00D8}', '\u{00D7}', '\u{0192}',
    '\u{00E1}', '\u{00ED}', '\u{00F3}', '\u{00FA}', '\u{00F1}', '\u{00D1}', '\u{00AA}', '\u{00BA}',
    '\u{00BF}', '\u{00AE}', '\u{00AC}', '\u{00BD}', '\u{00BC}', '\u{00A1}', '\u{00AB}', '\u{00BB}',
    '\u{2591}', '\u{2592}', '\u{2593}', '\u{2502}', '\u{2524}', '\u{00C1}', '\u{00C2}', '\u{00C0}',
    '\u{00A9}', '\u{2563}', '\u{2551}', '\u{2557}', '\u{255D}', '\u{00A2}', '\u{00A5}', '\u{2510}',
    '\u{2514}', '\u{2534}', '\u{252C}', '\u{251C}', '\u{2500}', '\u{253C}', '\u{00E3}', '\u{00C3}',
    '\u{255A}', '\u{2554}', '\u{2569}', '\u{2566}', '\u{2560}', '\u{2550}', '\u{256C}', '\u{00A4}',
    '\u{00F0}', '\u{00D0}', '\u{00CA}', '\u{00CB}', '\u{00C8}', '\u{0131}', '\u{00CD}', '\u{00CE}',
    '\u{00CF}', '\u{2518}', '\u{250C}', '\u{2588}', '\u{2584}', '\u{00A6}', '\u{00CC}', '\u{2580}',
    '\u{00D3}', '\u{00DF}', '\u{00D4}', '\u{00D2}', '\u{00F5}', '\u{00D5}', '\u{00B5}', '\u{00FE}',
    '\u{00DE}', '\u{00DA}', '\u{00DB}', '\u{00D9}', '\u{00FD}', '\u{00DD}', '\u{00AF}', '\u{00B4}',
    '\u{00AD}', '\u{00B1}', '\u{2017}', '\u{00BE}', '\u{00B6}', '\u{00A7}', '\u{00F7}', '\u{00B8}',
    '\u{00B0}', '\u{00A8}', '\u{00B7}', '\u{00B9}', '\u{00B3}', '\u{00B2}', '\u{25A0}', '\u{00A0}',
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum RtfCodec {
    Encoding(&'static Encoding),
    Cp437,
    Cp850,
}

impl RtfCodec {
    fn is_dbcs_lead(self, byte: u8) -> bool {
        let Self::Encoding(codec) = self else {
            return false;
        };
        if codec == encoding_rs::SHIFT_JIS {
            matches!(byte, 0x81..=0x9F | 0xE0..=0xFC)
        } else if codec == encoding_rs::GBK
            || codec == encoding_rs::BIG5
            || codec == encoding_rs::EUC_KR
        {
            matches!(byte, 0x81..=0xFE)
        } else {
            false
        }
    }

    fn is_utf8(self) -> bool {
        matches!(self, Self::Encoding(enc) if enc == encoding_rs::UTF_8)
    }

    fn decode(self, bytes: &[u8]) -> String {
        match self {
            Self::Encoding(enc) if enc == encoding_rs::UTF_8 => {
                String::from_utf8_lossy(bytes).into_owned()
            }
            Self::Encoding(enc) => enc.decode(bytes).0.into_owned(),
            Self::Cp437 => decode_table(bytes, &CP437_HIGH),
            Self::Cp850 => decode_table(bytes, &CP850_HIGH),
        }
    }
}

fn decode_table(bytes: &[u8], high: &[char; 128]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if b < 0x80 {
            out.push(b as char);
        } else {
            out.push(high[usize::from(b - 0x80)]);
        }
    }
    out
}

// Positions of unescaped braces and controls, with the nesting depth before each.
// Binary data and DBCS trail bytes can contain `{`, `}`, or `\`, including entire fake metadata groups.
fn structure<'a>(src: &'a [u8], codec: RtfCodec) -> impl Iterator<Item = (usize, usize)> + 'a {
    let mut i = 0;
    let mut depth = 0usize;
    std::iter::from_fn(move || {
        while i < src.len() {
            let pos = i;
            let before = depth;
            i += 1;
            if codec.is_dbcs_lead(src[pos]) && i < src.len() {
                i += 1;
                continue;
            }
            match src[pos] {
                b'{' => depth += 1,
                b'}' => depth = depth.saturating_sub(1),
                b'\\' if matches!(src.get(i), Some(b'\\' | b'{' | b'}')) => {
                    i += 1;
                    continue;
                }
                b'\\'
                    if src[i..].starts_with(b"bin")
                        && src.get(i + 3).is_some_and(u8::is_ascii_digit) =>
                {
                    i += 3;
                    let mut count = 0usize;
                    while let Some(&digit) = src.get(i).filter(|b| b.is_ascii_digit()) {
                        count = count
                            .saturating_mul(10)
                            .saturating_add(usize::from(digit - b'0'));
                        i += 1;
                    }
                    i += usize::from(src.get(i) == Some(&b' '));
                    i = i.saturating_add(count);
                    continue;
                }
                b'\\' => {}
                _ => continue,
            }
            return Some((pos, before));
        }
        None
    })
}

fn get_document_info(src: &[u8], codec: RtfCodec) -> Option<(usize, usize)> {
    let (start, _, close) = find_top_tag_bytes(src, b"info", codec)?;
    Some((start, close? + 1))
}

fn get_document_info_for_read(src: &[u8], codec: RtfCodec) -> Option<(usize, usize)> {
    let (start, _, close) = find_top_tag_bytes(src, b"info", codec)?;
    Some((start, close.map_or(src.len(), |c| c + 1)))
}

fn parse_ansicpg_at(slice: &[u8], pos: usize) -> Option<RtfCodec> {
    let tail = slice.get(pos..)?;
    let rest = tail.strip_prefix(br"\ansicpg")?;
    let digits_end = rest
        .iter()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(rest.len());
    let num = std::str::from_utf8(&rest[..digits_end]).ok()?;
    if num.is_empty() || num == "0" {
        return None;
    }
    match num {
        "65001" => return Some(RtfCodec::Encoding(encoding_rs::UTF_8)),
        "932" | "10001" => return Some(RtfCodec::Encoding(encoding_rs::SHIFT_JIS)),
        "936" | "10008" => return Some(RtfCodec::Encoding(encoding_rs::GBK)),
        "949" | "10003" => return Some(RtfCodec::Encoding(encoding_rs::EUC_KR)),
        "950" | "10002" => return Some(RtfCodec::Encoding(encoding_rs::BIG5)),
        "10000" => return Some(RtfCodec::Encoding(encoding_rs::MACINTOSH)),
        "10007" => return Some(RtfCodec::Encoding(encoding_rs::X_MAC_CYRILLIC)),
        "20866" => return Some(RtfCodec::Encoding(encoding_rs::KOI8_R)),
        "21866" => return Some(RtfCodec::Encoding(encoding_rs::KOI8_U)),
        "437" => return Some(RtfCodec::Cp437),
        "850" => return Some(RtfCodec::Cp850),
        "1200" => return Some(RtfCodec::Encoding(encoding_rs::UTF_16LE)),
        "1201" => return Some(RtfCodec::Encoding(encoding_rs::UTF_16BE)),
        _ => {}
    }
    if let Ok(cpg) = num.parse::<u32>()
        && (28591..=28605).contains(&cpg)
        && let Some(enc) = Encoding::for_label(format!("iso-8859-{}", cpg - 28590).as_bytes())
    {
        return Some(RtfCodec::Encoding(enc));
    }
    Encoding::for_label(format!("cp{num}").as_bytes())
        .or_else(|| Encoding::for_label(format!("windows-{num}").as_bytes()))
        .or_else(|| Encoding::for_label(num.as_bytes()))
        .map(RtfCodec::Encoding)
}

fn detect_codepage(src: &[u8]) -> RtfCodec {
    let mut scan_limit = 16384usize;
    let mut platform: Option<RtfCodec> = None;
    let mut tokens = structure(src, RtfCodec::Encoding(encoding_rs::WINDOWS_1252));
    while let Some((pos, depth)) = tokens.next() {
        if depth != 1 {
            continue;
        }
        if pos >= scan_limit {
            break;
        }
        let tail = &src[pos..];
        if tail[0] == b'}'
            || (tail.starts_with(br"\sect") && tail.get(5).is_none_or(|b| !b.is_ascii_alphabetic()))
        {
            break;
        }
        if tail[0] == b'{' && matches!(parse_group_header(src, pos), Some((false, b"info", _))) {
            // Skip inside {\info...} and continue scanning after it as fallback for \ansicpgNNNN.
            let Some((close, _)) = tokens.find(|&(i, level)| level == 2 && src[i] == b'}') else {
                break;
            };
            scan_limit = close.saturating_add(16385);
            continue;
        }
        if let Some(codec) = parse_ansicpg_at(src, pos) {
            return codec;
        }
        if platform.is_none() {
            let is_word = |w: &[u8]| {
                tail.starts_with(w) && tail.get(w.len()).is_none_or(|b| !b.is_ascii_alphabetic())
            };
            if is_word(br"\mac") {
                platform = Some(RtfCodec::Encoding(encoding_rs::MACINTOSH));
            } else if is_word(br"\pc") {
                platform = Some(RtfCodec::Cp437);
            } else if is_word(br"\pca") {
                platform = Some(RtfCodec::Cp850);
            }
        }
    }
    platform.unwrap_or(RtfCodec::Encoding(encoding_rs::WINDOWS_1252))
}

fn detect_scope_uc(src: &[u8], initial_uc: usize, codec: RtfCodec) -> usize {
    let mut uc = initial_uc;
    for (pos, depth) in structure(src, codec) {
        if depth != 1 || !src[pos..].starts_with(br"\uc") {
            continue;
        }
        let start = pos + 3;
        let mut end = start + usize::from(src.get(start) == Some(&b'-'));
        while src.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        if let Ok(s) = std::str::from_utf8(&src[start..end])
            && let Ok(val) = s.parse::<i32>()
        {
            uc = val.max(0) as usize;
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
                    out.push_str(&format!("\\u{}?", *u as i16));
                }
            }
        }
    }
    out
}

fn control_word_text(word: &[u8]) -> Option<&'static str> {
    match word {
        b"tab" => Some("\t"),
        b"line" | b"par" => Some("\n"),
        b"emdash" => Some("\u{2014}"),
        b"endash" => Some("\u{2013}"),
        b"emspace" => Some("\u{2003}"),
        b"enspace" => Some("\u{2002}"),
        b"qmspace" => Some("\u{2005}"),
        b"bullet" => Some("\u{2022}"),
        b"lquote" => Some("\u{2018}"),
        b"rquote" => Some("\u{2019}"),
        b"ldblquote" => Some("\u{201C}"),
        b"rdblquote" => Some("\u{201D}"),
        _ => None,
    }
}

/// Parse the leading control word of a `{...}` group starting at `pos` (`bytes[pos] == b'{'`).
/// Returns `(ignorable, word_bytes, body_start_offset)`.
fn parse_group_header(bytes: &[u8], pos: usize) -> Option<(bool, &[u8], usize)> {
    let mut p = pos + 1;
    while bytes.get(p).is_some_and(u8::is_ascii_whitespace) {
        p += 1;
    }
    let mut ignorable = false;
    if bytes.get(p..p + 2) == Some(br"\*") {
        ignorable = true;
        p += 2;
        while bytes.get(p).is_some_and(u8::is_ascii_whitespace) {
            p += 1;
        }
    }
    if bytes.get(p) != Some(&b'\\') {
        return None;
    }
    let word_start = p + 1;
    let mut word_end = word_start;
    while bytes.get(word_end).is_some_and(u8::is_ascii_alphabetic) {
        word_end += 1;
    }
    if word_end == word_start {
        return None;
    }
    Some((ignorable, &bytes[word_start..word_end], word_end))
}

fn starts_ignorable_group(bytes: &[u8], pos: usize) -> bool {
    let mut p = pos + 1;
    while bytes.get(p).is_some_and(u8::is_ascii_whitespace) {
        p += 1;
    }
    bytes.get(p..p + 2) == Some(br"\*")
}

/// If `bytes[start..]` begins with `{\upr...}` or `{\*\upr...}`, return `(group_end_exclusive, ud_body_range)`.
fn match_inline_upr(
    bytes: &[u8],
    start: usize,
    codec: RtfCodec,
) -> Option<(usize, std::ops::Range<usize>)> {
    let (_, word, _) = parse_group_header(bytes, start)?;
    if word != b"upr" {
        return None;
    }
    let mut ud_body: Option<std::ops::Range<usize>> = None;
    let mut ud_open: Option<(usize, usize)> = None; // (depth, body_start)
    for (rel_pos, depth) in structure(&bytes[start..], codec) {
        let abs = start + rel_pos;
        match bytes[abs] {
            b'{' if depth == 1 => {
                if let Some((_, w, mut body)) = parse_group_header(bytes, abs)
                    && w == b"ud"
                {
                    if bytes.get(body) == Some(&b' ') {
                        body += 1;
                    }
                    ud_open = Some((depth + 1, body));
                }
            }
            b'}' => {
                if let Some((ud_depth, body_start)) = ud_open
                    && depth == ud_depth
                {
                    ud_body = Some(body_start..abs);
                    ud_open = None;
                }
                if depth == 1 {
                    return ud_body.map(|r| (abs + 1, r));
                }
            }
            _ => {}
        }
    }
    None
}

fn skip_control_word_tail(bytes: &[u8], word_end: usize) -> usize {
    let mut k = word_end;
    if bytes.get(k) == Some(&b'-') && bytes.get(k + 1).is_some_and(u8::is_ascii_digit) {
        k += 1;
    }
    while k < bytes.len() && bytes[k].is_ascii_digit() {
        k += 1;
    }
    if bytes.get(k) == Some(&b' ') {
        k += 1;
    }
    k
}

const MAX_RTF_DECODE_DEPTH: usize = 64;

fn decode_bytes(bytes: &[u8], codec: RtfCodec, initial_uc: usize) -> String {
    decode_bytes_depth(bytes, codec, initial_uc, 0)
}

fn decode_bytes_depth(bytes: &[u8], codec: RtfCodec, initial_uc: usize, depth: usize) -> String {
    if depth >= MAX_RTF_DECODE_DEPTH {
        return String::new();
    }
    let mut out = String::with_capacity(bytes.len());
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
            b'\r' | b'\n' => {
                i += 1;
                continue;
            }
            b'{' => {
                if let Some((end, ud_range)) = match_inline_upr(bytes, i, codec) {
                    flush_surrogate(&mut pending_surrogate, &mut out);
                    let cur_uc = *uc_stack.last().unwrap_or(&1);
                    out.push_str(&decode_bytes_depth(
                        &bytes[ud_range],
                        codec,
                        cur_uc,
                        depth + 1,
                    ));
                    i = end;
                    continue;
                }
                if starts_ignorable_group(bytes, i) {
                    if let Some((true, b"ud", mut body)) = parse_group_header(bytes, i) {
                        if bytes.get(body) == Some(&b' ') {
                            body += 1;
                        }
                        let cur = *uc_stack.last().unwrap_or(&1);
                        uc_stack.push(cur);
                        i = body;
                        continue;
                    }
                    flush_surrogate(&mut pending_surrogate, &mut out);
                    i = structure(&bytes[i..], codec)
                        .find(|&(rel, depth)| depth == 1 && bytes[i + rel] == b'}')
                        .map_or(bytes.len(), |(rel, _)| i + rel + 1);
                    continue;
                }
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
                b'~' => {
                    flush_surrogate(&mut pending_surrogate, &mut out);
                    out.push('\u{00A0}');
                    i += 2;
                    continue;
                }
                b'_' => {
                    flush_surrogate(&mut pending_surrogate, &mut out);
                    out.push('\u{2011}');
                    i += 2;
                    continue;
                }
                b'\n' => {
                    flush_surrogate(&mut pending_surrogate, &mut out);
                    out.push('\n');
                    i += 2;
                    continue;
                }
                b'\r' => {
                    flush_surrogate(&mut pending_surrogate, &mut out);
                    out.push('\n');
                    i += if bytes.get(i + 2) == Some(&b'\n') {
                        3
                    } else {
                        2
                    };
                    continue;
                }
                b'\''
                    if i + 3 < bytes.len()
                        && bytes[i + 2].is_ascii_hexdigit()
                        && bytes[i + 3].is_ascii_hexdigit() =>
                {
                    flush_surrogate(&mut pending_surrogate, &mut out);
                    // Collect consecutive \'xx bytes (plus DBCS trail bytes) so multi-byte codepages decode intact.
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
                        if codec.is_dbcs_lead(byte) {
                            let mut t = i;
                            while t < bytes.len() && matches!(bytes[t], b'\r' | b'\n') {
                                t += 1;
                            }
                            if t + 3 < bytes.len()
                                && bytes[t] == b'\\'
                                && bytes[t + 1] == b'\''
                                && bytes[t + 2].is_ascii_hexdigit()
                                && bytes[t + 3].is_ascii_hexdigit()
                                && let Ok(trail_hex) = std::str::from_utf8(&bytes[t + 2..t + 4])
                                && let Ok(trail) = u8::from_str_radix(trail_hex, 16)
                            {
                                run.push(trail);
                                i = t + 4;
                            } else if t + 1 < bytes.len()
                                && bytes[t] == b'\\'
                                && matches!(bytes[t + 1], b'\\' | b'{' | b'}')
                            {
                                run.push(bytes[t + 1]);
                                i = t + 2;
                            } else if t < bytes.len()
                                && bytes[t] >= 0x40
                                && !matches!(bytes[t], b'\\' | b'{' | b'}')
                            {
                                run.push(bytes[t]);
                                i = t + 1;
                            }
                        }
                    }
                    out.push_str(&codec.decode(&run));
                    continue;
                }
                b if b.is_ascii_alphabetic() => {
                    let word_start = i + 1;
                    let mut word_end = word_start;
                    while word_end < bytes.len() && bytes[word_end].is_ascii_alphabetic() {
                        word_end += 1;
                    }
                    let word = &bytes[word_start..word_end];
                    if word == b"uc" {
                        let mut k = word_end;
                        if k < bytes.len() && bytes[k] == b'-' {
                            k += 1;
                        }
                        let digit_start = k;
                        while k < bytes.len() && bytes[k].is_ascii_digit() {
                            k += 1;
                        }
                        if k > digit_start
                            && let Ok(num_str) = std::str::from_utf8(&bytes[word_end..k])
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
                    } else if word == b"u" {
                        let mut k = word_end;
                        if k < bytes.len() && bytes[k] == b'-' {
                            k += 1;
                        }
                        let digit_start = k;
                        while k < bytes.len() && bytes[k].is_ascii_digit() && k - digit_start < 7 {
                            k += 1;
                        }
                        if k > digit_start
                            && let Ok(num_str) = std::str::from_utf8(&bytes[word_end..k])
                            && let Ok(val) = num_str.parse::<i32>()
                        {
                            let mut after = if k < bytes.len() && bytes[k] == b' ' {
                                k + 1
                            } else {
                                k
                            };
                            let skip_count = *uc_stack.last().unwrap_or(&1);
                            for _ in 0..skip_count {
                                while after < bytes.len() && matches!(bytes[after], b'\r' | b'\n') {
                                    after += 1;
                                }
                                if after >= bytes.len() || matches!(bytes[after], b'{' | b'}') {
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
                                    && bytes[after + 1].is_ascii_alphabetic()
                                {
                                    let mut w = after + 1;
                                    while w < bytes.len() && bytes[w].is_ascii_alphabetic() {
                                        w += 1;
                                    }
                                    after = skip_control_word_tail(bytes, w);
                                } else if after + 1 < bytes.len()
                                    && bytes[after] == b'\\'
                                    && matches!(
                                        bytes[after + 1],
                                        b'\\' | b'{' | b'}' | b'~' | b'_' | b'-'
                                    )
                                {
                                    after += 2;
                                } else if bytes[after] < 0x80 {
                                    after += 1;
                                } else if codec.is_utf8()
                                    && let Ok(s) = std::str::from_utf8(&bytes[after..])
                                    && let Some(ch) = s.chars().next()
                                {
                                    after += ch.len_utf8();
                                } else if codec.is_dbcs_lead(bytes[after])
                                    && after + 1 < bytes.len()
                                {
                                    after += 2;
                                } else {
                                    after += 1;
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
                                        + (((u32::from(hi) - 0xD800) << 10)
                                            | (u32::from(u) - 0xDC00));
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
                    } else if word == b"bin" && bytes.get(word_end).is_some_and(u8::is_ascii_digit)
                    {
                        let mut k = word_end;
                        let mut count = 0usize;
                        while let Some(&digit) = bytes.get(k).filter(|b| b.is_ascii_digit()) {
                            count = count
                                .saturating_mul(10)
                                .saturating_add(usize::from(digit - b'0'));
                            k += 1;
                        }
                        if bytes.get(k) == Some(&b' ') {
                            k += 1;
                        }
                        i = k.saturating_add(count).min(bytes.len());
                        continue;
                    } else if let Some(mapped) = control_word_text(word)
                        && !bytes.get(word_end).is_some_and(|b| {
                            b.is_ascii_digit()
                                || (*b == b'-'
                                    && bytes.get(word_end + 1).is_some_and(u8::is_ascii_digit))
                        })
                    {
                        flush_surrogate(&mut pending_surrogate, &mut out);
                        out.push_str(mapped);
                        i = if bytes.get(word_end) == Some(&b' ') {
                            word_end + 1
                        } else {
                            word_end
                        };
                        continue;
                    }
                    // Consume and discard unrecognized `\word[-?digits][ ]` control words.
                    i = skip_control_word_tail(bytes, word_end);
                    continue;
                }
                _ => {
                    flush_surrogate(&mut pending_surrogate, &mut out);
                    i += 2;
                    continue;
                }
            },
            b if b >= 0x80 => {
                flush_surrogate(&mut pending_surrogate, &mut out);
                let mut run = Vec::new();
                while i < bytes.len() && bytes[i] >= 0x80 {
                    let lead = bytes[i];
                    run.push(lead);
                    i += 1;
                    if codec.is_dbcs_lead(lead) && i < bytes.len() {
                        run.push(bytes[i]);
                        i += 1;
                    }
                }
                out.push_str(&codec.decode(&run));
                continue;
            }
            _ => {}
        }
        flush_surrogate(&mut pending_surrogate, &mut out);
        out.push(bytes[i] as char);
        i += 1;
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

fn find_top_tag_bytes(
    src: &[u8],
    name: &[u8],
    codec: RtfCodec,
) -> Option<(usize, usize, Option<usize>)> {
    let mut tokens = structure(src, codec);
    while let Some((pos, depth)) = tokens.next() {
        if depth != 1 {
            continue;
        }
        let tail = &src[pos..];
        if tail[0] == b'}'
            || (name == b"info"
                && tail.starts_with(br"\sect")
                && tail.get(5).is_none_or(|b| !b.is_ascii_alphabetic()))
        {
            return None;
        }
        if tail[0] == b'{'
            && let Some((false, word, body_start)) = parse_group_header(src, pos)
            && word == name
        {
            let close = tokens
                .find(|&(i, level)| level == 2 && src[i] == b'}')
                .map(|(i, _)| i);
            return Some((pos, body_start, close));
        }
    }
    None
}

#[derive(Clone, Copy)]
struct InfoTagGroup {
    start: usize,
    body_start: usize,
    close: usize,
    in_ud: bool,
}

fn find_info_tag_groups(info: &[u8], name: &[u8], codec: RtfCodec) -> Vec<InfoTagGroup> {
    struct Frame<'a> {
        ignorable: bool,
        name: Option<&'a [u8]>,
        start: usize,
        body_start: usize,
    }
    let mut stack: Vec<Frame<'_>> = Vec::new();
    let mut matches = Vec::new();
    for (pos, _depth) in structure(info, codec) {
        match info[pos] {
            b'{' => {
                let (ignorable, word, body_start) = match parse_group_header(info, pos) {
                    Some((ign, w, b)) => (ign, Some(w), b),
                    None => (false, None, pos + 1),
                };
                stack.push(Frame {
                    ignorable,
                    name: word,
                    start: pos,
                    body_start,
                });
            }
            b'}' => {
                let Some(frame) = stack.pop() else {
                    continue;
                };
                if !frame.ignorable && frame.name == Some(name) {
                    let parents: Vec<Option<&[u8]>> = stack.iter().map(|f| f.name).collect();
                    let in_ud = match parents.as_slice() {
                        [Some(b"info")] | [Some(b"info"), Some(b"upr")] => Some(false),
                        [Some(b"info"), Some(b"upr"), Some(b"ud")] => Some(true),
                        _ => None,
                    };
                    if let Some(in_ud) = in_ud {
                        matches.push(InfoTagGroup {
                            start: frame.start,
                            body_start: frame.body_start,
                            close: pos,
                            in_ud,
                        });
                    }
                }
            }
            _ => {}
        }
    }
    matches.sort_by_key(|g| g.start);
    matches
}

fn strip_empty_upr_groups(info: &mut Vec<u8>, codec: RtfCodec) {
    loop {
        let mut to_remove: Option<std::ops::Range<usize>> = None;
        let mut stack: Vec<(Option<&[u8]>, usize, usize)> = Vec::new();
        for (pos, _depth) in structure(info, codec) {
            match info[pos] {
                b'{' => {
                    let (word, body_start) = match parse_group_header(info, pos) {
                        Some((_, w, b)) => (Some(w), b),
                        None => (None, pos + 1),
                    };
                    stack.push((word, pos, body_start));
                }
                b'}' => {
                    let Some((word, start, body_start)) = stack.pop() else {
                        continue;
                    };
                    let parents: Vec<Option<&[u8]>> = stack.iter().map(|(n, _, _)| *n).collect();
                    let is_empty_ud = word == Some(b"ud")
                        && matches!(parents.as_slice(), [Some(b"info"), Some(b"upr")]);
                    let is_empty_upr =
                        word == Some(b"upr") && matches!(parents.as_slice(), [Some(b"info")]);
                    if (is_empty_ud || is_empty_upr)
                        && info[body_start..pos]
                            .iter()
                            .all(|b| b.is_ascii_whitespace())
                    {
                        to_remove = Some(start..pos + 1);
                        break;
                    }
                }
                _ => {}
            }
        }
        if let Some(range) = to_remove {
            info.drain(range);
        } else {
            break;
        }
    }
}

fn extract_tag_bytes<'a>(
    info: &'a [u8],
    name: &[u8],
    codec: RtfCodec,
) -> Option<(usize, &'a [u8])> {
    let groups = find_info_tag_groups(info, name, codec);
    let chosen = groups.iter().find(|g| g.in_ud).or_else(|| groups.first())?;
    Some((chosen.start, &info[chosen.body_start..chosen.close]))
}

fn decode_tag(raw: &[u8], codec: RtfCodec, initial_uc: usize) -> String {
    let trimmed = raw.trim_ascii();
    decode_bytes(trimmed, codec, initial_uc)
}

pub(crate) fn read(path: &Path) -> Result<BookMetadata, String> {
    let raw = fs::read(path).map_err(|e| e.to_string())?;
    if !raw.starts_with(br"{\rtf") {
        return Ok(BookMetadata::default());
    }
    let codec = detect_codepage(&raw);
    let Some((start, end)) = get_document_info_for_read(&raw, codec) else {
        return Ok(BookMetadata::default());
    };
    let info = &raw[start..end];
    let header_uc = detect_scope_uc(&raw[..start], 1, codec);
    let mut meta = BookMetadata::default();
    if let Some((pos, t)) = extract_tag_bytes(info, b"title", codec) {
        meta.title = decode_tag(t, codec, detect_scope_uc(&info[..pos], header_uc, codec));
    }
    if let Some((pos, a)) = extract_tag_bytes(info, b"author", codec) {
        let decoded = decode_tag(a, codec, detect_scope_uc(&info[..pos], header_uc, codec));
        let authors = crate::edit::split_authors_with_tweak(&decoded);
        if !authors.is_empty() {
            meta.authors = authors;
        }
    }
    if let Some((pos, c)) = extract_tag_bytes(info, b"subject", codec) {
        let decoded = decode_tag(c, codec, detect_scope_uc(&info[..pos], header_uc, codec));
        if !decoded.trim().is_empty() {
            meta.comments = Some(decoded);
        }
    }
    // Only accept explicitly typed metadata keywords. Numbers in body text
    // and subject lines can refer to other editions or entirely different books.
    if let Some((pos, raw_kw)) = extract_tag_bytes(info, b"keywords", codec) {
        let keywords = decode_tag(
            raw_kw,
            codec,
            detect_scope_uc(&info[..pos], header_uc, codec),
        );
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
    if let Some((pos, tags)) = extract_tag_bytes(info, b"category", codec) {
        let decoded = decode_tag(tags, codec, detect_scope_uc(&info[..pos], header_uc, codec));
        meta.tags = split_comma_tags(&decoded).map(str::to_owned).collect();
    }
    if let Some((pos, p)) = extract_tag_bytes(info, b"manager", codec) {
        let decoded = decode_tag(p, codec, detect_scope_uc(&info[..pos], header_uc, codec));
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
    let codec = detect_codepage(&raw);
    let authors_joined = fields
        .get("authors")
        .map(|s| crate::edit::join_authors(crate::edit::split_authors(s)));
    let tags_joined = fields
        .get("tags")
        .map(|s| split_comma_tags(s).collect::<Vec<_>>().join(", "));
    let (start, end) = get_document_info(&raw, codec).unwrap_or_else(|| {
        let offset = find_info_insert_offset(&raw);
        (offset, offset)
    });
    let header_uc = detect_scope_uc(&raw[..start], 1, codec);
    let mut info = if start == end {
        br"{\info}".to_vec()
    } else {
        raw[start..end].to_vec()
    };
    for (tag, value) in [
        ("title", fields.get("title")),
        ("author", authors_joined.as_ref()),
        ("subject", fields.get("comments")),
        ("manager", fields.get("publisher")),
        ("category", tags_joined.as_ref()),
    ] {
        let Some(value) = value else { continue };
        let existing = find_info_tag_groups(&info, tag.as_bytes(), codec);
        if value.trim().is_empty() {
            if !existing.is_empty() {
                for g in existing.into_iter().rev() {
                    info.drain(g.start..g.close + 1);
                }
                strip_empty_upr_groups(&mut info, codec);
            }
            continue;
        }
        if existing.is_empty() {
            let insert = info.len() - 1;
            let uc = detect_scope_uc(&info[..insert], header_uc, codec);
            let replacement = format!("{{\\{tag} {}}}", encode(value, uc));
            info.splice(insert..insert, replacement.bytes());
        } else {
            for g in existing.into_iter().rev() {
                let uc = detect_scope_uc(&info[..g.start], header_uc, codec);
                let replacement = format!("{{\\{tag} {}}}", encode(value, uc));
                info.splice(g.start..g.close + 1, replacement.bytes());
            }
        }
    }
    if start == end && info == br"{\info}" {
        return Ok(());
    }
    save_edited(path, |f| {
        f.write_all(&raw[..start])
            .and_then(|()| f.write_all(&info))
            .and_then(|()| f.write_all(&raw[end..]))
            .map_err(|e| e.to_string())
    })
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
        assert_eq!(meta.comments.as_deref(), Some("A {B}"));

        let mut fields = BTreeMap::new();
        fields.insert("title".into(), "Updated".into());
        edit(&path, &fields).unwrap();

        let raw = fs::read(&path).unwrap();
        assert_braces_balanced(&raw);
        let after = read(&path).unwrap();
        assert_eq!(after.title, "Updated");
        assert_eq!(after.comments.as_deref(), Some("A {B}"));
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
    fn binary_payload_is_preserved_when_editing_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("picture.rtf");
        // The opening brace after \bin1 is picture data.
        let document = br"{\rtf1\ansi{\pict\bin1 {}{\info{\title Original}{\author A}}Body}";
        fs::write(&path, document).unwrap();
        assert_eq!(read(&path).unwrap().title, "Original");
        edit(&path, &BTreeMap::from([("title".into(), "Edited".into())])).unwrap();
        assert_eq!(
            fs::read(&path).unwrap(),
            br"{\rtf1\ansi{\pict\bin1 {}{\info{\title Edited}{\author A}}Body}"
        );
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
        assert!(
            get_document_info(after_sect, RtfCodec::Encoding(encoding_rs::WINDOWS_1252)).is_none()
        );
    }

    #[test]
    fn line_wrapped_unicode_fallback_and_omitted_ansi_default_cp1252() {
        let dir = tempfile::tempdir().unwrap();

        // 1. Line-wrapped \uN fallback character across \r\n must skip line breaks before counting fallback chars.
        let wrapped = dir.path().join("wrapped.rtf");
        fs::write(
            &wrapped,
            b"{\\rtf1\\ansi\\uc1{\\info{\\title Caf\\u233\r\n?}}Body}",
        )
        .unwrap();
        assert_eq!(read(&wrapped).unwrap().title, "Café");

        // Multi-byte \uc2 fallback with line break between fallback hex escapes, plus \n before '}'.
        let wrapped_uc2 = dir.path().join("wrapped_uc2.rtf");
        fs::write(
            &wrapped_uc2,
            b"{\\rtf1\\ansi\\ansicpg932\\uc2{\\info{\\title \\u26085\\'93\r\n\\'fa!\\u233\n}}Body}",
        )
        .unwrap();
        assert_eq!(read(&wrapped_uc2).unwrap().title, "日!é");

        // 2. Omitted \ansi defaults to CP1252 so \'xx hex escapes decode instead of staying literal.
        let no_ansi = dir.path().join("no_ansi.rtf");
        fs::write(&no_ansi, br"{\rtf1{\info{\title Caf\'e9}}Body}").unwrap();
        assert_eq!(read(&no_ansi).unwrap().title, "Café");
    }

    #[test]
    fn unrecognized_controls_ignorable_groups_and_ud_are_handled() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("controls.rtf");
        fs::write(
            &path,
            br"{\rtf1\ansi{\info{\title \lang1033\f0\fs24 My Book {\*\ud Extra}}{\author {\*\bkmkstart x}Alice and Bob with Carol}{\subject Escaped \\title ok}}Body}",
        )
        .unwrap();
        let meta = read(&path).unwrap();
        assert_eq!(meta.title, "My Book Extra");
        assert_eq!(meta.authors, vec!["Alice", "Bob", "Carol"]);
        assert_eq!(meta.comments.as_deref(), Some("Escaped \\title ok"));
    }

    #[test]
    fn dbcs_mixed_hex_ascii_and_escaped_trail_bytes_decode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sjis_mixed.rtf");
        // Shift-JIS: 0x83 0x41 = ア, 0x83 0x5C = ソ, 0x83 0x7D = マ, 0x83 0x83 = ャ followed by ASCII 'A'
        fs::write(
            &path,
            br"{\rtf1\ansi\ansicpg932{\info{\title \'83A\'83\\\'83\}\'83\'83A}}Body}",
        )
        .unwrap();
        assert_eq!(read(&path).unwrap().title, "アソマャA");
    }

    #[test]
    fn unicode_fallback_skips_control_words_and_control_symbols() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("u_fallback.rtf");
        fs::write(
            &path,
            br"{\rtf1\ansi\uc1{\info{\title A\u8212\emdash B\u160\~C\u8209\_D\u173\-E}}Body}",
        )
        .unwrap();
        assert_eq!(
            read(&path).unwrap().title,
            "A\u{2014}B\u{00A0}C\u{2011}D\u{00AD}E"
        );
    }

    #[test]
    fn legacy_codepages_long_header_and_whitespace_before_info_work() {
        let dir = tempfile::tempdir().unwrap();

        // \pc (CP437) and \pca (CP850)
        let pc = dir.path().join("pc.rtf");
        fs::write(
            &pc,
            br"{\rtf1\pc{\info{\title Caf\'82 M\'81ller \'9b}}Body}",
        )
        .unwrap();
        assert_eq!(read(&pc).unwrap().title, "Café Müller ¢");

        let pca = dir.path().join("pca.rtf");
        fs::write(&pca, br"{\rtf1\pca{\info{\title Caf\'82 \'9b\'d5}}Body}").unwrap();
        assert_eq!(read(&pca).unwrap().title, "Café øı");

        // KOI8-R (20866), KOI8-U (21866), MacCyrillic (10007), ISO-8859-2 (28592)
        let koi8r = dir.path().join("koi8r.rtf");
        fs::write(
            &koi8r,
            br"{\rtf1\ansi\ansicpg20866{\info{\title \'f0\'d2\'c9\'d7\'c5\'d4}}Body}",
        )
        .unwrap();
        assert_eq!(read(&koi8r).unwrap().title, "Привет");

        let koi8u = dir.path().join("koi8u.rtf");
        fs::write(
            &koi8u,
            br"{\rtf1\ansi\ansicpg21866{\info{\title \'a6\'a7}}Body}",
        )
        .unwrap();
        assert_eq!(read(&koi8u).unwrap().title, "ії");

        let maccyr = dir.path().join("maccyr.rtf");
        fs::write(
            &maccyr,
            br"{\rtf1\ansi\ansicpg10007{\info{\title \'8f\'f0\'e8\'e2\'e5\'f2}}Body}",
        )
        .unwrap();
        assert_eq!(read(&maccyr).unwrap().title, "Привет");

        let iso2 = dir.path().join("iso2.rtf");
        fs::write(
            &iso2,
            br"{\rtf1\ansi\ansicpg28592{\info{\title \'a3\'f3d\'bc}}Body}",
        )
        .unwrap();
        assert_eq!(read(&iso2).unwrap().title, "Łódź");

        // \ansicpg1251 past byte 512 + whitespace between '{' and '\info'
        let long_hdr = dir.path().join("long_hdr.rtf");
        let mut bytes = Vec::from(br"{\rtf1\ansi".as_slice());
        bytes.extend(std::iter::repeat_n(b' ', 600));
        bytes.extend_from_slice(
            b"\\ansicpg1251{\r\n\\info{\r\n\\title \\'cf\\'f0\\'e8\\'e2\\'e5\\'f2}}Body}",
        );
        fs::write(&long_hdr, bytes).unwrap();
        assert_eq!(read(&long_hdr).unwrap().title, "Привет");
    }

    #[test]
    fn rtf_consumes_unrecognized_control_symbols_and_stops_unicode_skip_at_open_brace() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("symbols_and_brace.rtf");
        fs::write(
            &path,
            br"{\rtf1\ansi{\info{\title co\-operate a\:b\|c}{\subject {\uc2\u233{\uc0 X}Y}\u233?Z\line \u65281?}}Body}",
        )
        .unwrap();
        let meta = read(&path).unwrap();
        assert_eq!(meta.title, "cooperate abc");
        assert_eq!(meta.comments.as_deref(), Some("éXYéZ\n！"));
    }

    #[test]
    fn rtf_signed_utf16_post_info_ansicpg_and_truncated_info_recovery() {
        let dir = tempfile::tempdir().unwrap();

        // 1. Writer emits signed 16-bit \u-NNNN? for Hangul (> 0x7FFF) and emoji surrogate pairs.
        let signed = dir.path().join("signed.rtf");
        fs::write(&signed, br"{\rtf1\ansi{\info{\title Old}}Body}").unwrap();
        edit(&signed, &BTreeMap::from([("title".into(), "가😀".into())])).unwrap();
        let raw = fs::read_to_string(&signed).unwrap();
        assert!(raw.contains(r"\u-21504?"), "Hangul U+AC00 as i16: {raw}");
        assert!(
            raw.contains(r"\u-10179?\u-8704?"),
            "Emoji U+1F600 surrogate pair as i16: {raw}"
        );
        assert_eq!(read(&signed).unwrap().title, "가😀");

        // 2. Fallback \ansicpgNNNN declared after {\info...} is used when none precedes {\info}.
        let post_cpg = dir.path().join("post_cpg.rtf");
        fs::write(
            &post_cpg,
            br"{\rtf1\ansi{\info{\title \'cf\'f0\'e8\'e2\'e5\'f2}}\ansicpg1251\pard Body}",
        )
        .unwrap();
        assert_eq!(read(&post_cpg).unwrap().title, "Привет");

        // 3. Truncated/unclosed {\info recovers complete fields and skips trailing incomplete field.
        let trunc = dir.path().join("truncated.rtf");
        fs::write(
            &trunc,
            br"{\rtf1\ansi{\info{\title Complete Title}{\author Jane Doe}{\subject Cut off",
        )
        .unwrap();
        let meta = read(&trunc).unwrap();
        assert_eq!(meta.title, "Complete Title");
        assert_eq!(meta.authors, vec!["Jane Doe"]);
        assert_eq!(meta.comments, None);

        // 4. Deeply nested {\upr{\ud ...}} groups do not stack-overflow.
        let deep = dir.path().join("deep_upr.rtf");
        let payload = format!(
            "{{\\rtf1\\ansi{{\\info{{\\title {}safe{}}}}}}}",
            "{\\upr{\\ud ".repeat(200),
            "}}".repeat(200)
        );
        fs::write(&deep, payload).unwrap();
        let _ = read(&deep).unwrap();

        // 5. \uN fallback skipping consumes raw 2-byte DBCS characters as a single character,
        //    including Shift-JIS characters whose trail byte is `\` (0x5C, e.g. 表 = 0x95 0x5C).
        let dbcs_fb = dir.path().join("dbcs_fallback.rtf");
        let mut rtf = Vec::new();
        rtf.extend_from_slice(br"{\rtf1\ansi\ansicpg932{\info{\title \uc1\u34920 ");
        rtf.extend_from_slice(&[0x95, 0x5C]); // Shift-JIS 表 (trail byte is '\')
        rtf.extend_from_slice(br"Title \u26085 ");
        rtf.extend_from_slice(&[0x93, 0xFA]); // Shift-JIS 日
        rtf.extend_from_slice(br" End}}Body}");
        fs::write(&dbcs_fb, &rtf).unwrap();
        assert_eq!(read(&dbcs_fb).unwrap().title, "表Title 日 End");
    }
}
