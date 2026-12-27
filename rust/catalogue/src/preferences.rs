use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

pub use crate::config::config_dir;
use crate::config::platform_config_base;
pub(crate) use crate::state::fnv1a64;
pub use crate::state::{acquire_path_lock, bindery_config_dir, bindery_state_dir};
use crate::state::{acquire_state_lock, canonicalize_for_lock};

pub(crate) fn config_lock(dir: &Path, lock_name: &str) -> io::Result<fs::File> {
    let canon = canonicalize_for_lock(dir);
    let mut key = canon.as_os_str().as_encoded_bytes().to_vec();
    key.push(0);
    key.extend_from_slice(lock_name.as_bytes());
    let hash = fnv1a64(&key);
    let safe: String = lock_name
        .trim_start_matches('.')
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    acquire_state_lock(&format!("cfg-{safe}-{hash:016x}.lock"))
}

/// OS-standard calibre configuration directory, if it exists on disk.
pub fn detected_calibre_config_dir() -> Option<PathBuf> {
    if let Some(path) = env::var_os("CALIBRE_CONFIG_DIRECTORY").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(path);
        return p.is_dir().then_some(p);
    }
    let dir = platform_config_base()?.join("calibre");
    dir.is_dir().then_some(dir)
}

fn strip_utf8_bom_bytes(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)
}

struct ParsedPyConfig {
    values: serde_json::Map<String, serde_json::Value>,
    had_unparsed_assignments: bool,
}

fn read_py_config_file(path: &Path) -> Option<ParsedPyConfig> {
    let bytes = fs::read(path).ok()?;
    let src = String::from_utf8_lossy(&bytes);
    Some(parse_tweaks_py(&src))
}

fn read_config_in(dir: &Path, name: &str) -> serde_json::Value {
    match fs::read(dir.join(name)) {
        Ok(bytes) => {
            let trimmed = strip_utf8_bom_bytes(&bytes);
            if trimmed.iter().all(u8::is_ascii_whitespace) {
                serde_json::Value::Null
            } else {
                serde_json::from_slice(trimmed).unwrap_or_default()
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if let Some(py_name) = name.strip_suffix(".json").filter(|p| p.ends_with(".py")) {
                return read_py_config_file(&dir.join(py_name))
                    .map(|p| serde_json::Value::Object(p.values))
                    .unwrap_or_default();
            }
            if name == "gui.json" {
                return read_config_in(dir, "gui.py.json");
            }
            serde_json::Value::Null
        }
        Err(_) => serde_json::Value::Null,
    }
}

pub(crate) fn read_json(name: &str) -> serde_json::Value {
    config_dir()
        .map(|dir| read_config_in(&dir, name))
        .unwrap_or_default()
}

pub fn read_tweaks() -> serde_json::Map<String, serde_json::Value> {
    config_dir()
        .map(|dir| read_tweaks_in(&dir))
        .unwrap_or_default()
}

fn read_tweaks_in(dir: &Path) -> serde_json::Map<String, serde_json::Value> {
    match fs::read(dir.join("tweaks.json")) {
        Ok(bytes) => {
            let trimmed = strip_utf8_bom_bytes(&bytes);
            if trimmed.iter().all(u8::is_ascii_whitespace) {
                return serde_json::Map::new();
            }
            serde_json::from_slice(trimmed).unwrap_or_default()
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            read_py_config_file(&dir.join("tweaks.py"))
                .map(|p| p.values)
                .unwrap_or_default()
        }
        Err(_) => serde_json::Map::new(),
    }
}

fn is_py_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn parse_py_string_prefix(prefix: &str) -> Option<bool> {
    match prefix.as_bytes() {
        [b'r' | b'R'] | [b'r' | b'R', b'u' | b'U'] | [b'u' | b'U', b'r' | b'R'] => Some(true),
        [b'u' | b'U'] => Some(false),
        _ => None,
    }
}

fn push_py_escaped_char(out: &mut String, c: char) {
    match c {
        '\\' => out.push_str("\\\\"),
        '"' => out.push_str("\\\""),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        _ => out.push(c),
    }
}

fn is_py_token_boundary(ch: Option<char>) -> bool {
    ch.is_none_or(|c| {
        c.is_whitespace() || matches!(c, '#' | ',' | ')' | ']' | '}' | ':' | ';' | '+')
    })
}

fn skip_py_ws_and_comments(mut rest: &str) -> &str {
    loop {
        rest = rest.trim_start_matches([' ', '\t', '\r', '\n']);
        if rest.starts_with('#') {
            rest = rest.find('\n').map_or("", |idx| &rest[idx + 1..]);
            continue;
        }
        if let Some(after_slash) = rest.strip_prefix('\\')
            && let Some(after_nl) = after_slash
                .strip_prefix("\r\n")
                .or_else(|| after_slash.strip_prefix('\n'))
        {
            rest = after_nl;
            continue;
        }
        return rest;
    }
}

fn try_start_py_string(rest: &str) -> Option<std::result::Result<(bool, &str), ()>> {
    let c = rest.chars().next()?;
    if matches!(c, '\'' | '"') {
        Some(Ok((false, rest)))
    } else if c.is_ascii_alphabetic() || c == '_' {
        let ident_end = rest
            .find(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
            .unwrap_or(rest.len());
        let after = &rest[ident_end..];
        if after.starts_with(['\'', '"']) {
            match parse_py_string_prefix(&rest[..ident_end]) {
                Some(is_raw) => Some(Ok((is_raw, after))),
                None => Some(Err(())),
            }
        } else {
            None
        }
    } else {
        None
    }
}

fn consume_py_string_body<'a>(
    after_prefix: &'a str,
    is_raw: bool,
    out: &mut String,
) -> Option<&'a str> {
    let quote = char::from(after_prefix.as_bytes()[0]);
    let delim = if quote == '\'' { "'''" } else { "\"\"\"" };
    let (triple, mut body) = if let Some(after_triple) = after_prefix.strip_prefix(delim) {
        (true, after_triple)
    } else {
        (false, &after_prefix[1..])
    };

    let mut closed = false;
    while let Some(ch) = body.chars().next() {
        if triple && ch == quote {
            let run_len = body.bytes().take_while(|&b| b == quote as u8).count();
            if run_len >= 3 {
                let after_run = body[run_len..].chars().next();
                if matches!(run_len, 4 | 5) && is_py_token_boundary(after_run) {
                    for _ in 0..(run_len - 3) {
                        push_py_escaped_char(out, quote);
                    }
                    body = &body[run_len..];
                } else {
                    body = &body[3..];
                }
                closed = true;
                break;
            }
            for _ in 0..run_len {
                push_py_escaped_char(out, quote);
            }
            body = &body[run_len..];
            continue;
        } else if !triple && ch == quote {
            body = &body[1..];
            closed = true;
            break;
        } else if !triple && matches!(ch, '\n' | '\r') {
            return None;
        }

        if ch == '\\' {
            body = &body[1..];
            let next = body.chars().next()?;
            body = &body[next.len_utf8()..];
            if is_raw {
                if !triple && matches!(next, '\n' | '\r') {
                    return None;
                }
                push_py_escaped_char(out, '\\');
                push_py_escaped_char(out, next);
            } else if next == '\n' {
                // Line continuation in a non-raw Python string literal.
            } else if next == '\r' {
                body = body.strip_prefix('\n').unwrap_or(body);
            } else {
                out.push('\\');
                out.push(next);
            }
        } else {
            body = &body[ch.len_utf8()..];
            push_py_escaped_char(out, ch);
        }
    }
    closed.then_some(body)
}

fn normalize_py_tokens(src: &str) -> Option<String> {
    let mut rest = src.strip_prefix('\u{feff}').unwrap_or(src);
    let mut out = String::with_capacity(rest.len() + 8);

    while let Some(c) = rest.chars().next() {
        if let Some(start) = try_start_py_string(rest) {
            let (mut is_raw, mut after_prefix) = start.ok()?;
            out.push('"');
            loop {
                rest = consume_py_string_body(after_prefix, is_raw, &mut out)?;
                let peek = skip_py_ws_and_comments(rest);
                if let Some(next_start) = try_start_py_string(peek) {
                    let (next_raw, next_after) = next_start.ok()?;
                    is_raw = next_raw;
                    after_prefix = next_after;
                    continue;
                }
                break;
            }
            out.push('"');
            continue;
        }
        match c {
            '#' => {
                rest = rest.find('\n').map_or("", |idx| &rest[idx + 1..]);
                out.push(' ');
            }
            '\\' if rest[1..].starts_with('\n') || rest[1..].starts_with("\r\n") => {
                rest = rest[1..]
                    .strip_prefix("\r\n")
                    .or_else(|| rest[1..].strip_prefix('\n'))
                    .unwrap_or("");
                out.push(' ');
            }
            '\n' | '\r' => {
                rest = &rest[1..];
                out.push(' ');
            }
            ch if ch.is_ascii_alphabetic() || ch == '_' => {
                let ident_end = rest
                    .find(|x: char| !x.is_ascii_alphanumeric() && x != '_')
                    .unwrap_or(rest.len());
                out.push_str(&rest[..ident_end]);
                rest = &rest[ident_end..];
            }
            _ => {
                out.push(c);
                rest = &rest[c.len_utf8()..];
            }
        }
    }

    Some(out)
}

