//! Calibre-compatible preferences for online metadata and cover download sources.
use crate::Providers;
pub use crate::listings::amazon_suffix;
use crate::state::acquire_path_lock;
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub const SOURCES: &[&str] = &[
    "Amazon.com",
    "Google",
    "Open Library",
    "Google Images",
    "Edelweiss",
    "Kindle hi-res covers",
];

pub const AMAZON_DOMAINS: &[&str] = &[
    "com", "uk", "de", "fr", "ca", "jp", "it", "es", "in", "au", "br", "nl", "cn", "mx", "se",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MetadataSourcePrefs {
    pub sources: BTreeMap<String, bool>,
    pub amazon_domain: String,
}

fn is_default_enabled(name: &str) -> bool {
    !matches!(name, "Google Images" | "Edelweiss")
}

pub(crate) fn is_plugin_enabled(config: &Value, name: &str) -> bool {
    let contains = |key: &str| {
        config
            .get(key)
            .and_then(|v| v.as_array().or_else(|| v["__value__"].as_array()))
            .is_some_and(|list| list.iter().any(|entry| entry == name))
    };
    contains("enabled_plugins") || (!contains("disabled_plugins") && is_default_enabled(name))
}

impl Default for MetadataSourcePrefs {
    fn default() -> Self {
        Self::from_config(&Value::Null, &Value::Null)
    }
}

impl MetadataSourcePrefs {
    pub fn load(providers: &Providers) -> Self {
        Self::from_config(
            &providers.prefs(Path::new("customize.py.json")),
            &providers.prefs(Path::new("metadata_sources/Amazon.com.json")),
        )
    }

    fn from_config(customize: &Value, amazon: &Value) -> Self {
        let mut sources = BTreeMap::new();
        for &name in SOURCES {
            sources.insert(name.to_owned(), is_plugin_enabled(customize, name));
        }

        let amazon_domain = amazon["domain"]
            .as_str()
            .filter(|d| AMAZON_DOMAINS.contains(d))
            .unwrap_or("com")
            .to_owned();

        Self {
            sources,
            amazon_domain,
        }
    }

    pub fn save(&self, providers: &Providers) -> Result<(), String> {
        if !AMAZON_DOMAINS.contains(&self.amazon_domain.as_str()) {
            return Err(format!("Unsupported Amazon region: {}", self.amazon_domain));
        }

        // 1. Update customize.py.json (Calibre plugin enable/disable sets)
        edit_json_object(&providers.config.join("customize.py.json"), |obj| {
            let mut enabled = read_string_set(obj.get("enabled_plugins"));
            let mut disabled = read_string_set(obj.get("disabled_plugins"));
            for &name in SOURCES {
                let on = self.sources.get(name).copied().unwrap_or(false);
                let default_on = is_default_enabled(name);
                if on {
                    disabled.remove(name);
                    if !default_on {
                        enabled.insert(name.to_owned());
                    } else {
                        enabled.remove(name);
                    }
                } else {
                    enabled.remove(name);
                    if default_on {
                        disabled.insert(name.to_owned());
                    } else {
                        disabled.remove(name);
                    }
                }
            }
            obj.insert("enabled_plugins".into(), write_calibre_set(&enabled));
            obj.insert("disabled_plugins".into(), write_calibre_set(&disabled));
        })?;

        // 2. Update metadata_sources/Amazon.com.json (preserving other keys like use_mobi_asin)
        edit_json_object(
            &providers.config.join("metadata_sources/Amazon.com.json"),
            |obj| {
                obj.insert("domain".into(), Value::from(self.amazon_domain.clone()));
            },
        )?;

        Ok(())
    }
}

fn read_string_set(value: Option<&Value>) -> BTreeSet<String> {
    value
        .and_then(|v| v.as_array().or_else(|| v["__value__"].as_array()))
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn write_calibre_set(items: &BTreeSet<String>) -> Value {
    let list: Vec<Value> = items.iter().cloned().map(Value::from).collect();
    calibre_set_value(list)
}

fn calibre_set_value(list: Vec<Value>) -> Value {
    json!({
        "__class__": "set",
        "__value__": list
    })
}

fn strip_utf8_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes)
}

fn py_fallback_path(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_str()?;
    let stem = name.strip_suffix(".py.json")?;
    Some(path.with_file_name(format!("{stem}.py")))
}

