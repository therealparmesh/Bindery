//! Calibre field templates and single-expression programs used to select EPUBs.
use super::{TransferBook, Value, io};
use regex::RegexBuilder;

fn formatted(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(formatted).collect::<Vec<_>>().join(", "),
        Value::Bool(b) => if *b { "Yes" } else { "No" }.into(),
        other => other.to_string(),
    }
}
fn field(book: &TransferBook, key: &str) -> String {
    if key.starts_with('#') {
        formatted(&book.metadata["user_metadata"][key]["#value#"])
    } else {
        formatted(&book.metadata[key])
    }
}
fn call(name: &str, args: &[&str], book: &TransferBook) -> io::Result<String> {
    let value = match (name, args) {
        ("field", [name]) => return Ok(field(book, name)),
        ("contains", [value, pattern, yes, no]) => {
            let regex = RegexBuilder::new(pattern)
                .case_insensitive(true)
                .build()
                .map_err(io::Error::other)?;
            if regex.is_match(value) { yes } else { no }
        }
        ("test", [value, yes, no]) => {
            if value.is_empty() {
                no
            } else {
                yes
            }
        }
        ("ifempty", [value, alt]) => {
            if value.is_empty() {
                alt
            } else {
                value
            }
        }
        ("strcmp", [value, cmp, less, same, greater]) => {
            match value.to_lowercase().cmp(&cmp.to_lowercase()) {
                std::cmp::Ordering::Less => less,
                std::cmp::Ordering::Equal => same,
                std::cmp::Ordering::Greater => greater,
            }
        }
        _ => {
            return Err(io::Error::other(format!(
                "Unsupported Kobo conversion condition function: {name}"
            )));
        }
    };
    Ok(value.to_string())
}
fn split_call(expr: &str) -> io::Result<(&str, &str)> {
    expr.split_once('(')
        .and_then(|(f, a)| Some((f.trim(), a.strip_suffix(')')?)))
        .ok_or_else(|| io::Error::other("Unsupported Kobo conversion condition"))
}
fn field_expression(expr: &str, book: &TransferBook) -> io::Result<String> {
    let (key, function) = expr.split_once(':').unwrap_or((expr, ""));
    let value = field(book, key);
    if function.is_empty() {
        return Ok(value);
    }
    let (name, arglist) = split_call(function)?;
    let args: Vec<_> = std::iter::once(value.as_str())
        .chain(arglist.split(',').map(str::trim))
        .collect();
    call(name, &args, book)
}
/// Delimit arguments only outside nested calls and quoted program strings.
fn arguments(source: &str) -> io::Result<Vec<&str>> {
    let (mut parts, mut quote, mut depth, mut escaped, mut start) =
        (Vec::new(), None, 0u32, false, 0);
    for (index, c) in source.char_indices() {
        if escaped {
            escaped = false;
        } else if quote.is_some() {
            if c == '\\' {
                escaped = true;
            } else if quote == Some(c) {
                quote = None;
            }
        } else {
            match c {
                '\'' | '"' => quote = Some(c),
                '(' => depth += 1,
                ')' => {
                    depth = depth
                        .checked_sub(1)
                        .ok_or_else(|| io::Error::other("Unbalanced Kobo condition"))?
                }
                ',' if depth == 0 => {
                    parts.push(&source[start..index]);
                    start = index + 1;
                }
                _ => {}
            }
        }
    }
    if quote.is_some() || depth != 0 || escaped {
        return Err(io::Error::other("Incomplete Kobo condition"));
    }
    parts.push(&source[start..]);
    Ok(parts)
}
fn program(expr: &str, book: &TransferBook, depth: u32) -> io::Result<String> {
    if depth > 32 {
        return Err(io::Error::other(
            "Kobo conversion condition is nested too deeply",
        ));
    }
    let s = expr.trim();
    if let Some(name) = s.strip_prefix('$').filter(|s| {
        s.chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '#')
    }) {
        return Ok(field(book, name));
    }
    if let Some(quote @ ('\'' | '"')) = s.chars().next()
        && let Some(body) = s[1..].strip_suffix(quote)
    {
        return Ok(body.replace(&format!("\\{quote}"), &quote.to_string()));
    }
    if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(s.to_owned());
    }
    let (name, source) = split_call(s)?;
    let args: Vec<_> = arguments(source)?
        .into_iter()
        .map(|a| program(a, book, depth + 1))
        .collect::<io::Result<_>>()?;
    call(
        name,
        &args.iter().map(String::as_str).collect::<Vec<_>>(),
        book,
    )
}
pub(super) fn matches(template: &str, book: &TransferBook) -> io::Result<bool> {
    let mut result = String::new();
    let mut rest = template.trim();
    if let Some(expr) = rest.strip_prefix("program:") {
        result = program(expr.trim().trim_end_matches(';'), book, 0)?;
    } else if rest.starts_with("python:") {
        return Err(io::Error::other(
            "The Kobo conversion condition uses a Python program. Choose a field condition instead.",
        ));
    } else {
        while let Some((prefix, tail)) = rest.split_once('{') {
            result.push_str(prefix);
            let (field, tail) = tail
                .split_once('}')
                .ok_or_else(|| io::Error::other("Incomplete Kobo conversion condition"))?;
            result.push_str(&field_expression(field.trim(), book)?);
            rest = tail;
        }
        result.push_str(rest);
    }
    Ok(!matches!(
        result.trim().to_lowercase().as_str(),
        "" | "false" | "0" | "no"
    ))
}