fn find_matching_delim(bytes: &[u8], start: usize) -> Option<usize> {
    let close = match bytes.get(start).copied()? {
        b'(' => b')',
        b'[' => b']',
        b'{' => b'}',
        _ => return None,
    };
    let mut stack = vec![close];
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i += 2;
                    } else if bytes[i] == b'"' {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
            }
            b'(' => {
                stack.push(b')');
                i += 1;
            }
            b'[' => {
                stack.push(b']');
                i += 1;
            }
            b'{' => {
                stack.push(b'}');
                i += 1;
            }
            b')' | b']' | b'}' => {
                if stack.pop() != Some(bytes[i]) {
                    return None;
                }
                if stack.is_empty() {
                    return Some(i);
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

fn is_single_balanced_bracket(s: &str, open: u8) -> bool {
    let bytes = s.as_bytes();
    bytes.first() == Some(&open) && find_matching_delim(bytes, 0) == Some(bytes.len() - 1)
}

fn has_top_level_byte(s: &str, target: u8) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut depth = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i += 2;
                    } else if bytes[i] == b'"' {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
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
            b if depth == 0 && b == target => return true,
            _ => i += 1,
        }
    }
    false
}

fn normalize_py_structure(src: &str) -> Option<String> {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;

    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                let start = i;
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i += 2;
                    } else if bytes[i] == b'"' {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
                out.push_str(&src[start..i.min(bytes.len())]);
            }
            b if b.is_ascii_alphabetic() || b == b'_' => {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let ident = &src[start..i];
                if matches!(ident, "set" | "frozenset") {
                    let mut look = i;
                    while look < bytes.len() && bytes[look].is_ascii_whitespace() {
                        look += 1;
                    }
                    if bytes.get(look) == Some(&b'(') {
                        let close = find_matching_delim(bytes, look)?;
                        let inner_raw = src[look + 1..close].trim();
                        if inner_raw.is_empty() {
                            out.push_str("[]");
                        } else {
                            let inner = normalize_py_structure(inner_raw)?;
                            let inner_t = inner.trim();
                            if matches!(inner_t, "[]" | "()" | "{}") {
                                out.push_str("[]");
                            } else if is_single_balanced_bracket(inner_t, b'[')
                                || is_single_balanced_bracket(inner_t, b'(')
                                || (is_single_balanced_bracket(inner_t, b'{')
                                    && !has_top_level_byte(&inner_t[1..inner_t.len() - 1], b':'))
                            {
                                out.push_str(inner_t);
                            } else {
                                out.push_str(ident);
                                out.push('(');
                                out.push_str(&inner);
                                out.push(')');
                            }
                        }
                        i = close + 1;
                        continue;
                    }
                }
                out.push_str(ident);
            }
            b'(' => {
                let after_ident = out
                    .trim_end()
                    .as_bytes()
                    .last()
                    .is_some_and(|&b| b.is_ascii_alphanumeric() || b == b'_');
                let close = find_matching_delim(bytes, i)?;
                let inner = normalize_py_structure(&src[i + 1..close])?;
                let inner_t = inner.trim();
                if !after_ident && !inner_t.is_empty() && !has_top_level_byte(inner_t, b',') {
                    out.push_str(inner_t);
                } else {
                    out.push('(');
                    out.push_str(&inner);
                    out.push(')');
                }
                i = close + 1;
            }
            _ => {
                let ch = src[i..].chars().next()?;
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }

    Some(out)
}

/// Normalize and parse a legacy Python literal expression (including Python 2 `u`/`r`
/// prefixes, `#` comments, multiline triple-quoted strings, implicit adjacent string
/// concatenation, grouping parentheses, and `set(...)` / `{...}` literals) into JSON.
pub(crate) fn parse_py_literal(src: &str) -> crate::Result<serde_json::Value> {
    let normalized = normalize_py_tokens(src)
        .and_then(|s| normalize_py_structure(&s))
        .ok_or("Invalid Python literal syntax")?;
    let lit = normalized.trim().parse::<py_literal::Value>()?;
    crate::conversion_preferences::json_value(lit)
}

fn parse_py_literal_value(src: &str) -> Option<serde_json::Value> {
    parse_py_literal(src).ok()
}

fn parse_tweaks_py(source: &str) -> ParsedPyConfig {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut out = serde_json::Map::new();
    let mut had_unparsed_assignments = false;
    let mut current = String::new();
    let mut quote: Option<(char, bool)> = None;
    let mut depth = 0usize;

    let mut flush = |buf: &mut String| {
        let stmt = buf.trim();
        if let Some((lhs, rhs)) = stmt.split_once('=') {
            let key = lhs.trim();
            let val_src = rhs.trim();
            if is_py_ident(key) && !val_src.is_empty() && !val_src.starts_with('=') {
                if let Some(val) = parse_py_literal_value(val_src) {
                    out.insert(key.to_owned(), val);
                } else {
                    had_unparsed_assignments = true;
                }
            } else if !val_src.starts_with('=') && !key.ends_with(['!', '<', '>']) {
                had_unparsed_assignments = true;
            }
        }
        buf.clear();
    };

    for line in source.lines() {
        let chars: Vec<char> = line.chars().collect();
        let mut i = 0;
        let mut escaped = false;
        while i < chars.len() {
            let c = chars[i];
            if let Some((q, triple)) = quote {
                if escaped {
                    current.push(c);
                    escaped = false;
                    i += 1;
                    continue;
                }
                if c == '\\' {
                    current.push(c);
                    escaped = true;
                    i += 1;
                    continue;
                }
                if triple && c == q {
                    let mut run_len = 1;
                    while i + run_len < chars.len() && chars[i + run_len] == q {
                        run_len += 1;
                    }
                    if run_len >= 3 {
                        let after = chars.get(i + run_len).copied();
                        let consume = if matches!(run_len, 4 | 5) && is_py_token_boundary(after) {
                            run_len
                        } else {
                            3
                        };
                        for _ in 0..consume {
                            current.push(q);
                        }
                        i += consume;
                        quote = None;
                        continue;
                    }
                    for _ in 0..run_len {
                        current.push(q);
                    }
                    i += run_len;
                    continue;
                }
                current.push(c);
                if !triple && c == q {
                    quote = None;
                }
                i += 1;
            } else {
                match c {
                    '#' => break,
                    '\'' | '"' => {
                        current.push(c);
                        if i + 2 < chars.len() && chars[i + 1] == c && chars[i + 2] == c {
                            current.push(c);
                            current.push(c);
                            i += 3;
                            quote = Some((c, true));
                        } else {
                            i += 1;
                            quote = Some((c, false));
                        }
                    }
                    '(' | '[' | '{' => {
                        depth += 1;
                        current.push(c);
                        i += 1;
                    }
                    ')' | ']' | '}' => {
                        depth = depth.saturating_sub(1);
                        current.push(c);
                        i += 1;
                    }
                    _ => {
                        current.push(c);
                        i += 1;
                    }
                }
            }
        }
        if let Some((_, true)) = quote {
            current.push('\n');
            continue;
        }
        if let Some((_, false)) = quote {
            if escaped {
                current.push('\n');
                continue;
            }
            quote = None;
            depth = 0;
            flush(&mut current);
            continue;
        }
        let trimmed_end = current.trim_end();
        if let Some(without_slash) = trimmed_end.strip_suffix('\\') {
            let new_len = without_slash.len();
            current.truncate(new_len);
            current.push(' ');
            continue;
        }
        if depth > 0 {
            current.push(' ');
            continue;
        }
        flush(&mut current);
    }
    flush(&mut current);
    ParsedPyConfig {
        values: out,
        had_unparsed_assignments,
    }
}

fn library_path_from(val: &serde_json::Value) -> Option<PathBuf> {
    val.get("library_path")?
        .as_str()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.join("metadata.db").is_file())
}