fn read_py_fallback(path: &Path) -> Result<Option<(PathBuf, ParsedPyConfig)>, String> {
    let Some(py_path) = py_fallback_path(path) else {
        return Ok(None);
    };
    match fs::read_to_string(&py_path) {
        Ok(src) => Ok(Some((py_path, parse_py_config(&src)))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

pub(crate) fn read_prefs_value(path: &Path) -> Value {
    match fs::read(path) {
        Ok(bytes) => {
            let body = strip_utf8_bom(&bytes);
            if !body.iter().all(u8::is_ascii_whitespace) {
                return serde_json::from_slice(body).unwrap_or_default();
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Value::Null,
    }
    read_py_fallback(path)
        .ok()
        .flatten()
        .map(|(_, parsed)| Value::Object(parsed.values))
        .unwrap_or_default()
}

fn read_json_object_inner(
    path: &Path,
    reject_lossy_py_migration: bool,
) -> Result<Map<String, Value>, String> {
    let fallback = || match read_py_fallback(path)? {
        Some((py_path, parsed)) if reject_lossy_py_migration && parsed.had_unparsed_assignments => {
            Err(format!(
                "Refusing to migrate {} to {}: legacy Python config contains unparsed assignments that would be lost",
                py_path.display(),
                path.display()
            ))
        }
        Some((_, parsed)) => Ok(parsed.values),
        None => Ok(Map::new()),
    };
    match fs::read(path) {
        Ok(bytes) => {
            let body = strip_utf8_bom(&bytes);
            if body.iter().all(u8::is_ascii_whitespace) {
                return fallback();
            }
            serde_json::from_slice(body)
                .map_err(|e| format!("Invalid JSON in {}: {e}", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => fallback(),
        Err(e) => Err(e.to_string()),
    }
}

pub(crate) fn read_json_object(path: &Path) -> Result<Map<String, Value>, String> {
    read_json_object_inner(path, false)
}

pub(crate) fn edit_json_object(
    path: &Path,
    change: impl FnOnce(&mut Map<String, Value>),
) -> Result<(), String> {
    let dir = path
        .parent()
        .ok_or_else(|| "Missing configuration directory".to_owned())?;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let _lock = acquire_path_lock("prov", path).map_err(|e| e.to_string())?;
    let mut obj = read_json_object_inner(path, true)?;
    change(&mut obj);
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    serde_json::to_writer_pretty(tmp.as_file_mut(), &obj).map_err(|e| e.to_string())?;
    tmp.flush().map_err(|e| e.to_string())?;
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}

fn parse_py_string_prefix(prefix: &str) -> Option<bool> {
    match prefix.as_bytes() {
        [b'r' | b'R'] | [b'r' | b'R', b'u' | b'U'] | [b'u' | b'U', b'r' | b'R'] => Some(true),
        [b'u' | b'U'] => Some(false),
        _ => None,
    }
}

struct PyParser<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> PyParser<'a> {
    fn new(src: &'a str) -> Self {
        let src = src.strip_prefix('\u{feff}').unwrap_or(src);
        Self { src, pos: 0 }
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        Some(c)
    }

    fn starts_with(&self, s: &str) -> bool {
        self.rest().starts_with(s)
    }

    fn skip_comment(&mut self) {
        if self.peek() == Some('#') {
            while let Some(c) = self.peek() {
                if c == '\n' {
                    break;
                }
                self.bump();
            }
        }
    }

    fn skip_ws(&mut self, allow_newlines: bool) {
        loop {
            match self.peek() {
                Some(' ' | '\t' | '\r') => {
                    self.bump();
                }
                Some('\n') if allow_newlines => {
                    self.bump();
                }
                Some('#') => {
                    self.skip_comment();
                }
                Some('\\') if self.starts_with("\\\n") => {
                    self.pos += 2;
                }
                Some('\\') if self.starts_with("\\\r\n") => {
                    self.pos += 3;
                }
                _ => break,
            }
        }
    }

    fn skip_top_separators(&mut self, at_line_start: &mut bool) -> bool {
        loop {
            if *at_line_start {
                let line_start = self.pos;
                while matches!(self.peek(), Some(' ' | '\t' | '\r')) {
                    self.bump();
                }
                match self.peek() {
                    Some('\n') => {
                        self.bump();
                        continue;
                    }
                    Some('#') => {
                        self.skip_comment();
                        if self.peek() == Some('\n') {
                            self.bump();
                        }
                        continue;
                    }
                    None => return false,
                    _ => return self.pos > line_start,
                }
            } else {
                self.skip_ws(false);
                match self.peek() {
                    Some(';') => {
                        self.bump();
                    }
                    Some('\n') => {
                        self.bump();
                        *at_line_start = true;
                    }
                    _ => return false,
                }
            }
        }
    }

    fn read_ident(&mut self) -> Option<&'a str> {
        let start = self.pos;
        let first = self.peek()?;
        if !first.is_ascii_alphabetic() && first != '_' {
            return None;
        }
        self.bump();
        while let Some(c) = self.peek() {
            if c.is_ascii_alphanumeric() || c == '_' {
                self.bump();
            } else {
                break;
            }
        }
        Some(&self.src[start..self.pos])
    }

    fn skip_string(&mut self) {
        let Some(quote) = self.bump() else {
            return;
        };
        let triple = self.peek() == Some(quote)
            && self
                .rest()
                .as_bytes()
                .get(1)
                .is_some_and(|&b| b == quote as u8);
        if triple {
            self.pos += 2;
        }
        while let Some(c) = self.peek() {
            if triple {
                if c == quote {
                    let count = self
                        .rest()
                        .bytes()
                        .take_while(|&b| b == quote as u8)
                        .count();
                    if count >= 3 {
                        self.pos += if count <= 5 { count } else { 3 };
                        return;
                    }
                }
            } else if c == quote {
                self.bump();
                return;
            } else if c == '\n' {
                return;
            }
            if c == '\\' {
                self.bump();
                self.bump();
            } else {
                self.bump();
            }
        }
    }

    fn skip_statement(&mut self, stop_at_semicolon: bool) -> bool {
        let mut depth = 0usize;
        let mut saw_assignment = false;
        let mut prev = None;
        while let Some(c) = self.peek() {
            match c {
                '#' => {
                    self.skip_comment();
                    prev = None;
                }
                '\'' | '"' => {
                    self.skip_string();
                    prev = None;
                }
                '(' | '[' | '{' => {
                    depth += 1;
                    self.bump();
                    prev = Some(c);
                }
                ')' | ']' | '}' => {
                    depth = depth.saturating_sub(1);
                    self.bump();
                    prev = Some(c);
                }
                '\\' if self.starts_with("\\\n") => {
                    self.pos += 2;
                    prev = None;
                }
                '\\' if self.starts_with("\\\r\n") => {
                    self.pos += 3;
                    prev = None;
                }
                '\n' if depth == 0 => {
                    self.bump();
                    break;
                }
                ';' if depth == 0 && stop_at_semicolon => {
                    self.bump();
                    break;
                }
                '=' if depth == 0 => {
                    if self.starts_with("==") {
                        self.pos += 2;
                    } else {
                        if !matches!(prev, Some('!' | '<' | '>' | '=')) {
                            saw_assignment = true;
                        }
                        self.bump();
                    }
                    prev = Some('=');
                }
                _ => {
                    self.bump();
                    prev = Some(c);
                }
            }
        }
        saw_assignment
    }

    fn parse_hex_escape(&mut self, len: usize) -> Option<char> {
        let slice = self.rest().get(..len)?;
        if !slice.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let code = u32::from_str_radix(slice, 16).ok()?;
        let ch = char::from_u32(code)?;
        self.pos += len;
        Some(ch)
    }

    fn parse_single_string(&mut self, is_raw: bool) -> Option<String> {
        let quote = self.bump()?;
        if !matches!(quote, '\'' | '"') {
            return None;
        }
        let triple = self.peek() == Some(quote)
            && self
                .rest()
                .as_bytes()
                .get(1)
                .is_some_and(|&b| b == quote as u8);
        if triple {
            self.pos += 2;
        }
        let mut out = String::new();
        while let Some(c) = self.peek() {
            if triple {
                if c == quote {
                    let count = self
                        .rest()
                        .bytes()
                        .take_while(|&b| b == quote as u8)
                        .count();
                    if count >= 3 {
                        if count <= 5 {
                            for _ in 0..(count - 3) {
                                out.push(quote);
                            }
                            self.pos += count;
                        } else {
                            self.pos += 3;
                        }
                        return Some(out);
                    }
                }
            } else if c == quote {
                self.bump();
                return Some(out);
            } else if matches!(c, '\n' | '\r') {
                return None;
            }
            if c == '\\' {
                self.bump();
                let next = self.bump()?;
                if is_raw {
                    out.push('\\');
                    out.push(next);
                } else {
                    match next {
                        '\\' => out.push('\\'),
                        '\'' => out.push('\''),
                        '"' => out.push('"'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'a' => out.push('\x07'),
                        'b' => out.push('\x08'),
                        'f' => out.push('\x0c'),
                        'v' => out.push('\x0b'),
                        '\n' => {}
                        '\r' => {
                            if self.peek() == Some('\n') {
                                self.bump();
                            }
                        }
                        'x' => out.push(self.parse_hex_escape(2)?),
                        'u' => out.push(self.parse_hex_escape(4)?),
                        'U' => out.push(self.parse_hex_escape(8)?),
                        '0'..='7' => {
                            let mut val = next as u32 - '0' as u32;
                            for _ in 0..2 {
                                if let Some(d @ '0'..='7') = self.peek() {
                                    val = val * 8 + (d as u32 - '0' as u32);
                                    self.bump();
                                } else {
                                    break;
                                }
                            }
                            out.push(char::from_u32(val)?);
                        }
                        other => {
                            out.push('\\');
                            out.push(other);
                        }
                    }
                }
            } else {
                self.bump();
                out.push(c);
            }
        }
        None
    }

    fn parse_string_sequence(&mut self, first_raw: bool, in_container: bool) -> Option<String> {
        let mut out = self.parse_single_string(first_raw)?;
        loop {
            let saved = self.pos;
            self.skip_ws(in_container);
            let next_raw = match self.peek() {
                Some('\'' | '"') => Some(false),
                Some(c) if c.is_ascii_alphabetic() || c == '_' => {
                    let ident = self.read_ident()?;
                    if matches!(self.peek(), Some('\'' | '"')) {
                        parse_py_string_prefix(ident)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(is_raw) = next_raw {
                out.push_str(&self.parse_single_string(is_raw)?);
            } else {
                self.pos = saved;
                break;
            }
        }
        Some(out)
    }

    fn parse_number(&mut self) -> Option<Value> {
        let start = self.pos;
        if matches!(self.peek(), Some('-' | '+')) {
            self.bump();
        }
        let mut has_digit = false;
        let mut is_float = false;
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                has_digit = true;
                self.bump();
            } else if c == '_' {
                self.bump();
            } else {
                break;
            }
        }
        if self.peek() == Some('.') {
            is_float = true;
            self.bump();
            while let Some(c) = self.peek() {
                if c.is_ascii_digit() {
                    has_digit = true;
                    self.bump();
                } else if c == '_' {
                    self.bump();
                } else {
                    break;
                }
            }
        }
        if !has_digit {
            return None;
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            is_float = true;
            self.bump();
            if matches!(self.peek(), Some('-' | '+')) {
                self.bump();
            }
            let mut exp_digit = false;
            while let Some(c) = self.peek() {
                if c.is_ascii_digit() {
                    exp_digit = true;
                    self.bump();
                } else if c == '_' {
                    self.bump();
                } else {
                    break;
                }
            }
            if !exp_digit {
                return None;
            }
        }
        let raw = self.src[start..self.pos].replace('_', "");
        let token = raw.strip_prefix('+').unwrap_or(&raw);
        if is_float {
            let n = token.parse::<f64>().ok()?;
            serde_json::Number::from_f64(n).map(Value::Number)
        } else if let Ok(n) = token.parse::<i64>() {
            Some(Value::from(n))
        } else {
            token.parse::<u64>().ok().map(Value::from)
        }
    }

    fn parse_list(&mut self) -> Option<Vec<Value>> {
        self.bump(); // '['
        let mut items = Vec::new();
        loop {
            self.skip_ws(true);
            if self.peek() == Some(']') {
                self.bump();
                return Some(items);
            }
            items.push(self.parse_expr(true)?);
            self.skip_ws(true);
            match self.peek() {
                Some(',') => {
                    self.bump();
                }
                Some(']') => {
                    self.bump();
                    return Some(items);
                }
                _ => return None,
            }
        }
    }

    fn parse_paren_or_tuple(&mut self) -> Option<Value> {
        self.bump(); // '('
        self.skip_ws(true);
        if self.peek() == Some(')') {
            self.bump();
            return Some(Value::Array(Vec::new()));
        }
        let first = self.parse_expr(true)?;
        self.skip_ws(true);
        if self.peek() == Some(')') {
            self.bump();
            return Some(first);
        }
        if self.peek() != Some(',') {
            return None;
        }
        self.bump();
        let mut items = vec![first];
        loop {
            self.skip_ws(true);
            if self.peek() == Some(')') {
                self.bump();
                return Some(Value::Array(items));
            }
            items.push(self.parse_expr(true)?);
            self.skip_ws(true);
            match self.peek() {
                Some(',') => {
                    self.bump();
                }
                Some(')') => {
                    self.bump();
                    return Some(Value::Array(items));
                }
                _ => return None,
            }
        }
    }

    fn parse_dict_or_set(&mut self) -> Option<Value> {
        self.bump(); // '{'
        self.skip_ws(true);
        if self.peek() == Some('}') {
            self.bump();
            return Some(Value::Object(Map::new()));
        }
        let first = self.parse_expr(true)?;
        self.skip_ws(true);
        if self.peek() == Some(':') {
            self.bump();
            let first_key = first.as_str()?.to_owned();
            let first_val = self.parse_expr(true)?;
            let mut map = Map::new();
            map.insert(first_key, first_val);
            loop {
                self.skip_ws(true);
                match self.peek() {
                    Some(',') => {
                        self.bump();
                        self.skip_ws(true);
                        if self.peek() == Some('}') {
                            self.bump();
                            return Some(Value::Object(map));
                        }
                        let k = self.parse_expr(true)?.as_str()?.to_owned();
                        self.skip_ws(true);
                        if self.bump() != Some(':') {
                            return None;
                        }
                        let v = self.parse_expr(true)?;
                        map.insert(k, v);
                    }
                    Some('}') => {
                        self.bump();
                        return Some(Value::Object(map));
                    }
                    _ => return None,
                }
            }
        } else {
            let mut items = vec![first];
            loop {
                self.skip_ws(true);
                match self.peek() {
                    Some(',') => {
                        self.bump();
                        self.skip_ws(true);
                        if self.peek() == Some('}') {
                            self.bump();
                            return Some(calibre_set_value(items));
                        }
                        items.push(self.parse_expr(true)?);
                    }
                    Some('}') => {
                        self.bump();
                        return Some(calibre_set_value(items));
                    }
                    _ => return None,
                }
            }
        }
    }

    fn parse_expr(&mut self, in_container: bool) -> Option<Value> {
        self.skip_ws(in_container);
        match self.peek()? {
            '\'' | '"' => self
                .parse_string_sequence(false, in_container)
                .map(Value::String),
            '[' => self.parse_list().map(Value::Array),
            '(' => self.parse_paren_or_tuple(),
            '{' => self.parse_dict_or_set(),
            '-' | '+' | '0'..='9' => self.parse_number(),
            c if c.is_ascii_alphabetic() || c == '_' => {
                let ident = self.read_ident()?;
                if matches!(self.peek(), Some('\'' | '"')) {
                    let is_raw = parse_py_string_prefix(ident)?;
                    return self
                        .parse_string_sequence(is_raw, in_container)
                        .map(Value::String);
                }
                match ident {
                    "None" => Some(Value::Null),
                    "True" => Some(Value::Bool(true)),
                    "False" => Some(Value::Bool(false)),
                    "set" => {
                        self.skip_ws(in_container);
                        if self.bump() != Some('(') {
                            return None;
                        }
                        self.skip_ws(true);
                        if self.peek() == Some(')') {
                            self.bump();
                            return Some(calibre_set_value(Vec::new()));
                        }
                        let arg = self.parse_expr(true)?;
                        self.skip_ws(true);
                        if self.bump() != Some(')') {
                            return None;
                        }
                        let items = match arg {
                            Value::Array(list) => list,
                            Value::Object(mut map)
                                if map.get("__class__").and_then(Value::as_str) == Some("set") =>
                            {
                                map.remove("__value__")
                                    .and_then(|v| match v {
                                        Value::Array(list) => Some(list),
                                        _ => None,
                                    })
                                    .unwrap_or_default()
                            }
                            _ => return None,
                        };
                        Some(calibre_set_value(items))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

struct ParsedPyConfig {
    values: Map<String, Value>,
    had_unparsed_assignments: bool,
}

fn parse_py_config(source: &str) -> ParsedPyConfig {
    let mut values = Map::new();
    let mut had_unparsed_assignments = false;
    let mut parser = PyParser::new(source);
    let mut at_line_start = true;
    loop {
        let indented = parser.skip_top_separators(&mut at_line_start);
        if parser.peek().is_none() {
            break;
        }
        if indented {
            if parser.skip_statement(false) {
                had_unparsed_assignments = true;
            }
            at_line_start = parser.pos == 0 || parser.src.as_bytes()[parser.pos - 1] == b'\n';
            continue;
        }
        let stmt_start = parser.pos;
        let mut parsed_assignment = false;
        let first_ident = parser.read_ident();
        if let Some(key) = first_ident {
            parser.skip_ws(false);
            if parser.peek() == Some('=') && !parser.starts_with("==") {
                parser.bump();
                if let Some(val) = parser.parse_expr(false) {
                    parser.skip_ws(false);
                    if matches!(parser.peek(), None | Some('\n' | ';')) {
                        values.insert(key.to_owned(), val);
                        match parser.peek() {
                            Some('\n') => {
                                parser.bump();
                                at_line_start = true;
                            }
                            Some(';') => {
                                parser.bump();
                                at_line_start = false;
                            }
                            _ => {
                                at_line_start = true;
                            }
                        }
                        parsed_assignment = true;
                    }
                }
                if !parsed_assignment {
                    had_unparsed_assignments = true;
                }
            }
        }
        if !parsed_assignment {
            parser.pos = stmt_start;
            let is_compound = matches!(
                first_ident,
                Some(
                    "if" | "elif"
                        | "else"
                        | "for"
                        | "while"
                        | "def"
                        | "class"
                        | "try"
                        | "except"
                        | "finally"
                        | "with"
                        | "match"
                        | "case"
                        | "async"
                )
            );
            if parser.skip_statement(!is_compound) {
                had_unparsed_assignments = true;
            }
            at_line_start = parser.pos == 0 || parser.src.as_bytes()[parser.pos - 1] == b'\n';
        }
    }
    ParsedPyConfig {
        values,
        had_unparsed_assignments,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::DummyWire;
    use std::sync::Arc;
    use std::time::Duration;

    fn offline_providers(dir: &tempfile::TempDir) -> Providers {
        Providers {
            wire: Arc::new(DummyWire),
            cache: dir.path().join("cache"),
            config: dir.path().join("config"),
            now: Arc::new(std::time::SystemTime::now),
            sleep: Arc::new(|_: Duration| {}),
        }
    }

    #[test]
    fn metadata_source_prefs_roundtrip_calibre_json_schema() {
        let dir = tempfile::tempdir().unwrap();
        let providers = offline_providers(&dir);
        fs::create_dir_all(providers.config.join("metadata_sources")).unwrap();
        fs::write(
            providers.config.join("metadata_sources/Amazon.com.json"),
            r#"{"use_mobi_asin": true}"#,
        )
        .unwrap();
        fs::write(
            providers.config.join("metadata_sources/global.json"),
            r#"{"max_tags": 12, "append_comments": true}"#,
        )
        .unwrap();

        let mut prefs = MetadataSourcePrefs::load(&providers);
        assert_eq!(prefs.amazon_domain, "com");
        assert_eq!(prefs.sources.get("Amazon.com"), Some(&true));
        assert_eq!(prefs.sources.get("Edelweiss"), Some(&false));

        prefs.sources.insert("Edelweiss".into(), true);
        prefs.sources.insert("Google".into(), false);
        prefs.amazon_domain = "uk".into();
        prefs.save(&providers).unwrap();

        let reloaded = MetadataSourcePrefs::load(&providers);
        assert_eq!(reloaded, prefs);
        // Untouched Calibre keys in Amazon.com.json and global.json remain intact.
        let amazon: Value = serde_json::from_slice(
            &fs::read(providers.config.join("metadata_sources/Amazon.com.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(amazon["use_mobi_asin"], true);
        let global: Value = serde_json::from_slice(
            &fs::read(providers.config.join("metadata_sources/global.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(global["max_tags"], 12);
        assert_eq!(global["append_comments"], true);

        // Lock files must live in Bindery's state dir, never inside the config dir.
        for dir_to_check in [
            providers.config.clone(),
            providers.config.join("metadata_sources"),
        ] {
            for entry in fs::read_dir(&dir_to_check).unwrap() {
                let name = entry.unwrap().file_name().to_string_lossy().into_owned();
                assert!(
                    !name.ends_with(".lock"),
                    "unexpected lock file in config dir: {name}"
                );
            }
        }

        // Verify Calibre set encoding in customize.py.json
        let raw: Value =
            serde_json::from_slice(&fs::read(providers.config.join("customize.py.json")).unwrap())
                .unwrap();
        assert_eq!(raw["enabled_plugins"]["__class__"], "set");
        assert_eq!(raw["enabled_plugins"]["__value__"], json!(["Edelweiss"]));
        assert_eq!(raw["disabled_plugins"]["__class__"], "set");
        assert_eq!(raw["disabled_plugins"]["__value__"], json!(["Google"]));

        // Invalid existing JSON must fail rather than clobbering the file.
        let bad = providers.config.join("customize.py.json");
        fs::write(&bad, b"{corrupt").unwrap();
        assert!(prefs.save(&providers).is_err());
        assert_eq!(fs::read(&bad).unwrap(), b"{corrupt");
    }

    #[test]
    fn amazon_cn_domain_load_and_save() {
        let dir = tempfile::tempdir().unwrap();
        let providers = offline_providers(&dir);

        let mut prefs = MetadataSourcePrefs::load(&providers);
        prefs.amazon_domain = "cn".into();
        prefs.save(&providers).unwrap();

        let reloaded = MetadataSourcePrefs::load(&providers);
        assert_eq!(reloaded.amazon_domain, "cn");
    }

    #[test]
    fn edit_json_object_treats_empty_and_whitespace_files_as_empty_object() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty.json");
        fs::write(&empty, b"").unwrap();
        edit_json_object(&empty, |obj| {
            obj.insert("domain".into(), Value::from("cn"));
        })
        .unwrap();
        let parsed: Value = serde_json::from_slice(&fs::read(&empty).unwrap()).unwrap();
        assert_eq!(parsed, json!({ "domain": "cn" }));

        let ws = dir.path().join("whitespace.json");
        fs::write(&ws, b" \n\t\r\n ").unwrap();
        edit_json_object(&ws, |obj| {
            obj.insert("max_tags".into(), Value::from(15));
        })
        .unwrap();
        let parsed: Value = serde_json::from_slice(&fs::read(&ws).unwrap()).unwrap();
        assert_eq!(parsed, json!({ "max_tags": 15 }));

        let corrupt = dir.path().join("corrupt.json");
        fs::write(&corrupt, b"   {not valid").unwrap();
        assert!(edit_json_object(&corrupt, |_| {}).is_err());
        assert_eq!(fs::read(&corrupt).unwrap(), b"   {not valid");
    }

    #[test]
    fn customize_py_fallback_handles_bom_unicode_prefixes_sets_and_migration() {
        let dir = tempfile::tempdir().unwrap();
        let providers = offline_providers(&dir);
        fs::create_dir_all(&providers.config).unwrap();

        // Legacy Calibre customize.py with UTF-8 BOM, comments,
        // Python 2 u'...' prefixes, multiline set([...]), and third-party plugin entries
        // (all assignments cleanly parseable -> lossless migration allowed).
        let legacy_py = "\u{feff}# customization for calibre\n\
            ### Begin group: DEFAULT\n\
            disabled_plugins = set([\n\
                u'Google', # built-in disabled\n\
                u'ThirdPartyDisabled',\n\
            ])\n\
            enabled_plugins = set([u'Edelweiss', u\"ThirdPartyEnabled\"])\n";
        fs::write(providers.config.join("customize.py"), legacy_py).unwrap();

        let prefs = MetadataSourcePrefs::load(&providers);
        assert_eq!(prefs.sources.get("Google"), Some(&false));
        assert_eq!(prefs.sources.get("Edelweiss"), Some(&true));
        assert_eq!(prefs.sources.get("Amazon.com"), Some(&true));

        // Saving migrates to customize.py.json while preserving untouched third-party plugins.
        let mut updated = prefs;
        updated.sources.insert("Amazon.com".into(), false);
        updated.save(&providers).unwrap();

        let written: Value =
            serde_json::from_slice(&fs::read(providers.config.join("customize.py.json")).unwrap())
                .unwrap();
        assert_eq!(
            written["disabled_plugins"]["__value__"],
            json!(["Amazon.com", "Google", "ThirdPartyDisabled"])
        );
        assert_eq!(
            written["enabled_plugins"]["__value__"],
            json!(["Edelweiss", "ThirdPartyEnabled"])
        );

        // Once customize.py.json exists (even with UTF-8 BOM), it takes precedence over customize.py.
        fs::write(
            providers.config.join("customize.py.json"),
            "\u{feff}{\"disabled_plugins\":{\"__class__\":\"set\",\"__value\":[]},\"enabled_plugins\":{\"__class__\":\"set\",\"__value\":[]}}",
        )
        .unwrap();
        let from_json = MetadataSourcePrefs::load(&providers);
        assert_eq!(from_json.sources.get("Google"), Some(&true));
        assert_eq!(from_json.sources.get("Edelweiss"), Some(&false));

        // Empty/whitespace customize.py.json falls back to customize.py.
        fs::write(providers.config.join("customize.py.json"), " \n\t ").unwrap();
        let from_fallback = MetadataSourcePrefs::load(&providers);
        assert_eq!(from_fallback.sources.get("Google"), Some(&false));
        assert_eq!(from_fallback.sources.get("Edelweiss"), Some(&true));
    }

    #[test]
    fn customize_py_with_cpickle_reads_tolerantly_but_refuses_lossy_write_migration() {
        let dir = tempfile::tempdir().unwrap();
        let providers = offline_providers(&dir);
        fs::create_dir_all(&providers.config).unwrap();

        let legacy_py = "\u{feff}# customization for calibre\n\
            plugins = cPickle.loads('(dp1\\nS\\'DeDRM\\'\\np2\\n.')\n\
            plugin_customization = cPickle.loads('(dp1\\n.')\n\
            filetype_mapping = cPickle.loads('(dp1\\n.')\n\
            disabled_plugins = set([u'Google'])\n\
            enabled_plugins = set([u'Edelweiss'])\n";
        let py_path = providers.config.join("customize.py");
        let json_path = providers.config.join("customize.py.json");
        let amazon_path = providers.config.join("metadata_sources/Amazon.com.json");
        fs::write(&py_path, legacy_py).unwrap();

        // Read fallback remains tolerant and extracts parseable settings.
        let prefs = MetadataSourcePrefs::load(&providers);
        assert_eq!(prefs.sources.get("Google"), Some(&false));
        assert_eq!(prefs.sources.get("Edelweiss"), Some(&true));
        assert_eq!(prefs.sources.get("Amazon.com"), Some(&true));
        let obj = read_json_object(&json_path).unwrap();
        assert_eq!(obj["disabled_plugins"]["__value__"], json!(["Google"]));

        // Write migration must refuse to shadow customize.py with a truncated customize.py.json.
        let mut updated = prefs;
        updated.sources.insert("Amazon.com".into(), false);
        let err = updated.save(&providers).unwrap_err();
        assert!(err.contains("customize.py"), "unexpected error: {err}");
        assert!(!json_path.exists());
        assert!(!amazon_path.exists());
        assert_eq!(fs::read_to_string(&py_path).unwrap(), legacy_py);

        // Even with an empty/whitespace customize.py.json, reads stay tolerant and writes refuse.
        fs::write(&json_path, " \n\t ").unwrap();
        let from_fallback = MetadataSourcePrefs::load(&providers);
        assert_eq!(from_fallback.sources.get("Google"), Some(&false));
        assert_eq!(from_fallback.sources.get("Edelweiss"), Some(&true));
        assert!(updated.save(&providers).is_err());
        assert_eq!(fs::read_to_string(&json_path).unwrap(), " \n\t ");

        // Once a valid customize.py.json already exists, edits succeed without consulting customize.py.
        fs::write(
            &json_path,
            r#"{"plugins":{"DeDRM":"/path/to/plugin.zip"},"disabled_plugins":{"__class__":"set","__value":["Google"]},"enabled_plugins":{"__class__":"set","__value":["Edelweiss"]}}"#,
        )
        .unwrap();
        updated.save(&providers).unwrap();
        let written: Value = serde_json::from_slice(&fs::read(&json_path).unwrap()).unwrap();
        assert_eq!(written["plugins"]["DeDRM"], "/path/to/plugin.zip");
        assert_eq!(
            written["disabled_plugins"]["__value__"],
            json!(["Amazon.com", "Google"])
        );
    }

    #[test]
    fn legacy_py_parser_supports_global_py_set_literals_raw_and_triple_strings() {
        let dir = tempfile::tempdir().unwrap();
        let providers = offline_providers(&dir);
        fs::create_dir_all(&providers.config).unwrap();

        fs::write(
            providers.config.join("global.py"),
            "\u{feff}# legacy global config\nlanguage = u'fr'\n",
        )
        .unwrap();
        let parsed_global = providers.prefs(Path::new("global.py.json"));
        assert_eq!(parsed_global["language"], "fr");

        let parsed = parse_py_config(
            "\u{feff}\
             a = {u'Google', 'Open Library'}\n\
             b = set()\n\
             c = r'C:\\Users\\test'\n\
             d = \"\"\"say \"hi\"\"\"\"\n\
             e = (u'hello ' 'world')\n\
             f = {'k': [1, True, None, -2.5]}\n\
             ignored = foo.bar(\n  1, 2\n)\n\
             after = u'caf\\u00e9'\n",
        );
        assert!(parsed.had_unparsed_assignments);
        assert_eq!(
            parsed.values["a"]["__value__"],
            json!(["Google", "Open Library"])
        );
        assert_eq!(parsed.values["b"]["__value__"], json!([]));
        assert_eq!(parsed.values["c"], json!(r"C:\Users\test"));
        assert_eq!(parsed.values["d"], json!("say \"hi\""));
        assert_eq!(parsed.values["e"], json!("hello world"));
        assert_eq!(parsed.values["f"], json!({"k": [1, true, null, -2.5]}));
        assert!(!parsed.values.contains_key("ignored"));
        assert_eq!(parsed.values["after"], json!("café"));

        let clean = parse_py_config("# comment with = sign\nimport cPickle\nflag = True\n");
        assert!(!clean.had_unparsed_assignments);
        assert_eq!(clean.values["flag"], json!(true));

        assert!(parse_py_config("x = 1 + 2\n").had_unparsed_assignments);
        assert!(parse_py_config("plugins['k'] = 'v'\n").had_unparsed_assignments);

        // Indented assignments inside skipped if/def blocks must NOT be parsed as top-level config.
        let nested = parse_py_config(concat!(
            "top = 'keep'\n",
            "if False:\n",
            "    disabled_plugins = ['Google']\n",
            "def helper():\n",
            "    top = 'overwrite'\n",
            "after = True\n",
        ));
        assert!(nested.had_unparsed_assignments);
        assert_eq!(nested.values["top"], json!("keep"));
        assert_eq!(nested.values["after"], json!(true));
        assert!(!nested.values.contains_key("disabled_plugins"));

        // Semicolon-separated trailing statements on indented lines must NOT leak to top-level.
        let indented_semi = parse_py_config(concat!(
            "top = 'keep'\n",
            "if False:\n",
            "    x = 1; disabled_plugins = ['Google']\n",
            "after = True\n",
        ));
        assert!(indented_semi.had_unparsed_assignments);
        assert_eq!(indented_semi.values["top"], json!("keep"));
        assert_eq!(indented_semi.values["after"], json!(true));
        assert!(!indented_semi.values.contains_key("disabled_plugins"));

        // Single-line compound suites with semicolons must NOT leak to top-level.
        let inline_suite = parse_py_config(concat!(
            "top = 'keep'\n",
            "if False: x = 1; disabled_plugins = ['Google']\n",
            "def f(): y = 2; enabled_plugins = ['Edelweiss']\n",
            "for _ in []: z = 3; top = 'bad'\n",
            "after = True\n",
        ));
        assert!(inline_suite.had_unparsed_assignments);
        assert_eq!(inline_suite.values["top"], json!("keep"));
        assert_eq!(inline_suite.values["after"], json!(true));
        assert!(!inline_suite.values.contains_key("disabled_plugins"));
        assert!(!inline_suite.values.contains_key("enabled_plugins"));

        // Top-level simple semicolon-separated statements continue to work.
        let top_semi = parse_py_config("import os; flag = True\n");
        assert!(!top_semi.had_unparsed_assignments);
        assert_eq!(top_semi.values["flag"], json!(true));
    }

    #[test]
    fn shared_open_path_lock_and_acquire_path_lock_share_same_lock_file() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("prefs.json");
        let unlocked = crate::repair::open_path_lock("testlock", &target).unwrap();
        unlocked.lock_shared().unwrap();
        drop(unlocked);
        let locked = acquire_path_lock("testlock", &target).unwrap();
        drop(locked);
        assert!(
            !target.exists(),
            "lock files must never be created alongside the target path"
        );
    }
}
