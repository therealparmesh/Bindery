//! Apply Kobo stylesheet overrides while preserving publisher CSS syntax and comments.
use std::ops::Range;

type Edits = Vec<(Range<usize>, String)>;

const COOKIE: &str = "calibre-removed-css-for-kobo";

struct Property {
    name: Range<usize>,
    declaration: Range<usize>,
}

#[derive(Default)]
struct Overrides {
    pages: Vec<Range<usize>>,
    properties: Vec<Property>,
}

fn apply(mut source: String, mut edits: Edits) -> String {
    edits.sort_by_key(|(r, _)| (r.start, r.end));
    let mut merged: Edits = Vec::with_capacity(edits.len());
    for (range, replacement) in edits {
        if range.start > range.end || range.end > source.len() {
            continue;
        }
        if let Some((prev_range, prev_rep)) = merged.last_mut() {
            if prev_range.start == prev_range.end
                && range.start == range.end
                && prev_range.start == range.start
            {
                prev_rep.push_str(&replacement);
                continue;
            }
            if range.start < prev_range.end {
                continue;
            }
        }
        merged.push((range, replacement));
    }
    for (pos, replacement) in merged.into_iter().rev() {
        source.replace_range(pos, &replacement);
    }
    source
}

/// Restore only calibre's top-level @page comments and renamed declaration
/// properties. A publisher's string or ordinary comment containing a cookie is literal.
fn restore_css(source: &str) -> String {
    if !source.contains(COOKIE) {
        return source.into();
    }
    let b = source.as_bytes();
    let mut i = 0;
    let mut depth = 0usize;
    let mut property = false;
    let mut edits = Edits::new();
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' => {
                let q = b[i];
                i += 1;
                while i < b.len() {
                    let c = b[i];
                    i += 1;
                    if c == b'\\' {
                        i = (i + 1).min(b.len());
                    } else if c == q {
                        break;
                    }
                }
                property = false;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                let Some(end) = source[i + 2..].find("*/").map(|v| i + 2 + v) else {
                    break;
                };
                if depth == 0
                    && let Some(css) = source[i + 2..end]
                        .strip_prefix(" calibre-removed-css-for-kobo: ")
                        .and_then(|s| s.strip_suffix(' '))
                    && css.trim_start().to_ascii_lowercase().starts_with("@page")
                {
                    edits.push((i..end + 2, css.replace("*\u{200c}/", "*/")));
                }
                i = end + 2;
            }
            b'{' => {
                depth += 1;
                property = true;
                i += 1;
            }
            b'}' => {
                depth = depth.saturating_sub(1);
                property = false;
                i += 1;
            }
            b';' => {
                property = true;
                i += 1;
            }
            b if b.is_ascii_whitespace() => i += 1,
            b'-' if property && depth > 0 => {
                for prop in ["widows", "orphans"] {
                    let pref = format!("-{COOKIE}-{prop}");
                    if source[i..].starts_with(&pref)
                        && source[i + pref.len()..].trim_start().starts_with(':')
                    {
                        edits.push((i..i + pref.len(), prop.into()));
                        break;
                    }
                }
                property = false;
                i += 1;
            }
            _ => {
                property = false;
                i += 1;
            }
        }
    }
    apply(source.into(), edits)
}

fn skip_ws_and_comments(b: &[u8], mut i: usize) -> usize {
    while i < b.len() {
        if b[i].is_ascii_whitespace() {
            i += 1;
        } else if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(b.len());
        } else {
            break;
        }
    }
    i
}

fn skip_string(b: &[u8], mut i: usize) -> usize {
    let quote = b[i];
    i += 1;
    while i < b.len() {
        let c = b[i];
        i += 1;
        if c == b'\\' {
            i = (i + 1).min(b.len());
        } else if c == quote {
            break;
        }
    }
    i
}

fn is_ident_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_') || c >= 0x80
}

fn scan_declarations(css: &str, block_start: usize, block_end: usize, found: &mut Overrides) {
    let b = css.as_bytes();
    let mut i = block_start;
    while i < block_end {
        i = skip_ws_and_comments(b, i);
        if i >= block_end {
            break;
        }
        if b[i] == b';' {
            i += 1;
            continue;
        }
        let name_start = i;
        while i < block_end && is_ident_byte(b[i]) {
            i += 1;
        }
        let name_end = i;
        let name = &css[name_start..name_end];
        let relevant = name.eq_ignore_ascii_case("widows") || name.eq_ignore_ascii_case("orphans");
        i = skip_ws_and_comments(b, i);
        let has_colon = i < block_end && b[i] == b':';
        if has_colon {
            i += 1;
        }
        let value_start = i;
        let mut depth = 0usize;
        let mut has_value_token = false;
        while i < block_end {
            let ws_after = skip_ws_and_comments(b, i);
            if ws_after != i {
                i = ws_after;
                continue;
            }
            if i >= block_end {
                break;
            }
            match b[i] {
                b'"' | b'\'' => {
                    has_value_token = true;
                    i = skip_string(b, i);
                }
                b'{' | b'(' | b'[' => {
                    has_value_token = true;
                    depth += 1;
                    i += 1;
                }
                b'}' | b')' | b']' if depth > 0 => {
                    has_value_token = true;
                    depth -= 1;
                    i += 1;
                }
                b';' if depth == 0 => break,
                _ => {
                    has_value_token = true;
                    i += 1;
                }
            }
        }
        let value_end = i;
        if relevant && has_colon && has_value_token && value_end > value_start {
            found.properties.push(Property {
                name: name_start..name_end,
                declaration: name_start..value_end,
            });
        }
        if i < block_end && b[i] == b';' {
            i += 1;
        }
    }
}