fn last_library_in(config: &Path) -> Option<PathBuf> {
    for name in ["global.py.json", "bindery.json", "calibre-rune.json"] {
        if let Some(path) = library_path_from(&read_config_in(config, name)) {
            return Some(path);
        }
    }
    None
}

pub fn last_library() -> Option<PathBuf> {
    last_library_in(&config_dir()?)
}

fn libraries_in(dir: &Path, include_bindery_fallbacks: bool) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut push_unique = |p: PathBuf| {
        if p.join("metadata.db").is_file() {
            let key = p.canonicalize().unwrap_or_else(|_| p.clone());
            if seen.insert(key) {
                out.push(p);
            }
        }
    };
    let primary = if include_bindery_fallbacks {
        last_library_in(dir)
    } else {
        library_path_from(&read_config_in(dir, "global.py.json"))
    };
    if let Some(p) = primary {
        push_unique(p);
    }
    let mut entries: Vec<(PathBuf, u64)> = read_config_in(dir, "gui.json")["library_usage_stats"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(path, count)| (PathBuf::from(path), count.as_u64().unwrap_or(0)))
        .collect();
    entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    for (p, _) in entries {
        push_unique(p);
    }
    out
}

/// Return recently opened calibre/Bindery libraries from `gui.json`'s `library_usage_stats`,
/// ordered by usage count descending and filtered to existing libraries on disk.
pub fn recent_libraries() -> Vec<PathBuf> {
    config_dir()
        .map(|dir| libraries_in(&dir, true))
        .unwrap_or_default()
}

pub fn remember(path: &Path) -> io::Result<()> {
    let dir = config_dir().ok_or_else(|| io::Error::other("No Bindery settings directory"))?;
    fs::create_dir_all(&dir)?;
    edit_config(&dir, "global.py.json", ".bindery-global.lock", |prefs| {
        prefs.insert("library_path".into(), serde_json::json!(path));
        Ok(())
    })?;
    edit_gui(&dir, |prefs| {
        let stats = prefs
            .entry("library_usage_stats")
            .or_insert_with(|| serde_json::json!({}));
        let stats = stats
            .as_object_mut()
            .ok_or_else(|| io::Error::other("Invalid library usage settings"))?;
        let key = path
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/");
        let count = stats
            .get(&key)
            .and_then(|n| n.as_u64())
            .unwrap_or(0)
            .saturating_add(1);
        stats.insert(key, count.into());
        if stats.len() > 500 {
            let mut ordered: Vec<_> = stats
                .iter()
                .map(|(path, count)| (path.clone(), count.as_u64().unwrap_or(0)))
                .collect();
            ordered.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
            for (path, _) in &ordered[500..] {
                stats.remove(path);
            }
        }
        Ok(())
    })
}

const REPLACE_FORMATS: &str = "duplicates_question_replace_formats";

const DEFAULT_INPUT_FORMAT_ORDER: &[&str] = &[
    "EPUB", "KEPUB", "AZW3", "MOBI", "KFX", "LIT", "PRC", "FB2", "DOCX", "ODT", "RTF", "HTMLZ",
    "HTML", "HTM", "XHTML", "ZIP", "TXTZ", "MD", "TXT", "PDF",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddingBooks {
    pub add_formats_to_existing: bool,
    pub automerge: String,
}

impl AddingBooks {
    pub fn load() -> Self {
        let global = read_json("global.py.json");
        let gui = read_json("gui.json");
        let automerge = match gui["automerge"].as_str() {
            Some("overwrite") => "overwrite",
            Some("new record") => "new record",
            _ => "ignore",
        };
        Self {
            add_formats_to_existing: global["add_formats_to_existing"] == true,
            automerge: automerge.to_owned(),
        }
    }

    pub fn save(&self) -> io::Result<()> {
        let dir = config_dir().ok_or_else(|| io::Error::other("No Bindery settings directory"))?;
        let mode = match self.automerge.as_str() {
            "overwrite" => "overwrite",
            "new record" => "new record",
            _ => "ignore",
        };
        edit_config(&dir, "global.py.json", ".bindery-global.lock", |prefs| {
            prefs.insert(
                "add_formats_to_existing".into(),
                self.add_formats_to_existing.into(),
            );
            Ok(())
        })?;
        edit_gui(&dir, |prefs| {
            prefs.insert("automerge".into(), mode.into());
            Ok(())
        })
    }
}

pub const DEFAULT_OUTPUT_FORMAT: &str = "EPUB";

pub fn output_format() -> String {
    let global = read_json("global.py.json");
    global["output_format"]
        .as_str()
        .and_then(bindery_formats::canonical_output_format)
        .filter(|&fmt| fmt != "oeb")
        .map(str::to_ascii_uppercase)
        .unwrap_or_else(|| DEFAULT_OUTPUT_FORMAT.to_owned())
}

pub fn set_output_format(fmt: &str) -> io::Result<()> {
    let Some(canonical) = bindery_formats::canonical_output_format(fmt).filter(|&f| f != "oeb")
    else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Unsupported output format: {}", fmt.trim()),
        ));
    };
    let dir = config_dir().ok_or_else(|| io::Error::other("No Bindery settings directory"))?;
    let upper = canonical.to_ascii_uppercase();
    edit_config(&dir, "global.py.json", ".bindery-global.lock", |prefs| {
        prefs.insert("output_format".into(), serde_json::json!(upper));
        Ok(())
    })
}

pub fn input_format_order() -> Vec<String> {
    let global = read_json("global.py.json");
    let stored: Vec<String> =
        serde_json::from_value(global["input_format_order"].clone()).unwrap_or_default();
    if stored.is_empty() {
        DEFAULT_INPUT_FORMAT_ORDER
            .iter()
            .map(|s| (*s).to_owned())
            .collect()
    } else {
        stored
    }
}

pub fn replace_duplicate_formats() -> bool {
    read_json("gui.json")[REPLACE_FORMATS]
        .as_bool()
        .unwrap_or(true)
}

pub fn set_replace_duplicate_formats(value: bool) -> io::Result<()> {
    let dir = config_dir().ok_or_else(|| io::Error::other("No Bindery settings directory"))?;
    edit_gui(&dir, |prefs| {
        prefs.insert(REPLACE_FORMATS.to_owned(), value.into());
        Ok(())
    })
}

pub fn edit_gui(
    dir: &Path,
    change: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>) -> io::Result<()>,
) -> io::Result<()> {
    edit_config(dir, "gui.json", ".bindery-gui-prefs.lock", change)
}

pub(crate) fn edit_config(
    dir: &Path,
    filename: &str,
    lock_name: &str,
    change: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>) -> io::Result<()>,
) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let _lock = config_lock(dir, lock_name)?;
    let path = dir.join(filename);
    let mut prefs = match read_json_map(&path)? {
        Some(map) => map,
        None if !path.exists() => {
            let py_fallback = filename
                .strip_suffix(".json")
                .filter(|p| p.ends_with(".py"))
                .map(|py_name| dir.join(py_name))
                .and_then(|py_path| read_py_config_file(&py_path).map(|parsed| (py_path, parsed)));
            match py_fallback {
                Some((py_path, parsed)) if parsed.had_unparsed_assignments => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "Refusing to migrate {} to {}: legacy Python config contains unparsed assignments that would be lost",
                            py_path.display(),
                            path.display()
                        ),
                    ));
                }
                Some((_, parsed)) => parsed.values,
                None => serde_json::Map::new(),
            }
        }
        None => serde_json::Map::new(),
    };
    change(&mut prefs)?;
    write_json_atomic(dir, &path, b"", &prefs)
}

fn settings_bytes(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes)
            if strip_utf8_bom_bytes(&bytes)
                .iter()
                .all(u8::is_ascii_whitespace) =>
        {
            Ok(None)
        }
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn invalid_settings(path: &Path, error: impl std::fmt::Display) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("Could not parse settings in {} — {error}", path.display()),
    )
}

fn read_json_map(path: &Path) -> io::Result<Option<serde_json::Map<String, serde_json::Value>>> {
    settings_bytes(path)?
        .map(|bytes| {
            serde_json::from_slice(strip_utf8_bom_bytes(&bytes))
                .map_err(|e| invalid_settings(path, e))
        })
        .transpose()
}

pub(crate) fn write_json_atomic(
    dir: &Path,
    path: &Path,
    prefix: &[u8],
    value: &serde_json::Map<String, serde_json::Value>,
) -> io::Result<()> {
    use std::io::Write;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    if !prefix.is_empty() {
        tmp.write_all(prefix)?;
    }
    serde_json::to_writer_pretty(tmp.as_file_mut(), value)?;
    tmp.as_file_mut().flush()?;
    tmp.as_file_mut().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}

