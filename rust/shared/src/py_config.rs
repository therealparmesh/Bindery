//! Shared parser for legacy Calibre `.py` preference/tweak files and `json:` config payloads.
use serde_json::{Map, Value, json};

/// Strip a leading UTF-8 BOM (`0xEF 0xBB 0xBF`) if present.
pub fn strip_utf8_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)
}

/// How Python `set(...)` / `frozenset(...)` / `{a, b}` literals are encoded into JSON.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetEncoding {
    /// Encode sets as plain JSON arrays (used by `tweaks.py` and conversion preferences).
    Array,
    /// Encode sets as Calibre JSON objects (`{"__class__": "set", "__value__": [...]}`).
    CalibreObject,
}

/// Result of parsing top-level `key = literal` assignments from a Calibre `.py` file.
#[derive(Clone, Debug, Default)]
pub struct ParsedPyConfig {
    pub values: Map<String, Value>,
    pub had_unparsed_assignments: bool,
}

fn encode_set(items: Vec<Value>, encoding: SetEncoding) -> Value {
    match encoding {
        SetEncoding::Array => Value::Array(items),
        SetEncoding::CalibreObject => json!({
            "__class__": "set",
            "__value__": items,
        }),
    }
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
    set_encoding: SetEncoding,
}

impl<'a> PyParser<'a> {
    fn new(src: &'a str, set_encoding: SetEncoding) -> Self {
        let src = src.strip_prefix('\u{feff}').unwrap_or(src);
        Self {
            src,
            pos: 0,
            set_encoding,
        }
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
                        self.pos += 3;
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
                let next = self.bump();
                if next == Some('\r') && self.peek() == Some('\n') {
                    self.bump();
                }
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
                        self.pos += 3;
                        return Some(out);
                    }
                    for _ in 0..count {
                        out.push(quote);
                    }
                    self.pos += count;
                    continue;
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
                    if next == '\r' {
                        if self.peek() == Some('\n') {
                            self.bump();
                        }
                        out.push('\n');
                    } else {
                        out.push(next);
                    }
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
            } else if c == '\r' {
                self.bump();
                if self.peek() == Some('\n') {
                    self.bump();
                }
                out.push('\n');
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
                            return Some(encode_set(items, self.set_encoding));
                        }
                        items.push(self.parse_expr(true)?);
                    }
                    Some('}') => {
                        self.bump();
                        return Some(encode_set(items, self.set_encoding));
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
            '-' | '+' | '0'..='9' | '.' => self.parse_number(),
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
                    "set" | "frozenset" => {
                        self.skip_ws(in_container);
                        if self.bump() != Some('(') {
                            return None;
                        }
                        self.skip_ws(true);
                        if self.peek() == Some(')') {
                            self.bump();
                            return Some(encode_set(Vec::new(), self.set_encoding));
                        }
                        let arg = self.parse_expr(true)?;
                        self.skip_ws(true);
                        if self.bump() != Some(')') {
                            return None;
                        }
                        let items = match arg {
                            Value::Array(list) => list,
                            Value::Object(map) if map.is_empty() => Vec::new(),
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
                        Some(encode_set(items, self.set_encoding))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

/// Parse a single Python literal expression into JSON.
pub fn parse_py_literal(source: &str, set_encoding: SetEncoding) -> Option<Value> {
    let mut parser = PyParser::new(source, set_encoding);
    let value = parser.parse_expr(true)?;
    parser.skip_ws(true);
    parser.peek().is_none().then_some(value)
}

/// Parse top-level `key = literal` assignments from a Calibre `.py` file.
pub fn parse_py_config(source: &str, set_encoding: SetEncoding) -> ParsedPyConfig {
    let mut values = Map::new();
    let mut had_unparsed_assignments = false;
    let mut parser = PyParser::new(source, set_encoding);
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
                let mut targets = vec![key];
                loop {
                    let saved = parser.pos;
                    parser.skip_ws(false);
                    if let Some(next_key) = parser.read_ident() {
                        parser.skip_ws(false);
                        if parser.peek() == Some('=') && !parser.starts_with("==") {
                            parser.bump();
                            targets.push(next_key);
                            continue;
                        }
                    }
                    parser.pos = saved;
                    break;
                }
                if let Some(first_val) = parser.parse_expr(false) {
                    parser.skip_ws(false);
                    let val = if parser.peek() == Some(',') {
                        let mut items = vec![first_val];
                        let mut ok = true;
                        while parser.peek() == Some(',') {
                            parser.bump();
                            parser.skip_ws(false);
                            if matches!(parser.peek(), None | Some('\n' | ';')) {
                                break;
                            }
                            if let Some(next_val) = parser.parse_expr(false) {
                                items.push(next_val);
                                parser.skip_ws(false);
                            } else {
                                ok = false;
                                break;
                            }
                        }
                        ok.then_some(Value::Array(items))
                    } else {
                        Some(first_val)
                    };
                    if let Some(val) = val
                        && matches!(parser.peek(), None | Some('\n' | ';'))
                    {
                        for target in targets {
                            values.insert(target.to_owned(), val.clone());
                        }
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

/// Parse a Calibre config file that may contain raw JSON, `json:{...}`, or Python `key = literal` assignments.
pub fn parse_calibre_config_bytes(
    bytes: &[u8],
    set_encoding: SetEncoding,
) -> Option<Map<String, Value>> {
    let raw = strip_utf8_bom(bytes);
    let trimmed = raw.trim_ascii();
    if trimmed.is_empty() {
        return Some(Map::new());
    }
    if let Some(json_slice) = trimmed.strip_prefix(b"json:") {
        return serde_json::from_slice::<Value>(json_slice)
            .ok()
            .and_then(|v| v.as_object().cloned());
    }
    if let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(trimmed) {
        return Some(map);
    }
    let text = std::str::from_utf8(raw).ok()?;
    if let Some(Value::Object(map)) = parse_py_literal(text, set_encoding) {
        return Some(map);
    }
    let parsed = parse_py_config(text, set_encoding);
    if !parsed.values.is_empty() {
        return Some(parsed.values);
    }
    let comments_only = text.lines().all(|line| {
        let t = line.trim();
        t.is_empty() || t.starts_with('#')
    });
    comments_only.then_some(parsed.values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calibre_config_bytes_rejects_malformed_json_and_indented_first_lines() {
        assert!(parse_calibre_config_bytes(b"json:{broken", SetEncoding::Array).is_none());
        assert!(parse_calibre_config_bytes(b"json:[1,2]", SetEncoding::Array).is_none());
        assert!(parse_calibre_config_bytes(b"    key = True\n", SetEncoding::Array).is_none());
        assert_eq!(
            parse_calibre_config_bytes(b"# comment only\n", SetEncoding::Array),
            Some(Map::new())
        );
        let ok = parse_calibre_config_bytes(b"json:{\"a\": 1}", SetEncoding::Array).unwrap();
        assert_eq!(ok.get("a"), Some(&Value::from(1)));
    }

    #[test]
    fn py_config_handles_crlf_continuations_triple_quotes_tuples_and_chained_assigns() {
        let src = concat!(
            "x = \"line1 \\\r\n(line2\" + \"!\"\r\n",
            "flag = True\r\n",
            "tmpl = \"\"\"line1\r\nline2\"\"\"\r\n",
            "raw = r\"\"\"a\r\nb\"\"\"\r\n",
            "five = \"\"\"a\"\"\"\"\"\r\n",
            "bad_four = \"\"\"a\"\"\"\"\r\n",
            "maximum_cover_size = 1650, 2200\r\n",
            "c1 = c2 = 'comma'\r\n",
        );
        let parsed = parse_py_config(src, SetEncoding::Array);
        assert_eq!(parsed.values.get("flag"), Some(&Value::Bool(true)));
        assert_eq!(
            parsed.values.get("tmpl"),
            Some(&Value::String("line1\nline2".into()))
        );
        assert_eq!(
            parsed.values.get("raw"),
            Some(&Value::String("a\nb".into()))
        );
        assert_eq!(parsed.values.get("five"), Some(&Value::String("a".into())));
        assert!(!parsed.values.contains_key("bad_four"));
        assert_eq!(
            parsed.values.get("maximum_cover_size"),
            Some(&serde_json::json!([1650, 2200]))
        );
        assert_eq!(
            parsed.values.get("c1"),
            Some(&Value::String("comma".into()))
        );
        assert_eq!(
            parsed.values.get("c2"),
            Some(&Value::String("comma".into()))
        );
        // Single-quoted raw strings with backslash-newline continuations match Python 3 / Calibre.
        let raw_cont = parse_py_config("p1 = r\"a\\\nb\"\np2 = r'c\\\r\nd'\n", SetEncoding::Array);
        assert!(!raw_cont.had_unparsed_assignments);
        assert_eq!(
            raw_cont.values.get("p1"),
            Some(&Value::String("a\\\nb".into()))
        );
        assert_eq!(
            raw_cont.values.get("p2"),
            Some(&Value::String("c\\\nd".into()))
        );
    }
}
