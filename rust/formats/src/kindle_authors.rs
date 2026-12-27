//! Shared author conventions for Kindle EXTH and KFX metadata.
use regex::Regex;
use std::{fs, io, path::Path, sync::LazyLock};

static AUTHOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([^,]+?)\s*,\s+([^,]+)$").unwrap());

/// Return a display name only when calibre recognizes a surname-first author.
pub(crate) fn inverted_name(author: &str, copy: bool) -> Option<String> {
    let author = author.trim();
    let c = AUTHOR.captures(author)?;
    Some(if copy {
        author.to_owned()
    } else {
        format!("{} {}", &c[2], &c[1])
    })
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn strip_bom_and_ws(data: &[u8]) -> &[u8] {
    let mut s = data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(data);
    while let Some((&b, rest)) = s.split_first() {
        if b.is_ascii_whitespace() {
            s = rest;
        } else {
            break;
        }
    }
    s
}

fn strip_py_comments(text: &str) -> String {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    let mut quote: Option<(u8, bool)> = None;
    while i < bytes.len() {
        if let Some((q, triple)) = quote {
            if bytes[i] == b'\\' {
                let step = 1 + text[i + 1..].chars().next().map_or(0, char::len_utf8);
                out.push_str(&text[i..i + step]);
                i += step;
                continue;
            }
            if triple {
                if i + 3 <= bytes.len() && bytes[i] == q && bytes[i + 1] == q && bytes[i + 2] == q {
                    out.push_str(&text[i..i + 3]);
                    i += 3;
                    quote = None;
                    continue;
                }
            } else if bytes[i] == q {
                out.push(q as char);
                i += 1;
                quote = None;
                continue;
            } else if bytes[i] == b'\n' {
                out.push('\n');
                i += 1;
                quote = None;
                continue;
            }
            let ch = text[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        } else if bytes[i] == b'#' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if bytes[i] == b'\'' || bytes[i] == b'"' {
            let q = bytes[i];
            if i + 3 <= bytes.len() && bytes[i + 1] == q && bytes[i + 2] == q {
                out.push_str(&text[i..i + 3]);
                i += 3;
                quote = Some((q, true));
            } else {
                out.push(q as char);
                i += 1;
                quote = Some((q, false));
            }
        } else {
            let ch = text[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// Match a Python string prefix (`r`, `u`, `b`, `f`, etc., up to 2 chars) immediately
/// followed by `'` or `"`, returning `(prefix_bytes, quote_idx)`.
fn py_string_prefix(s: &str) -> Option<(&[u8], usize)> {
    let bytes = s.as_bytes();
    let max_prefix = bytes.len().min(2);
    for idx in 0..=max_prefix {
        if matches!(bytes.get(idx), Some(b'\'' | b'"')) {
            let prefix = &bytes[..idx];
            if prefix
                .iter()
                .all(|b| matches!(b, b'r' | b'R' | b'u' | b'U' | b'b' | b'B' | b'f' | b'F'))
            {
                return Some((prefix, idx));
            }
            return None;
        }
    }
    None
}

fn is_valid_str_prefix(prefix: &[u8]) -> bool {
    matches!(
        prefix,
        [] | [b'r' | b'R' | b'u' | b'U'] | [b'r' | b'R', b'u' | b'U'] | [b'u' | b'U', b'r' | b'R']
    )
}

/// Scan the byte length of any Python string literal (including `b'...'`/`f'...'`) starting at `s[0]`.
fn scan_py_string_len(s: &str) -> Option<usize> {
    let (_, quote_idx) = py_string_prefix(s)?;
    let bytes = s.as_bytes();
    let q = bytes[quote_idx];
    let triple =
        quote_idx + 3 <= bytes.len() && bytes[quote_idx + 1] == q && bytes[quote_idx + 2] == q;
    let mut i = quote_idx + if triple { 3 } else { 1 };
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            let step = 1 + s[i + 1..].chars().next().map_or(0, char::len_utf8);
            i += step;
            continue;
        }
        if triple {
            if i + 3 <= bytes.len() && bytes[i] == q && bytes[i + 1] == q && bytes[i + 2] == q {
                return Some(i + 3);
            }
        } else if bytes[i] == q {
            return Some(i + 1);
        } else if bytes[i] == b'\n' {
            return None;
        }
        i += s[i..].chars().next().unwrap().len_utf8();
    }
    None
}

fn unescape_py_hex(s: &str, count: usize) -> Option<(char, usize)> {
    let hex = s.get(..count)?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let code = u32::from_str_radix(hex, 16).ok()?;
    let ch = char::from_u32(code)?;
    Some((ch, count))
}

/// Parse a Python `str` literal starting at `s[0]`, returning `(unescaped_value, bytes_consumed)`.
fn parse_py_string_literal(s: &str) -> Option<(String, usize)> {
    let (prefix, quote_idx) = py_string_prefix(s)?;
    if !is_valid_str_prefix(prefix) {
        return None;
    }
    let is_raw = prefix.iter().any(|b| matches!(b, b'r' | b'R'));
    let bytes = s.as_bytes();
    let q = bytes[quote_idx];
    let triple =
        quote_idx + 3 <= bytes.len() && bytes[quote_idx + 1] == q && bytes[quote_idx + 2] == q;
    let mut i = quote_idx + if triple { 3 } else { 1 };
    let mut out = String::new();
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            let rest = &s[i + 1..];
            let next = rest.chars().next()?;
            if is_raw {
                out.push('\\');
                out.push(next);
                i += 1 + next.len_utf8();
                continue;
            }
            i += 1;
            match next {
                '\n' => i += 1,
                '\r' => {
                    i += 1;
                    if bytes.get(i) == Some(&b'\n') {
                        i += 1;
                    }
                }
                '\\' => {
                    out.push('\\');
                    i += 1;
                }
                '\'' => {
                    out.push('\'');
                    i += 1;
                }
                '"' => {
                    out.push('"');
                    i += 1;
                }
                'a' => {
                    out.push('\x07');
                    i += 1;
                }
                'b' => {
                    out.push('\x08');
                    i += 1;
                }
                'f' => {
                    out.push('\x0c');
                    i += 1;
                }
                'n' => {
                    out.push('\n');
                    i += 1;
                }
                'r' => {
                    out.push('\r');
                    i += 1;
                }
                't' => {
                    out.push('\t');
                    i += 1;
                }
                'v' => {
                    out.push('\x0b');
                    i += 1;
                }
                'x' => {
                    let (ch, n) = unescape_py_hex(&s[i + 1..], 2)?;
                    out.push(ch);
                    i += 1 + n;
                }
                'u' => {
                    let (ch, n) = unescape_py_hex(&s[i + 1..], 4)?;
                    out.push(ch);
                    i += 1 + n;
                }
                'U' => {
                    let (ch, n) = unescape_py_hex(&s[i + 1..], 8)?;
                    out.push(ch);
                    i += 1 + n;
                }
                '0'..='7' => {
                    let mut val = 0u32;
                    let mut digits = 0usize;
                    while digits < 3
                        && let Some(&b) = bytes.get(i + digits)
                        && (b'0'..=b'7').contains(&b)
                    {
                        val = (val << 3) | u32::from(b - b'0');
                        digits += 1;
                    }
                    out.push(char::from((val & 0xff) as u8));
                    i += digits;
                }
                other => {
                    out.push('\\');
                    out.push(other);
                    i += other.len_utf8();
                }
            }
            continue;
        }
        if triple {
            if i + 3 <= bytes.len() && bytes[i] == q && bytes[i + 1] == q && bytes[i + 2] == q {
                return Some((out, i + 3));
            }
        } else if bytes[i] == q {
            return Some((out, i + 1));
        } else if bytes[i] == b'\n' {
            return None;
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    None
}

fn parse_py_string(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let (val, consumed) = parse_py_string_literal(trimmed)?;
    (consumed == trimmed.len()).then_some(val)
}

fn py_tweak_raw(text: &str, key: &str) -> Option<String> {
    let cleaned = strip_py_comments(text);
    let bytes = cleaned.as_bytes();
    let mut found = None;
    let mut start = 0usize;
    let mut i = 0usize;
    let mut quote: Option<(u8, bool)> = None;
    let mut depth = 0usize;
    let mut check_stmt = |stmt: &str| {
        let trimmed = stmt.trim();
        if let Some((k, v)) = trimmed.split_once('=')
            && !v.starts_with('=')
            && k.trim() == key
        {
            found = Some(v.trim().to_owned());
        }
    };
    while i < bytes.len() {
        if let Some((q, triple)) = quote {
            if bytes[i] == b'\\' {
                i += 1 + cleaned[i + 1..].chars().next().map_or(0, char::len_utf8);
                continue;
            }
            if triple {
                if i + 3 <= bytes.len() && bytes[i] == q && bytes[i + 1] == q && bytes[i + 2] == q {
                    i += 3;
                    quote = None;
                    continue;
                }
            } else if bytes[i] == q || bytes[i] == b'\n' {
                i += 1;
                quote = None;
                continue;
            }
            i += cleaned[i..].chars().next().unwrap().len_utf8();
            continue;
        }
        match bytes[i] {
            b'\'' | b'"' => {
                let q = bytes[i];
                if i + 3 <= bytes.len() && bytes[i + 1] == q && bytes[i + 2] == q {
                    i += 3;
                    quote = Some((q, true));
                } else {
                    i += 1;
                    quote = Some((q, false));
                }
            }
            b'(' | b'[' | b'{' => {
                depth += 1;
                i += 1;
            }
            b')' | b']' | b'}' => {
                depth = depth.saturating_sub(1);
                i += 1;
            }
            b'\n' if depth == 0 => {
                check_stmt(&cleaned[start..i]);
                i += 1;
                start = i;
            }
            _ => i += cleaned[i..].chars().next().unwrap().len_utf8(),
        }
    }
    if start < cleaned.len() {
        check_stmt(&cleaned[start..]);
    }
    found
}

fn read_tweak_json_in(dir: &Path) -> Option<Result<serde_json::Value, io::ErrorKind>> {
    match fs::read(dir.join("tweaks.json")) {
        Ok(data) => {
            let trimmed = data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&data);
            Some(Ok(
                serde_json::from_slice(trimmed).unwrap_or(serde_json::Value::Null)
            ))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => Some(Err(e.kind())),
    }
}

fn read_tweak_string_in(dir: &Path, key: &str) -> Option<String> {
    if let Some(res) = read_tweak_json_in(dir) {
        return res
            .ok()?
            .get(key)
            .and_then(|v| v.as_str())
            .map(str::to_owned);
    }
    let text = fs::read_to_string(dir.join("tweaks.py")).ok()?;
    py_tweak_raw(&text, key).and_then(|raw| parse_py_string(&raw))
}

fn read_tweak_f32_in(dir: &Path, key: &str) -> Option<f32> {
    if let Some(res) = read_tweak_json_in(dir) {
        return res
            .ok()?
            .get(key)
            .and_then(|v| v.as_f64())
            .map(|n| n as f32)
            .filter(|n| n.is_finite());
    }
    let text = fs::read_to_string(dir.join("tweaks.py")).ok()?;
    py_tweak_raw(&text, key)?
        .parse::<f32>()
        .ok()
        .filter(|n| n.is_finite())
}

pub(crate) fn read_tweak_string(key: &str) -> Option<String> {
    crate::config::config_dir().and_then(|dir| read_tweak_string_in(&dir, key))
}

pub(crate) fn read_tweak_f32(key: &str) -> Option<f32> {
    crate::config::config_dir().and_then(|dir| read_tweak_f32_in(&dir, key))
}

fn copy_authors_in(dir: &Path) -> bool {
    read_tweak_string_in(dir, "author_sort_copy_method").as_deref() == Some("copy")
}

pub(crate) fn copy_authors() -> bool {
    crate::config::config_dir().is_some_and(|dir| copy_authors_in(&dir))
}

fn skip_ascii_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn find_py_setting<T>(
    cleaned: &str,
    key: &str,
    parse_val: impl Fn(&str) -> Option<(T, usize)>,
) -> Option<T> {
    let bytes = cleaned.as_bytes();
    let mut i = 0usize;
    let mut found = None;
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if let Some(slen) = scan_py_string_len(&cleaned[i..]) {
            if let Some((s, _)) = parse_py_string_literal(&cleaned[i..])
                && s == key
            {
                let j = skip_ascii_ws(bytes, i + slen);
                if bytes.get(j) == Some(&b':') {
                    let vstart = skip_ascii_ws(bytes, j + 1);
                    if let Some((val, vlen)) = parse_val(&cleaned[vstart..]) {
                        found = Some(val);
                        i = vstart + vlen;
                        continue;
                    }
                }
            }
            i += slen;
            continue;
        }
        if is_ident_start(bytes[i]) {
            let prev_dot = i > 0 && bytes[i - 1] == b'.';
            let start = i;
            i += 1;
            while i < bytes.len() && is_ident_continue(bytes[i]) {
                i += 1;
            }
            if !prev_dot && &cleaned[start..i] == key {
                let mut j = i;
                while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                    j += 1;
                }
                if bytes.get(j) == Some(&b'=') && bytes.get(j + 1) != Some(&b'=') {
                    let vstart = skip_ascii_ws(bytes, j + 1);
                    if let Some((val, vlen)) = parse_val(&cleaned[vstart..]) {
                        found = Some(val);
                        i = vstart + vlen;
                        continue;
                    }
                }
            }
            continue;
        }
        i += cleaned[i..].chars().next().unwrap().len_utf8();
    }
    found
}

fn parse_py_bool_literal(s: &str) -> Option<(bool, usize)> {
    let bytes = s.as_bytes();
    let end = bytes
        .iter()
        .position(|&b| !is_ident_continue(b))
        .unwrap_or(bytes.len());
    let word = &s[..end];
    if word.eq_ignore_ascii_case("true") {
        Some((true, end))
    } else if word.eq_ignore_ascii_case("false") {
        Some((false, end))
    } else {
        None
    }
}

fn parse_py_opt_string_literal(s: &str) -> Option<(Option<String>, usize)> {
    let bytes = s.as_bytes();
    let end = bytes
        .iter()
        .position(|&b| !is_ident_continue(b))
        .unwrap_or(bytes.len());
    if &s[..end] == "None" {
        return Some((None, end));
    }
    parse_py_string_literal(s).map(|(val, len)| (Some(val), len))
}

fn parse_bool_setting(data: &[u8], key: &str) -> Option<bool> {
    let trimmed = strip_bom_and_ws(data);
    let json_slice = trimmed.strip_prefix(b"json:").unwrap_or(trimmed);
    if let Ok(serde_json::Value::Object(map)) =
        serde_json::from_slice::<serde_json::Value>(json_slice)
    {
        return map.get(key).and_then(serde_json::Value::as_bool);
    }
    let text = std::str::from_utf8(trimmed).ok()?;
    let cleaned = strip_py_comments(text);
    find_py_setting(&cleaned, key, parse_py_bool_literal)
}

fn parse_string_setting(data: &[u8], key: &str) -> Option<Option<String>> {
    let trimmed = strip_bom_and_ws(data);
    let json_slice = trimmed.strip_prefix(b"json:").unwrap_or(trimmed);
    if let Ok(serde_json::Value::Object(map)) =
        serde_json::from_slice::<serde_json::Value>(json_slice)
    {
        return match map.get(key) {
            Some(serde_json::Value::String(s)) => Some(Some(s.clone())),
            Some(serde_json::Value::Null) => Some(None),
            _ => None,
        };
    }
    let text = std::str::from_utf8(trimmed).ok()?;
    let cleaned = strip_py_comments(text);
    find_py_setting(&cleaned, key, parse_py_opt_string_literal)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MobiOutputSettings {
    pub prefer_author_sort: bool,
    pub personal_doc: Option<String>,
    pub share_not_sync: bool,
}

impl Default for MobiOutputSettings {
    fn default() -> Self {
        Self {
            prefer_author_sort: false,
            personal_doc: Some("[PDOC]".to_owned()),
            share_not_sync: false,
        }
    }
}

fn mobi_output_settings_in(dir: &Path, ext: &str) -> MobiOutputSettings {
    let conv = dir.join("conversion");
    let candidates: &[&str] = if ext.eq_ignore_ascii_case("azw3") {
        &["azw3_output.py", "mobi_output.py"]
    } else {
        &["mobi_output.py"]
    };
    let mut settings = MobiOutputSettings::default();
    let mut got_pas = false;
    let mut got_pdoc = false;
    let mut got_sns = false;
    for file in candidates {
        let Ok(data) = fs::read(conv.join(file)) else {
            continue;
        };
        if !got_pas && let Some(flag) = parse_bool_setting(&data, "prefer_author_sort") {
            settings.prefer_author_sort = flag;
            got_pas = true;
        }
        if !got_pdoc && let Some(pdoc) = parse_string_setting(&data, "personal_doc") {
            settings.personal_doc = pdoc.filter(|s| !s.is_empty());
            got_pdoc = true;
        }
        if !got_sns && let Some(flag) = parse_bool_setting(&data, "share_not_sync") {
            settings.share_not_sync = flag;
            got_sns = true;
        }
    }
    settings
}

pub(crate) fn mobi_output_settings(ext: &str) -> MobiOutputSettings {
    crate::config::config_dir()
        .map(|dir| mobi_output_settings_in(&dir, ext))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{
        copy_authors_in, inverted_name, mobi_output_settings_in, parse_bool_setting,
        parse_py_string, parse_string_setting, py_tweak_raw, read_tweak_f32_in,
        read_tweak_string_in,
    };
    use std::fs;

    fn copy_authors_from_py(text: &str) -> bool {
        py_tweak_raw(text, "author_sort_copy_method")
            .and_then(|raw| parse_py_string(&raw))
            .as_deref()
            == Some("copy")
    }

    #[test]
    fn calibre_author_order_respects_copy_and_ambiguous_names() {
        assert_eq!(
            inverted_name("  Doe, Jane  ", false).as_deref(),
            Some("Jane Doe")
        );
        assert_eq!(
            inverted_name("  Doe, Jane  ", true).as_deref(),
            Some("Doe, Jane")
        );
        for name in ["Jane Doe", "Doe,Jane", "Doe, Jane, Jr."] {
            assert_eq!(inverted_name(name, false), None);
        }
    }

    #[test]
    fn tweaks_py_uses_last_author_sort_copy_method_assignment() {
        assert!(!copy_authors_from_py(
            "author_sort_copy_method = 'copy'\nauthor_sort_copy_method = 'comma'\n"
        ));
        assert!(copy_authors_from_py(
            "author_sort_copy_method = 'comma'\nauthor_sort_copy_method = \"copy\"\n"
        ));
        assert!(copy_authors_from_py(
            "author_sort_copy_method = 'copy' # active\n# author_sort_copy_method = 'comma'\n"
        ));
        assert!(copy_authors_from_py("author_sort_copy_method = u'copy'\n"));
        assert!(copy_authors_from_py(
            "author_sort_copy_method = R\"copy\"\n"
        ));
        assert!(copy_authors_from_py(
            "author_sort_copy_method = '''copy'''\n"
        ));
        assert!(!copy_authors_from_py("author_sort_copy_method = b'copy'\n"));
    }

    #[test]
    fn tweaks_json_overrides_stale_tweaks_py() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("tweaks.py"),
            "author_sort_copy_method = u'copy'\n",
        )
        .unwrap();
        assert!(copy_authors_in(dir.path()));

        // Empty tweaks.json takes full precedence over a stale legacy tweaks.py.
        fs::write(dir.path().join("tweaks.json"), "{}").unwrap();
        assert!(!copy_authors_in(dir.path()));

        fs::write(
            dir.path().join("tweaks.json"),
            r#"{"author_sort_copy_method":"copy"}"#,
        )
        .unwrap();
        assert!(copy_authors_in(dir.path()));
    }

    #[test]
    fn reads_cover_trim_fuzz_tweak_and_prefer_author_sort_setting() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("tweaks.py"),
            "cover_trim_fuzz_value = 15\nauthors_split_regex = r'(?i)\\s+and\\s+'\n",
        )
        .unwrap();
        assert_eq!(
            super::read_tweak_f32_in(dir.path(), "cover_trim_fuzz_value"),
            Some(15.0)
        );
        assert_eq!(
            super::read_tweak_string_in(dir.path(), "authors_split_regex").as_deref(),
            Some(r"(?i)\s+and\s+")
        );

        let conv = dir.path().join("conversion");
        fs::create_dir_all(&conv).unwrap();
        fs::write(
            conv.join("mobi_output.py"),
            b"json:{\"prefer_author_sort\": true}",
        )
        .unwrap();
        assert!(super::mobi_output_settings_in(dir.path(), "mobi").prefer_author_sort);
        assert!(super::mobi_output_settings_in(dir.path(), "azw3").prefer_author_sort);

        fs::write(
            conv.join("azw3_output.py"),
            b"{'prefer_author_sort': False, 'personal_doc': '*', 'share_not_sync': True}",
        )
        .unwrap();
        let azw3_cfg = super::mobi_output_settings_in(dir.path(), "azw3");
        assert!(!azw3_cfg.prefer_author_sort);
        assert_eq!(azw3_cfg.personal_doc.as_deref(), Some("*"));
        assert!(azw3_cfg.share_not_sync);
        let mobi_cfg = mobi_output_settings_in(dir.path(), "mobi");
        assert!(mobi_cfg.prefer_author_sort);
        assert_eq!(mobi_cfg.personal_doc.as_deref(), Some("[PDOC]"));
        assert!(!mobi_cfg.share_not_sync);
    }

    #[test]
    fn python_parser_is_quote_aware_strips_bom_ignores_comments_and_unescapes() {
        let dir = tempfile::tempdir().unwrap();

        // 1. UTF-8 BOM + `#` inside raw regex string + `#` inside triple-quoted string
        //    + assignment inside another variable's triple-quoted string must not false-match.
        let tweaks_py = concat!(
            "\u{feff}# author_sort_copy_method = 'copy'\n",
            "other = '''\nauthor_sort_copy_method = 'copy'\n'''\n",
            "authors_split_regex = r'(?i),?\\s+(?:and|with|#)\\s+' # trailing comment\n",
            "escaped_str = 'it\\'s\\ta\\n\"test\"\\\\end\\x21\\u00e9\\101' # inline # comment\n",
            "raw_escaped = R'foo\\'bar\\\\#baz' # after raw\n",
            "author_sort_copy_method = 'comma' # final\n",
        );
        fs::write(dir.path().join("tweaks.py"), tweaks_py).unwrap();
        assert!(!copy_authors_in(dir.path()));
        assert_eq!(
            read_tweak_string_in(dir.path(), "authors_split_regex").as_deref(),
            Some(r"(?i),?\s+(?:and|with|#)\s+")
        );
        assert_eq!(
            read_tweak_string_in(dir.path(), "escaped_str").as_deref(),
            Some("it's\ta\n\"test\"\\end!éA")
        );
        assert_eq!(
            read_tweak_string_in(dir.path(), "raw_escaped").as_deref(),
            Some(r"foo\'bar\\#baz")
        );
        assert_eq!(
            parse_py_string(
                r#""hello\
world""#
            )
            .as_deref(),
            Some("helloworld")
        );
        assert_eq!(parse_py_string(r"'\s+\d+'").as_deref(), Some(r"\s+\d+"));

        // 2. UTF-8 BOM on tweaks.json.
        fs::write(
            dir.path().join("tweaks.json"),
            b"\xef\xbb\xbf{\"cover_trim_fuzz_value\": 12.5}",
        )
        .unwrap();
        assert_eq!(
            read_tweak_f32_in(dir.path(), "cover_trim_fuzz_value"),
            Some(12.5)
        );

        // 3. Commented-out settings & keys inside string values are ignored; BOM before json: works.
        assert_eq!(
            parse_bool_setting(b"# prefer_author_sort = True\n", "prefer_author_sort"),
            None
        );
        assert_eq!(
            parse_bool_setting(
                b"prefer_author_sort = False\n# prefer_author_sort = True\n",
                "prefer_author_sort"
            ),
            Some(false)
        );
        assert_eq!(
            parse_bool_setting(
                b"other = \"prefer_author_sort = True\"\n",
                "prefer_author_sort"
            ),
            None
        );
        assert_eq!(
            parse_bool_setting(
                b"\xef\xbb\xbf  json:{\"prefer_author_sort\": true}",
                "prefer_author_sort"
            ),
            Some(true)
        );
        assert_eq!(
            parse_string_setting(b"# personal_doc = '*'\n", "personal_doc"),
            None
        );
        assert_eq!(
            parse_string_setting(
                b"{'personal_doc': 'it\\'s #1', 'other': 'x'} # comment",
                "personal_doc"
            ),
            Some(Some("it's #1".into()))
        );
        assert_eq!(
            parse_string_setting(b"personal_doc = \"end\\\\\" # comment\n", "personal_doc"),
            Some(Some("end\\".into()))
        );
        assert_eq!(
            parse_string_setting(b"personal_doc = None # cleared\n", "personal_doc"),
            Some(None)
        );
    }
}