/// Summary of a non-destructive Calibre preferences & library migration.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MigrationReport {
    pub files_migrated: Vec<String>,
    pub libraries_found: Vec<PathBuf>,
}

/// Discover existing Calibre libraries referenced by a Calibre configuration directory
/// (`global.py.json`/`global.py` `library_path` + `gui.json`/`gui.py.json`/`gui.py` `library_usage_stats`).
pub fn discover_calibre_libraries(calibre_config_dir: &Path) -> Vec<PathBuf> {
    libraries_in(calibre_config_dir, false)
}

fn migration_lock(parent: &Path, dst: &Path) -> io::Result<fs::File> {
    let filename = dst.file_name().and_then(|n| n.to_str()).unwrap_or("config");
    // Serialize imports with the same writers that save these files in the app.
    if parent.ends_with("metadata_sources")
        || matches!(filename, "customize.py.json" | "ebook_metadata_repair.json")
    {
        return acquire_path_lock("prov", dst);
    }
    if filename == "mtp_devices.json" || filename.starts_with("device_drivers_") {
        return acquire_path_lock("driver", parent);
    }
    let lock_name = match filename {
        "global.py.json" => ".bindery-global.lock".to_owned(),
        "gui.json" => ".bindery-gui-prefs.lock".to_owned(),
        "save_to_disk.py.json" => ".bindery-save-to-disk.lock".to_owned(),
        _ if parent.file_name().and_then(|n| n.to_str()) == Some("conversion")
            && let Some(stem) = filename.strip_suffix(".py") =>
        {
            format!(".bindery-{}.lock", stem.trim_end_matches("_output"))
        }
        _ => format!(".bindery-{filename}.lock"),
    };
    config_lock(parent, &lock_name)
}

fn read_conversion_map(path: &Path) -> io::Result<serde_json::Map<String, serde_json::Value>> {
    let Some(bytes) = settings_bytes(path)? else {
        return Ok(Default::default());
    };
    crate::conversion_preferences::decode_recommendations(&bytes)
        .map_err(|e| invalid_settings(path, e))
}

fn merge_json_map(
    dst: &Path,
    incoming: serde_json::Map<String, serde_json::Value>,
) -> io::Result<()> {
    let parent = dst
        .parent()
        .ok_or_else(|| io::Error::other("Invalid destination config path"))?;
    fs::create_dir_all(parent)?;
    let _lock = migration_lock(parent, dst)?;
    let mut merged = read_json_map(dst)?.unwrap_or_default();
    // Preserve all Calibre keys (including unknown keys for backwards compatibility),
    // with imported Calibre preferences updating matching keys cleanly.
    merged.extend(incoming);
    write_json_atomic(parent, dst, b"", &merged)
}

fn merge_json_object_file(src: &Path, dst: &Path) -> io::Result<bool> {
    let Some(incoming) = read_json_map(src)? else {
        return Ok(false);
    };
    merge_json_map(dst, incoming)?;
    Ok(true)
}

fn merge_conversion_file(src: &Path, dst: &Path) -> io::Result<bool> {
    let incoming = read_conversion_map(src)?;
    if incoming.is_empty() {
        return Ok(false);
    }
    let parent = dst
        .parent()
        .ok_or_else(|| io::Error::other("Invalid destination conversion config path"))?;
    fs::create_dir_all(parent)?;
    let _lock = migration_lock(parent, dst)?;
    let mut merged = read_conversion_map(dst)?;
    merged.extend(incoming);
    write_json_atomic(parent, dst, b"json:", &merged)?;
    Ok(true)
}