fn inspect(css: &str) -> Overrides {
    let b = css.as_bytes();
    let mut i = 0usize;
    let mut found = Overrides::default();
    while i < b.len() {
        i = skip_ws_and_comments(b, i);
        if i >= b.len() {
            break;
        }
        if b[i] == b';' {
            i += 1;
            continue;
        }
        let rule_start = i;
        let is_at_rule = b[i] == b'@';
        let is_page = if is_at_rule {
            let kw_start = i + 1;
            let mut kw_end = kw_start;
            while kw_end < b.len() && is_ident_byte(b[kw_end]) {
                kw_end += 1;
            }
            css[kw_start..kw_end].eq_ignore_ascii_case("page")
        } else {
            false
        };

        // Advance to opening `{` or terminating `;`.
        while i < b.len() {
            let next = skip_ws_and_comments(b, i);
            if next != i {
                i = next;
                continue;
            }
            match b[i] {
                b'"' | b'\'' => i = skip_string(b, i),
                b';' => {
                    i += 1;
                    break;
                }
                b'{' => {
                    let body_start = i + 1;
                    let mut depth = 1usize;
                    i += 1;
                    while i < b.len() && depth > 0 {
                        let ws = skip_ws_and_comments(b, i);
                        if ws != i {
                            i = ws;
                            continue;
                        }
                        if i >= b.len() {
                            break;
                        }
                        match b[i] {
                            b'"' | b'\'' => i = skip_string(b, i),
                            b'{' => {
                                depth += 1;
                                i += 1;
                            }
                            b'}' => {
                                depth -= 1;
                                i += 1;
                            }
                            _ => i += 1,
                        }
                    }
                    let rule_end = i;
                    let body_end = if rule_end > body_start && b[rule_end - 1] == b'}' {
                        rule_end - 1
                    } else {
                        rule_end
                    };
                    if is_page {
                        found.pages.push(rule_start..rule_end);
                    } else if !is_at_rule {
                        scan_declarations(css, body_start, body_end, &mut found);
                    }
                    break;
                }
                _ => i += 1,
            }
        }
    }
    found
}

pub fn kobo_css_overrides(publisher_css: &str, extra_css: &str, reversible: bool) -> String {
    let source = restore_css(publisher_css);
    if extra_css.trim().is_empty() {
        return source;
    }
    let overrides = inspect(extra_css);
    if overrides.pages.is_empty() && overrides.properties.is_empty() {
        return source;
    }
    let current = inspect(&source);
    let mut edits = Edits::new();
    if !overrides.pages.is_empty() {
        for page in current.pages {
            let replacement = if reversible {
                format!(
                    "/* calibre-removed-css-for-kobo: {} */",
                    source[page.clone()].replace("*/", "*\u{200c}/")
                )
            } else {
                String::new()
            };
            edits.push((page, replacement));
        }
    }
    if !overrides.properties.is_empty() {
        for prop in current.properties {
            if reversible {
                let name = source[prop.name.clone()].to_lowercase();
                edits.push((prop.name, format!("-calibre-removed-css-for-kobo-{name}")));
            } else {
                edits.push((prop.declaration, String::new()));
            }
        }
    }
    apply(source, edits)
}

#[cfg(test)]
mod tests {
    use super::kobo_css_overrides;

    #[test]
    fn overrides_page_widows_and_orphans_reversibly_and_restores() {
        let publisher = "@page { margin: 5pt; }\np { widows: 2; orphans: 2; color: black; }";
        let extra = "@page { margin: 0; } p { widows: 1; orphans: 1; }";
        let rev = kobo_css_overrides(publisher, extra, true);
        assert!(rev.contains("/* calibre-removed-css-for-kobo: @page { margin: 5pt; } */"));
        assert!(rev.contains("-calibre-removed-css-for-kobo-widows: 2"));
        assert!(rev.contains("-calibre-removed-css-for-kobo-orphans: 2"));
        assert!(rev.contains("color: black;"));

        // Restoring with empty extra_css brings back original CSS verbatim.
        assert_eq!(kobo_css_overrides(&rev, "", true), publisher);

        // Non-reversible strips them outright.
        let stripped = kobo_css_overrides(publisher, extra, false);
        assert!(!stripped.contains("@page"));
        assert!(!stripped.contains("widows"));
        assert!(!stripped.contains("orphans"));
        assert!(stripped.contains("color: black;"));
    }
}
