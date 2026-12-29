//! Python replacement strings used by Calibre templates and book conversion.
//! Bulk metadata rules accept Python backreferences with a lenient literal-backslash fallback.

#[derive(Debug, PartialEq, Eq)]
pub enum Part {
    Text(String),
    Capture(usize),
}

/// Resolve groups before the first match. Invalid references are errors even
/// if the pattern never matches, while an unmatched optional group is empty.
pub fn compile<'a>(
    replacement: &str,
    names: impl Iterator<Item = Option<&'a str>>,
) -> Result<Vec<Part>, String> {
    let names: Vec<_> = names.collect();
    let mut parts = Vec::new();
    let mut text = String::new();
    let mut chars = replacement.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            text.push(c);
            continue;
        }
        let escape = chars.next().ok_or("Trailing backslash in replacement")?;
        let index = match escape {
            'g' => {
                let (name, rest) = chars
                    .as_str()
                    .strip_prefix('<')
                    .and_then(|s| s.split_once('>'))
                    .ok_or("Expected \\g<name> in replacement")?;
                chars = rest.chars();
                if !name.is_empty() && name.bytes().all(|c| c.is_ascii_digit()) {
                    name.parse::<usize>().map_err(|e| e.to_string())?
                } else {
                    names
                        .iter()
                        .position(|n| *n == Some(name))
                        .ok_or_else(|| format!("Unknown capture group {name}"))?
                }
            }
            '0'..='9' => {
                // A leading zero or three octal digits denote a character.
                // Otherwise consume at most two digits as a group number.
                let octal_tail = chars
                    .as_str()
                    .bytes()
                    .take(2)
                    .take_while(|b| matches!(b, b'0'..=b'7'))
                    .count();
                if escape == '0' || (escape <= '7' && octal_tail == 2) {
                    let mut code = escape as u32 - '0' as u32;
                    for c in chars.by_ref().take(octal_tail) {
                        code = code * 8 + (c as u32 - '0' as u32);
                    }
                    text.push(char::from(
                        u8::try_from(code).map_err(|_| "Octal escape exceeds 377")?,
                    ));
                    continue;
                }
                let mut index = escape as usize - '0' as usize;
                if let Some(next) = chars
                    .as_str()
                    .as_bytes()
                    .first()
                    .filter(|b| b.is_ascii_digit())
                {
                    index = index * 10 + usize::from(next - b'0');
                    chars.next();
                }
                index
            }
            c => {
                let literal = match c {
                    '\\' => '\\',
                    'a' => '\x07',
                    'b' => '\x08',
                    'f' => '\x0c',
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    'v' => '\x0b',
                    c if c.is_ascii_alphabetic() => {
                        return Err(format!("Invalid replacement escape \\{c}"));
                    }
                    c => {
                        text.push('\\');
                        c
                    }
                };
                text.push(literal);
                continue;
            }
        };
        if index >= names.len() {
            return Err(format!("Unknown capture group {index}"));
        }
        if !text.is_empty() {
            parts.push(Part::Text(std::mem::take(&mut text)));
        }
        parts.push(Part::Capture(index));
    }
    if !text.is_empty() {
        parts.push(Part::Text(text));
    }
    Ok(parts)
}

/// ebook-rs uses Rust's replacement syntax. Escape literal dollars and
/// delimit group numbers so a following letter or digit stays literal.
pub(crate) fn for_conversion(pattern: &str, replacement: &str) -> Result<String, String> {
    use std::fmt::Write;
    if !replacement.contains('\\') {
        return Ok(replacement.replace('$', "$$"));
    }
    let regex = regex::Regex::new(pattern).map_err(|e| e.to_string())?;
    let mut out = String::with_capacity(replacement.len());
    for part in compile(replacement, regex.capture_names())? {
        match part {
            Part::Text(text) => out.push_str(&text.replace('$', "$$")),
            Part::Capture(index) => {
                let _ = write!(out, "${{{index}}}");
            }
        }
    }
    Ok(out)
}