fn settings_files(dir: &Path, prefix: &str, suffix: &str) -> io::Result<Vec<String>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry?;
        if let Ok(name) = entry.file_name().into_string()
            && name.starts_with(prefix)
            && name.ends_with(suffix)
            && entry.file_type()?.is_file()
        {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// Non-destructively migrate Calibre preferences into a Bindery configuration directory.
/// Leaves `source_calibre_dir` completely untouched and preserves unknown Calibre keys
/// so migrated files remain backwards-compatible with Calibre.
pub fn migrate_calibre_preferences(
    source_calibre_dir: &Path,
    dest_bindery_dir: &Path,
) -> io::Result<MigrationReport> {
    if !source_calibre_dir.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "Calibre settings folder not found: {}",
                source_calibre_dir.display()
            ),
        ));
    }
    let libraries_found = discover_calibre_libraries(source_calibre_dir);
    let same_dir = dest_bindery_dir.exists()
        && same_file::is_same_file(source_calibre_dir, dest_bindery_dir).unwrap_or(false);
    if same_dir {
        return Ok(MigrationReport {
            files_migrated: Vec::new(),
            libraries_found,
        });
    }
    fs::create_dir_all(dest_bindery_dir)?;
    let mut files_migrated = Vec::new();

    // 1. Core top-level JSON preference files (with legacy `*.py` fallbacks).
    for (json_name, py_fallback) in [
        ("global.py.json", Some("global.py")),
        ("gui.json", None),
        ("gui.py.json", Some("gui.py")),
        ("save_to_disk.py.json", Some("save_to_disk.py")),
        ("customize.py.json", Some("customize.py")),
        ("mtp_devices.json", None),
        ("search_replace_queries.json", None),
    ] {
        let src_json = source_calibre_dir.join(json_name);
        let dst_json = dest_bindery_dir.join(json_name);
        if src_json.exists() {
            if merge_json_object_file(&src_json, &dst_json)? {
                files_migrated.push(json_name.to_owned());
            }
        } else if let Some(py_name) = py_fallback {
            let src_py = source_calibre_dir.join(py_name);
            if src_py.is_file()
                && let Some(parsed) = read_py_config_file(&src_py)
                && !parsed.values.is_empty()
            {
                merge_json_map(&dst_json, parsed.values)?;
                files_migrated.push(format!("{json_name} (from {py_name})"));
            }
        }
    }

    // 2. Tweaks (`tweaks.json`, or migrate legacy `tweaks.py` into `tweaks.json`).
    let src_tweaks_json = source_calibre_dir.join("tweaks.json");
    if src_tweaks_json.is_file() {
        if merge_json_object_file(&src_tweaks_json, &dest_bindery_dir.join("tweaks.json"))? {
            files_migrated.push("tweaks.json".into());
        }
    } else if source_calibre_dir.join("tweaks.py").is_file() {
        let parsed = read_tweaks_in(source_calibre_dir);
        if !parsed.is_empty() {
            merge_json_map(&dest_bindery_dir.join("tweaks.json"), parsed)?;
            files_migrated.push("tweaks.json (from tweaks.py)".into());
        }
    }

    // 3. All active conversion preference files (supports modern `json:` and legacy Python literals).
    for name in settings_files(&source_calibre_dir.join("conversion"), "", ".py")? {
        let rel = format!("conversion/{name}");
        if merge_conversion_file(
            &source_calibre_dir.join("conversion").join(&name),
            &dest_bindery_dir.join("conversion").join(&name),
        )? {
            files_migrated.push(rel);
        }
    }

    // 4. Device drivers (`*.py.json` plus legacy `*.py` fallbacks) and metadata sources.
    for (folder, prefix, suffix) in [
        ("", "device_drivers_", ".py.json"),
        ("metadata_sources", "", ".json"),
    ] {
        for name in settings_files(&source_calibre_dir.join(folder), prefix, suffix)? {
            let rel = if folder.is_empty() {
                name
            } else {
                format!("{folder}/{name}")
            };
            if merge_json_object_file(&source_calibre_dir.join(&rel), &dest_bindery_dir.join(&rel))?
            {
                files_migrated.push(rel);
            }
        }
    }
    for py_name in settings_files(source_calibre_dir, "device_drivers_", ".py")? {
        let json_name = format!("{py_name}.json");
        if source_calibre_dir.join(&json_name).exists() {
            continue;
        }
        if let Some(parsed) = read_py_config_file(&source_calibre_dir.join(&py_name))
            && !parsed.values.is_empty()
        {
            merge_json_map(&dest_bindery_dir.join(&json_name), parsed.values)?;
            files_migrated.push(format!("{json_name} (from {py_name})"));
        }
    }

    // 5. Supported plugin settings and wireless content-server port file, if present.
    for plugin_rel in [
        "plugins/ebook_metadata_repair.json",
        "plugins/xteink_wifi.json",
    ] {
        let src_plugin = source_calibre_dir.join(plugin_rel);
        if merge_json_object_file(&src_plugin, &dest_bindery_dir.join(plugin_rel))? {
            files_migrated.push(plugin_rel.into());
        }
    }
    let src_server_cfg = source_calibre_dir.join("server-config.txt");
    let dst_server_cfg = dest_bindery_dir.join("server-config.txt");
    if src_server_cfg.is_file() && !dst_server_cfg.exists() {
        fs::copy(&src_server_cfg, &dst_server_cfg)?;
        files_migrated.push("server-config.txt".into());
    }

    Ok(MigrationReport {
        files_migrated,
        libraries_found,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn adding_books_and_input_format_order_roundtrip() {
        if !crate::run_with_isolated_config(
            "preferences::tests::adding_books_and_input_format_order_roundtrip",
            "BINDERY_PREFS_ROUNDTRIP_CHILD",
        ) {
            return;
        }
        let dir = config_dir().unwrap();
        fs::create_dir_all(&dir).unwrap();
        // Seed unrelated keys to verify they are preserved.
        fs::write(
            dir.join("global.py.json"),
            r#"{"unrelated_global": 42, "input_format_order": []}"#,
        )
        .unwrap();
        fs::write(dir.join("gui.json"), r#"{"unrelated_gui": "keep"}"#).unwrap();

        // Empty stored input_format_order falls back to DEFAULT_INPUT_FORMAT_ORDER.
        assert_eq!(
            input_format_order(),
            DEFAULT_INPUT_FORMAT_ORDER
                .iter()
                .map(|s| (*s).to_owned())
                .collect::<Vec<_>>()
        );
        // Populated input_format_order in global.py.json is honored on read.
        fs::write(
            dir.join("global.py.json"),
            r#"{"unrelated_global": 42, "input_format_order": ["AZW3", "EPUB", "MOBI"]}"#,
        )
        .unwrap();
        assert_eq!(input_format_order(), vec!["AZW3", "EPUB", "MOBI"]);

        set_replace_duplicate_formats(false).unwrap();
        let prefs = AddingBooks {
            add_formats_to_existing: true,
            automerge: "overwrite".into(),
        };
        prefs.save().unwrap();
        assert_eq!(AddingBooks::load(), prefs);
        assert!(
            !replace_duplicate_formats(),
            "AddingBooks::save must not overwrite duplicates_question_replace_formats"
        );

        let global: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join("global.py.json")).unwrap()).unwrap();
        let gui: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join("gui.json")).unwrap()).unwrap();
        assert_eq!(global["unrelated_global"], 42);
        assert_eq!(gui["unrelated_gui"], "keep");
    }

    #[test]
    fn empty_config_env_vars_and_empty_json_files_and_library_path_parity() {
        let child = "BINDERY_PREFS_PARITY_CHILD";
        if env::var_os(child).is_none() {
            let cfg = tempfile::tempdir().unwrap();
            let status = Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "preferences::tests::empty_config_env_vars_and_empty_json_files_and_library_path_parity",
                    "--nocapture",
                ])
                .env(child, "1")
                .env("BINDERY_CONFIG_DIRECTORY", "")
                .env("CALIBRE_CONFIG_DIRECTORY", cfg.path())
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        // Empty BINDERY_CONFIG_DIRECTORY must fall through to CALIBRE_CONFIG_DIRECTORY.
        let dir = config_dir().unwrap();
        assert!(!dir.as_os_str().is_empty());

        // 0-byte and whitespace-only JSON files are treated as `{}`; corrupt JSON errors.
        fs::write(dir.join("empty.json"), b"").unwrap();
        edit_config(&dir, "empty.json", ".empty.lock", |m| {
            m.insert("k".into(), serde_json::json!(1));
            Ok(())
        })
        .unwrap();
        assert_eq!(read_json("empty.json")["k"], 1);

        fs::write(dir.join("ws.json"), b"  \n\t ").unwrap();
        edit_config(&dir, "ws.json", ".ws.lock", |m| {
            m.insert("k".into(), serde_json::json!(2));
            Ok(())
        })
        .unwrap();
        assert_eq!(read_json("ws.json")["k"], 2);

        fs::write(dir.join("corrupt.json"), b"{bad").unwrap();
        assert!(edit_config(&dir, "corrupt.json", ".corrupt.lock", |_| Ok(())).is_err());

        // remember() writes library_path to global.py.json preserving unknown keys;
        // last_library() prefers global.py.json over stale bindery.json.
        let lib_a = tempfile::tempdir().unwrap();
        let lib_b = tempfile::tempdir().unwrap();
        crate::create(lib_a.path()).unwrap();
        crate::create(lib_b.path()).unwrap();
        fs::write(
            dir.join("bindery.json"),
            serde_json::to_vec(&serde_json::json!({"library_path": lib_a.path()})).unwrap(),
        )
        .unwrap();
        fs::write(dir.join("global.py.json"), r#"{"keep_me": true}"#).unwrap();

        // Fallback to bindery.json when global.py.json has no library_path or an empty one.
        assert_eq!(last_library().as_deref(), Some(lib_a.path()));
        fs::write(
            dir.join("global.py.json"),
            r#"{"library_path": "", "keep_me": true}"#,
        )
        .unwrap();
        assert_eq!(last_library().as_deref(), Some(lib_a.path()));

        remember(lib_b.path()).unwrap();
        assert_eq!(last_library().as_deref(), Some(lib_b.path()));
        let global = read_json("global.py.json");
        assert_eq!(global["keep_me"], true);
        assert_eq!(
            global["library_path"],
            lib_b.path().to_string_lossy().as_ref()
        );

        // Exported edit_gui preserves unknown keys.
        edit_gui(&dir, |prefs| {
            prefs.insert("custom_gui_key".into(), serde_json::json!("ok"));
            Ok(())
        })
        .unwrap();
        let gui = read_json("gui.json");
        assert_eq!(gui["custom_gui_key"], "ok");
        assert!(gui["library_usage_stats"].is_object());
    }

    #[test]
    fn read_tweaks_prefers_json_and_falls_back_to_legacy_tweaks_py() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("tweaks.py"),
            r#"
#: Calibre legacy tweaks
# Full-line comment
author_sort_copy_method = 'copy'  # inline comment
author_use_surname_prefixes = True
author_name_copywords = [
    'agency',  # comment inside list
    'studio #1',
]
per_language_title_sort_articles = {
    'eng': ('A\\s+', 'The\\s+'),
}
multiline_text = '''line1
line2'''
# Unparseable expression should be ignored cleanly
bad_expr = some_func(1, 2)
save_template_title_series_sorting = "strictly_alphabetic"
"#,
        )
        .unwrap();
        let tweaks = read_tweaks_in(dir.path());
        assert_eq!(tweaks["author_sort_copy_method"], "copy");
        assert_eq!(tweaks["author_use_surname_prefixes"], true);
        assert_eq!(
            tweaks["author_name_copywords"],
            serde_json::json!(["agency", "studio #1"])
        );
        assert_eq!(
            tweaks["per_language_title_sort_articles"]["eng"],
            serde_json::json!(["A\\s+", "The\\s+"])
        );
        assert_eq!(tweaks["multiline_text"], "line1\nline2");
        assert_eq!(
            tweaks["save_template_title_series_sorting"],
            "strictly_alphabetic"
        );
        assert!(!tweaks.contains_key("bad_expr"));

        // When tweaks.json exists, it takes precedence over tweaks.py.
        fs::write(
            dir.path().join("tweaks.json"),
            r#"{"author_sort_copy_method": "invert"}"#,
        )
        .unwrap();
        let from_json = read_tweaks_in(dir.path());
        assert_eq!(from_json["author_sort_copy_method"], "invert");
        assert!(!from_json.contains_key("save_template_title_series_sorting"));
    }

    #[test]
    fn output_format_roundtrip_validates_and_preserves_other_global_keys() {
        if !crate::run_with_isolated_config(
            "preferences::tests::output_format_roundtrip_validates_and_preserves_other_global_keys",
            "BINDERY_OUTPUT_FMT_CHILD",
        ) {
            return;
        }
        let dir = config_dir().unwrap();
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("global.py.json"),
            r#"{"calibre_custom_flag": "keep_me"}"#,
        )
        .unwrap();

        assert_eq!(output_format(), DEFAULT_OUTPUT_FORMAT);
        assert!(set_output_format("oeb").is_err());
        assert!(set_output_format("lrf").is_err());
        assert!(set_output_format("tpz").is_err());

        set_output_format("pdf").unwrap();
        assert_eq!(output_format(), "PDF");
        set_output_format("kepub").unwrap();
        assert_eq!(output_format(), "KEPUB");
        let global = read_json("global.py.json");
        assert_eq!(global["output_format"], "KEPUB");
        assert_eq!(global["calibre_custom_flag"], "keep_me");
    }

    #[test]
    fn migration_preserves_malformed_local_preferences() {
        for (name, incoming) in [
            ("gui.json", r#"{"incoming":true}"#),
            ("conversion/look_and_feel.py", r#"json:{"incoming":true}"#),
        ] {
            let root = tempfile::tempdir().unwrap();
            let src = root.path().join("calibre");
            let dst = root.path().join("bindery");
            for dir in [&src, &dst] {
                fs::create_dir_all(dir.join(name).parent().unwrap()).unwrap();
            }
            fs::write(src.join(name), incoming).unwrap();
            let original = br#"{"local":true,"broken":"#;
            fs::write(dst.join(name), original).unwrap();

            let error = migrate_calibre_preferences(&src, &dst).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(fs::read(dst.join(name)).unwrap(), original);
        }
    }

    #[test]
    fn migrate_calibre_preferences_copies_all_configs_converts_legacy_tweaks_and_discovers_libraries()
     {
        if !crate::run_with_isolated_config(
            "preferences::tests::migrate_calibre_preferences_copies_all_configs_converts_legacy_tweaks_and_discovers_libraries",
            "BINDERY_MIGRATE_CALIBRE_CHILD",
        ) {
            return;
        }
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("calibre-cfg");
        let dst = config_dir().unwrap();
        let lib_a = work.path().join("Calibre Library");
        let lib_b = work.path().join("Archive Library");
        crate::create(&lib_a).unwrap();
        crate::create(&lib_b).unwrap();

        fs::create_dir_all(src.join("conversion")).unwrap();
        fs::create_dir_all(src.join("metadata_sources")).unwrap();
        fs::create_dir_all(src.join("plugins")).unwrap();

        let global_bytes = serde_json::to_vec_pretty(&serde_json::json!({
            "library_path": lib_a,
            "output_format": "azw3",
            "input_format_order": ["KEPUB", "EPUB", "MOBI"],
            "add_formats_to_existing": true,
            "unknown_calibre_setting": [1, 2, 3]
        }))
        .unwrap();
        fs::write(src.join("global.py.json"), &global_bytes).unwrap();
        fs::write(
            src.join("gui.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "automerge": "overwrite",
                "duplicates_question_replace_formats": false,
                "library_usage_stats": {
                    lib_a.to_string_lossy().to_string(): 12,
                    lib_b.to_string_lossy().to_string(): 5,
                    "/nonexistent/calibre/library": 99
                },
                "custom_gui_state": {"split": 0.4}
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            src.join("save_to_disk.py.json"),
            r#"{"save_template": "{author}/{title}", "formats": "epub"}"#,
        )
        .unwrap();
        fs::write(
            src.join("customize.py.json"),
            r#"{"disabled_plugins": ["Google Images"]}"#,
        )
        .unwrap();
        fs::write(src.join("tweaks.py"), "author_sort_copy_method = 'copy'\n").unwrap();
        // Legacy Python-dict format for conversion/look_and_feel.py
        fs::write(
            src.join("conversion/look_and_feel.py"),
            "{'smarten_punctuation': True, 'extra_css': 'p { margin: 0; }', 'legacy_keep': 7}\n",
        )
        .unwrap();
        fs::write(
            src.join("conversion/search_and_replace.py"),
            r#"json:{"sr1_search": "foo", "sr1_replace": "bar"}"#,
        )
        .unwrap();
        fs::write(
            src.join("conversion/pdf_output.py"),
            r#"json:{"paper_size": "a4", "pdf_page_margin_left": 0.0, "pdf_page_margin_right": 0.0, "pdf_page_margin_top": 0.0, "pdf_page_margin_bottom": 0.0, "pdf_default_font_size": 32.0}"#,
        )
        .unwrap();
        fs::write(
            src.join("device_drivers_KOBOTOUCH.py.json"),
            r#"{"upload_covers": true, "format_map": ["kepub", "epub"]}"#,
        )
        .unwrap();
        fs::write(
            src.join("metadata_sources/global.json"),
            r#"{"max_tags": 12, "append_comments": true}"#,
        )
        .unwrap();
        fs::write(
            src.join("metadata_sources/Amazon.com.json"),
            r#"{"domain": "co.uk"}"#,
        )
        .unwrap();
        fs::write(
            src.join("mtp_devices.json"),
            r#"{"format_map": ["epub", "pdf"]}"#,
        )
        .unwrap();
        fs::write(
            src.join("plugins/ebook_metadata_repair.json"),
            r#"{"google_key": "test-key"}"#,
        )
        .unwrap();
        fs::write(
            src.join("plugins/xteink_wifi.json"),
            r#"{"endpoint": "http://192.168.1.50"}"#,
        )
        .unwrap();

        let report = migrate_calibre_preferences(&src, &dst).unwrap();
        assert!(report.files_migrated.contains(&"global.py.json".into()));
        assert!(report.files_migrated.contains(&"gui.json".into()));
        assert!(
            report
                .files_migrated
                .contains(&"save_to_disk.py.json".into())
        );
        assert!(report.files_migrated.contains(&"customize.py.json".into()));
        assert!(
            report
                .files_migrated
                .iter()
                .any(|f| f.starts_with("tweaks.json"))
        );
        assert!(
            report
                .files_migrated
                .contains(&"conversion/look_and_feel.py".into())
        );
        assert!(
            report
                .files_migrated
                .contains(&"conversion/search_and_replace.py".into())
        );
        assert!(
            report
                .files_migrated
                .contains(&"conversion/pdf_output.py".into())
        );
        assert!(
            report
                .files_migrated
                .contains(&"device_drivers_KOBOTOUCH.py.json".into())
        );
        assert!(
            report
                .files_migrated
                .contains(&"metadata_sources/global.json".into())
        );
        assert!(
            report
                .files_migrated
                .contains(&"metadata_sources/Amazon.com.json".into())
        );
        assert!(report.files_migrated.contains(&"mtp_devices.json".into()));
        assert!(
            report
                .files_migrated
                .contains(&"plugins/ebook_metadata_repair.json".into())
        );
        assert!(
            report
                .files_migrated
                .contains(&"plugins/xteink_wifi.json".into())
        );
        assert_eq!(report.libraries_found, vec![lib_a, lib_b]);

        // Source Calibre files must remain byte-for-byte untouched.
        assert_eq!(fs::read(src.join("global.py.json")).unwrap(), global_bytes);

        // Migrated preferences load cleanly through Bindery APIs and keep unknown Calibre keys.
        assert_eq!(output_format(), "AZW3");
        assert_eq!(input_format_order(), vec!["KEPUB", "EPUB", "MOBI"]);
        assert_eq!(
            AddingBooks::load(),
            AddingBooks {
                add_formats_to_existing: true,
                automerge: "overwrite".into(),
            }
        );
        assert!(!replace_duplicate_formats());
        assert_eq!(
            read_json("global.py.json")["unknown_calibre_setting"],
            serde_json::json!([1, 2, 3])
        );
        assert_eq!(read_json("gui.json")["custom_gui_state"]["split"], 0.4);
        assert_eq!(read_tweaks()["author_sort_copy_method"], "copy");
        let conv = crate::conversion_preferences::Defaults::load()
            .unwrap()
            .convert_options()
            .unwrap();
        assert!(conv.smarten_punctuation);
        assert_eq!(conv.extra_css.as_deref(), Some("p { margin: 0; }"));
        assert_eq!(conv.search_replace.len(), 1);
        assert_eq!(conv.search_replace[0].0, "foo");
        assert_eq!(conv.search_replace[0].1, "bar");
        assert_eq!(conv.pdf_margin, Some(0.0));
        // Calibre stores pdf_default_font_size in CSS px (32px -> 24pt), and migration
        // keeps the original 32px on disk so re-migration is idempotent and Calibre-compatible.
        assert_eq!(conv.pdf_font_size, Some(24.0));
        let migrated_pdf = crate::conversion_preferences::decode_recommendations(
            &fs::read(dst.join("conversion/pdf_output.py")).unwrap(),
        )
        .unwrap();
        assert_eq!(migrated_pdf["pdf_default_font_size"], 32.0);
        migrate_calibre_preferences(&src, &dst).unwrap();
        let conv2 = crate::conversion_preferences::Defaults::load()
            .unwrap()
            .convert_options()
            .unwrap();
        assert_eq!(conv2.pdf_font_size, Some(24.0));
    }

    #[test]
    fn parse_tweaks_py_handles_raw_and_unicode_triple_quoted_strings() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("tweaks.py"),
            r#"
raw_single = r'''line1\n\d+
line2'''
raw_double = r"""C:\Users\Books\n
second"""
uni_single = u'''hello\nworld'''
uni_double = u"""tab\there
next"""
"#,
        )
        .unwrap();
        let tweaks = read_tweaks_in(dir.path());
        assert_eq!(tweaks["raw_single"], "line1\\n\\d+\nline2");
        assert_eq!(tweaks["raw_double"], "C:\\Users\\Books\\n\nsecond");
        assert_eq!(tweaks["uni_single"], "hello\nworld");
        assert_eq!(tweaks["uni_double"], "tab\there\nnext");

        // Concatenated string expressions with unescaped closing quotes must be rejected.
        assert!(parse_py_literal_value("r'a' + r'b'").is_none());
        assert!(parse_py_literal_value("r\"a\" + r\"b\"").is_none());
        assert!(parse_py_literal_value("'''a''' + '''b'''").is_none());
        assert!(parse_py_literal_value("\"\"\"a\"\"\" + \"\"\"b\"\"\"").is_none());
        assert_eq!(
            parse_py_literal_value(r"r'a\'b'"),
            Some(serde_json::Value::String(r"a\'b".into()))
        );
        assert_eq!(
            parse_py_literal_value("'''it's ok'''"),
            Some(serde_json::Value::String("it's ok".into()))
        );

        // Nested raw/unicode/triple-quoted strings in containers (stock Calibre tweaks.py).
        assert_eq!(
            parse_py_literal_value(
                r#"{"eng": (r'A\s+', R'The\s+', u'An\\s+'), "fra": [ru"L'\s*", UR'Le\s+', '''a
b''']}"#
            ),
            Some(serde_json::json!({
                "eng": ["A\\s+", "The\\s+", "An\\s+"],
                "fra": ["L'\\s*", "Le\\s+", "a\nb"],
            }))
        );
        // Invalid duplicate prefixes and trailing odd backslashes in raw strings must be rejected.
        for bad in [
            "rr'x'",
            "uu'x'",
            "RR\"x\"",
            "UU'x'",
            r"r'a\'",
            r"r'a\\\'",
            r"r'''a\'''",
            "r'unclosed",
        ] {
            assert!(parse_py_literal_value(bad).is_none(), "{bad}");
        }
        assert_eq!(
            parse_py_literal_value(r"r'a\\'"),
            Some(serde_json::Value::String(r"a\\".into()))
        );
    }

    #[test]
    fn bindery_state_locks_and_fts_never_pollute_calibre_config_dir() {
        let child = "BINDERY_STATE_ISOLATION_CHILD";
        if env::var_os(child).is_none() {
            let work = tempfile::tempdir().unwrap();
            let fake_home = work.path().join("home");
            let cal_cfg = work.path().join("calibre-cfg");
            fs::create_dir_all(&fake_home).unwrap();
            fs::create_dir_all(&cal_cfg).unwrap();
            let status = Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "preferences::tests::bindery_state_locks_and_fts_never_pollute_calibre_config_dir",
                    "--nocapture",
                ])
                .env(child, "1")
                .env_remove("BINDERY_CONFIG_DIRECTORY")
                .env("CALIBRE_CONFIG_DIRECTORY", &cal_cfg)
                .env("HOME", &fake_home)
                .env("XDG_CONFIG_HOME", fake_home.join(".config"))
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let cal_dir = config_dir().unwrap();
        let state_dir = bindery_state_dir();
        assert_ne!(cal_dir, state_dir);

        // Writing config prefs + conversion prefs + FTS index must not drop lock/index files in cal_dir.
        set_output_format("EPUB").unwrap();
        crate::conversion_preferences::Defaults::save_preferences(
            true,
            crate::conversion_preferences::PdfPageSize::Letter,
        )
        .unwrap();
        let lib_dir = tempfile::tempdir().unwrap();
        crate::create(lib_dir.path()).unwrap();
        let src = tempfile::tempdir().unwrap();
        let txt = src.path().join("note.txt");
        fs::write(&txt, "Constellation Orion").unwrap();
        crate::add(
            lib_dir.path(),
            &txt,
            &crate::Import {
                title: "Sky".into(),
                authors: vec!["Stargazer".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let res = crate::full_text::search(lib_dir.path(), "Orion", false).unwrap();
        assert_eq!(res.hits.len(), 1);

        assert!(!cal_dir.join("rune-full-text").exists());
        assert!(!cal_dir.join(".bindery-global.lock").exists());
        assert!(!cal_dir.join(".bindery-gui-prefs.lock").exists());
        assert!(
            !cal_dir
                .join("conversion")
                .join(".bindery-look_and_feel.lock")
                .exists()
        );
        assert!(state_dir.join("rune-full-text").is_dir());
        assert!(state_dir.join("locks").is_dir());
    }

    #[test]
    fn canonicalize_for_lock_matches_before_and_after_directory_creation() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("nested/sub/global.py.json");
        let before = canonicalize_for_lock(&target);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, b"{}").unwrap();
        let after = canonicalize_for_lock(&target);
        assert_eq!(before, after);

        let bare = canonicalize_for_lock(Path::new("nonexistent-catalogue-lock.json"));
        assert_eq!(
            bare,
            Path::new(".")
                .canonicalize()
                .unwrap()
                .join("nonexistent-catalogue-lock.json")
        );

        let missing_dotdot = dir.path().join("missing/sub/../file.json");
        let missing_direct = dir.path().join("missing/file.json");
        assert_eq!(
            canonicalize_for_lock(&missing_dotdot),
            canonicalize_for_lock(&missing_direct)
        );

        let tmp_missing_dotdot = PathBuf::from("/tmp/bindery-missing-catalogue/sub/../file.json");
        let tmp_missing_direct = PathBuf::from("/tmp/bindery-missing-catalogue/file.json");
        assert_eq!(
            canonicalize_for_lock(&tmp_missing_dotdot),
            canonicalize_for_lock(&tmp_missing_direct)
        );

        // Tail `..` climbing above the missing directory into the canonicalized ancestor.
        let climb = dir.path().join("missing/../../sibling.json");
        let expected_climb = dir
            .path()
            .canonicalize()
            .unwrap()
            .parent()
            .unwrap()
            .join("sibling.json");
        assert_eq!(canonicalize_for_lock(&climb), expected_climb);
    }

    #[test]
    fn migrate_calibre_preferences_copies_921_sr_queries_and_conversion_files() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("calibre_src");
        let dst = dir.path().join("bindery_dst");
        fs::create_dir_all(src.join("conversion")).unwrap();
        fs::write(
            src.join("search_replace_queries.json"),
            r#"{"Fix": {"search_field": "title", "search_mode": "Character match", "search_for": "a", "replace_with": "b"}}"#,
        )
        .unwrap();
        for (file, body) in [
            (
                "mobi_output.py",
                r#"json:{"personal_doc": "[PDOC]", "share_not_sync": true}"#,
            ),
            ("azw3_output.py", r#"json:{"share_not_sync": false}"#),
            (
                "kepub_output.py",
                r#"json:{"kepub_prefer_justification": true}"#,
            ),
            ("pdf_input.py", r#"json:{"pdf_engine": "images"}"#),
            ("docx_output.py", r#"json:{"docx_page_size": "a4"}"#),
        ] {
            fs::write(src.join("conversion").join(file), body).unwrap();
        }

        let report = migrate_calibre_preferences(&src, &dst).unwrap();
        for expected in [
            "search_replace_queries.json",
            "conversion/mobi_output.py",
            "conversion/azw3_output.py",
            "conversion/kepub_output.py",
            "conversion/pdf_input.py",
            "conversion/docx_output.py",
        ] {
            assert!(
                report.files_migrated.iter().any(|f| f == expected),
                "missing migrated file {expected} in {:?}",
                report.files_migrated
            );
            assert!(dst.join(expected).is_file(), "not written: {expected}");
        }
    }

    #[test]
    fn parse_tweaks_py_handles_bom_trailing_triple_quotes_line_cont_concat_and_sets() {
        let src = concat!(
            "\u{feff}",
            "bom_first = 'ok'\n",
            "quoted = \"\"\"say \"hi\"\"\"\"\n",
            "single_quoted = '''it's 'ok''''\n",
            "cont_in_container = (\n",
            "    'hello \\\n",
            "world',\n",
            ")\n",
            "implicit_concat = (\n",
            "    'alpha'\n",
            "    # comment between adjacent strings\n",
            "    'beta'\n",
            ")\n",
            "implicit_tuple = (\n",
            "    'one'\n",
            "    'two',\n",
            ")\n",
            "disabled_plugins = set([u'Google', u'ISBNdb'])\n",
            "empty_set = set()\n",
            "brace_set = {'x', 'y'}\n",
            "nested_sets = {'a': set((1, 2)), 'b': frozenset(['z'])}\n",
        );
        let parsed = parse_tweaks_py(src);
        assert!(!parsed.had_unparsed_assignments);
        let parsed = parsed.values;
        assert_eq!(parsed["bom_first"], "ok");
        assert_eq!(parsed["quoted"], "say \"hi\"");
        assert_eq!(parsed["single_quoted"], "it's 'ok'");
        assert_eq!(
            parsed["cont_in_container"],
            serde_json::json!(["hello world"])
        );
        assert_eq!(parsed["implicit_concat"], "alphabeta");
        assert_eq!(parsed["implicit_tuple"], serde_json::json!(["onetwo"]));
        assert_eq!(
            parsed["disabled_plugins"],
            serde_json::json!(["Google", "ISBNdb"])
        );
        assert_eq!(parsed["empty_set"], serde_json::json!([]));
        assert_eq!(parsed["brace_set"], serde_json::json!(["x", "y"]));
        assert_eq!(
            parsed["nested_sets"],
            serde_json::json!({"a": [1, 2], "b": ["z"]})
        );
    }

    #[test]
    fn edit_config_refuses_lossy_py_to_json_migration_on_unparsed_assignments() {
        let dir = tempfile::tempdir().unwrap();
        let py_path = dir.path().join("global.py");
        let json_path = dir.path().join("global.py.json");
        fs::write(
            &py_path,
            concat!(
                "# legacy Calibre config\n",
                "import cPickle\n",
                "output_format = 'EPUB'\n",
                "plugins = cPickle.loads('...')\n",
            ),
        )
        .unwrap();

        // Read fallback stays tolerant and extracts parseable literal values.
        let read = read_config_in(dir.path(), "global.py.json");
        assert_eq!(read["output_format"], "EPUB");

        // Write migration must fail and leave global.py.json absent so global.py is not shadowed.
        let err = edit_config(dir.path(), "global.py.json", ".global.lock", |prefs| {
            prefs.insert("output_format".into(), serde_json::json!("AZW3"));
            Ok(())
        })
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("unparsed assignments"), "{err}");
        assert!(!json_path.exists());

        // Subscript/augmented assignments also flag had_unparsed_assignments.
        let sub = parse_tweaks_py("a = 1\ncfg['k'] = 2\n");
        assert!(sub.had_unparsed_assignments);
        assert_eq!(sub.values["a"], 1);

        // Once a valid .py.json already exists, edits proceed normally.
        fs::write(&json_path, r#"{"output_format": "EPUB"}"#).unwrap();
        edit_config(dir.path(), "global.py.json", ".global.lock", |prefs| {
            prefs.insert("output_format".into(), serde_json::json!("AZW3"));
            Ok(())
        })
        .unwrap();
        assert_eq!(
            read_config_in(dir.path(), "global.py.json")["output_format"],
            "AZW3"
        );

        // Clean legacy .py with only parseable literals migrates cleanly.
        let clean_dir = tempfile::tempdir().unwrap();
        fs::write(
            clean_dir.path().join("global.py"),
            "# comment\noutput_format = 'MOBI'\nadd_formats_to_existing = True\n",
        )
        .unwrap();
        edit_config(
            clean_dir.path(),
            "global.py.json",
            ".global.lock",
            |prefs| {
                prefs.insert("output_format".into(), serde_json::json!("EPUB"));
                Ok(())
            },
        )
        .unwrap();
        let migrated = read_config_in(clean_dir.path(), "global.py.json");
        assert_eq!(migrated["output_format"], "EPUB");
        assert_eq!(migrated["add_formats_to_existing"], true);
    }

    #[test]
    fn legacy_py_config_fallback_and_dynamic_conversion_migration() {
        if !crate::run_with_isolated_config(
            "preferences::tests::legacy_py_config_fallback_and_dynamic_conversion_migration",
            "BINDERY_LEGACY_PY_FALLBACK_CHILD",
        ) {
            return;
        }
        let work = tempfile::tempdir().unwrap();
        let lib_a = work.path().join("LibA");
        let lib_b = work.path().join("LibB");
        crate::create(&lib_a).unwrap();
        crate::create(&lib_b).unwrap();

        // 1. Legacy .py files in active config dir work transparently via read_json/last_library/recent_libraries.
        let cfg = config_dir().unwrap();
        fs::create_dir_all(&cfg).unwrap();
        fs::write(
            cfg.join("global.py"),
            format!(
                "\u{feff}library_path = u'{}'\noutput_format = u'pdf'\nadd_formats_to_existing = True\nkeep_legacy = 99\n",
                lib_a.to_string_lossy().replace('\\', "\\\\")
            ),
        )
        .unwrap();
        fs::write(
            cfg.join("gui.py"),
            format!(
                "automerge = u'overwrite'\nlibrary_usage_stats = {{u'{}': 7}}\n",
                lib_b.to_string_lossy().replace('\\', "\\\\")
            ),
        )
        .unwrap();

        assert_eq!(last_library().as_deref(), Some(lib_a.as_path()));
        assert_eq!(output_format(), "PDF");
        assert_eq!(
            AddingBooks::load(),
            AddingBooks {
                add_formats_to_existing: true,
                automerge: "overwrite".into(),
            }
        );
        assert_eq!(recent_libraries(), vec![lib_a.clone(), lib_b]);

        // Editing global.py.json when only global.py existed preserves legacy keys.
        set_output_format("EPUB").unwrap();
        let written_global = read_json("global.py.json");
        assert_eq!(written_global["output_format"], "EPUB");
        assert_eq!(written_global["keep_legacy"], 99);

        // 2. Migration migrates legacy *.py fallbacks, gui.py.json, and all conversion/*.py files.
        let src = work.path().join("legacy_calibre");
        let dst = work.path().join("migrated_bindery");
        fs::create_dir_all(src.join("conversion")).unwrap();
        fs::write(
            src.join("global.py"),
            format!(
                "library_path = u'{}'\noutput_format = u'azw3'\n",
                lib_a.to_string_lossy().replace('\\', "\\\\")
            ),
        )
        .unwrap();
        fs::write(
            src.join("save_to_disk.py"),
            "template = u'{author}/{title}'\nsingle_dir = True\n",
        )
        .unwrap();
        fs::write(
            src.join("customize.py"),
            "disabled_plugins = set([u'Google', u'Edelweiss'])\n",
        )
        .unwrap();
        fs::write(src.join("gui.py.json"), r#"{"separate_cover_flow": true}"#).unwrap();
        fs::write(
            src.join("device_drivers_KINDLE2.py"),
            "format_map = [u'azw3', u'mobi']\n",
        )
        .unwrap();
        for extra_conv in [
            "epub_output.py",
            "structure_detection.py",
            "toc.py",
            "heuristics.py",
            "txt_input.py",
            "txt_output.py",
            "fb2_output.py",
            "comic_input.py",
            "htmlz_output.py",
        ] {
            fs::write(
                src.join("conversion").join(extra_conv),
                format!("json:{{\"migrated\": \"{extra_conv}\"}}"),
            )
            .unwrap();
        }

        let report = migrate_calibre_preferences(&src, &dst).unwrap();
        assert_eq!(report.libraries_found, vec![lib_a]);
        assert!(dst.join("global.py.json").is_file());
        assert!(dst.join("save_to_disk.py.json").is_file());
        assert!(dst.join("customize.py.json").is_file());
        assert!(dst.join("gui.py.json").is_file());
        assert!(dst.join("device_drivers_KINDLE2.py.json").is_file());
        let migrated_cust: serde_json::Value =
            serde_json::from_slice(&fs::read(dst.join("customize.py.json")).unwrap()).unwrap();
        assert_eq!(
            migrated_cust["disabled_plugins"],
            serde_json::json!(["Google", "Edelweiss"])
        );
        for extra_conv in [
            "epub_output.py",
            "structure_detection.py",
            "toc.py",
            "heuristics.py",
            "txt_input.py",
            "txt_output.py",
            "fb2_output.py",
            "comic_input.py",
            "htmlz_output.py",
        ] {
            let rel = format!("conversion/{extra_conv}");
            assert!(
                report.files_migrated.contains(&rel),
                "missing {rel} in {:?}",
                report.files_migrated
            );
            assert!(dst.join(&rel).is_file());
        }
    }
}
