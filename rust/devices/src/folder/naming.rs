//! Device filename sanitization, Windows reserved-name guards, and path shortening.
use std::io;

pub(crate) fn device_component(v: &str) -> String {
    // Calibre preserves the separator following each transliterated Han
    // character, including before whitespace already present in the title.
    let ascii = if v.chars().any(|c| matches!(c, '\u{3400}'..='\u{9fff}')) {
        v.chars()
            .map(|c| deunicode::deunicode_char(c).unwrap_or("_"))
            .collect()
    } else {
        deunicode::deunicode(v)
    };
    sanitize_windows_reserved(&bindery_catalogue::export::sanitize_filename(&ascii))
}

pub(crate) const TEMPLATE: &str = "{author_sort}/{title} - {authors}";

pub(crate) fn is_windows_reserved_stem(stem: &str) -> bool {
    let upper = stem.trim_end_matches(' ').to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Guard Windows / FAT32 reserved device names (`CON`, `PRN`, `AUX`, `NUL`,
/// `COM1`..`COM9`, `LPT1`..`LPT9`) so transfers to FAT32/exFAT readers never fail.
pub(crate) fn sanitize_windows_reserved(component: &str) -> String {
    let (stem, rest) = match component.find('.') {
        Some(idx) => (&component[..idx], &component[idx..]),
        None => (component, ""),
    };
    let trimmed_stem = stem.trim_end_matches(' ');
    if is_windows_reserved_stem(trimmed_stem) {
        format!("{trimmed_stem}_{rest}")
    } else {
        component.to_owned()
    }
}

// A deeply nested tag can exceed the limit even with one character per
// component. Reject it before creating directories on the reader.
pub(crate) fn fit_name(name: &str, budget: usize) -> io::Result<String> {
    if budget < 8 {
        return Err(io::Error::other(
            "The reader folder leaves too little room for a book filename.",
        ));
    }
    let parts: Vec<_> = name.split('/').map(str::to_owned).collect();
    Ok(fit_path(budget, &parts)?.join("/"))
}

pub(crate) fn fit_path(budget: usize, parts: &[String]) -> io::Result<Vec<String>> {
    let too_long = || io::Error::other("The book path is too long for this reader.");
    if parts.len() > budget.div_ceil(2) {
        return Err(too_long());
    }
    let fitted = shorten_components_to(budget, parts, true);
    if fitted
        .iter()
        .map(|part| part.chars().count())
        .sum::<usize>()
        + fitted.len().saturating_sub(1)
        > budget
    {
        return Err(too_long());
    }
    Ok(fitted)
}

/// Faithful port of `calibre.utils.filenames.shorten_component`.
fn shorten_component(s: &str, by_what: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() < by_what {
        return s.to_owned();
    }
    let half = (chars.len() - by_what) / 2;
    if half == 0 {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    out.extend(&chars[..half]);
    out.extend(&chars[chars.len() - half..]);
    out
}

/// Faithful port of `calibre.utils.filenames.limit_component`.
pub(super) fn limit_component(x: &str, limit: usize) -> String {
    fn encoded_len(s: &str) -> usize {
        if cfg!(any(target_os = "windows", target_os = "macos")) {
            // Python's `s.encode('utf-16')` includes a 2-byte BOM plus 2 bytes per UTF-16 code unit.
            2 + s.encode_utf16().count() * 2
        } else {
            s.len()
        }
    }
    let mut cur = x.to_owned();
    while encoded_len(&cur) > limit {
        let delta = encoded_len(&cur) - limit;
        let next = shorten_component(&cur, (delta / 2).max(2));
        if next == cur {
            break;
        }
        cur = next;
    }
    cur
}

/// Faithful port of `calibre.utils.filenames.shorten_components_to` keeping
/// device paths within Calibre's `MAX_PATH_LEN = 250` budget.
pub(crate) fn shorten_components_to(
    length: usize,
    components: &[String],
    last_has_extension: bool,
) -> Vec<String> {
    let components: Vec<_> = components.iter().map(|c| limit_component(c, 254)).collect();
    let total = components.iter().map(|x| x.chars().count()).sum::<usize>()
        + components.len().saturating_sub(1);
    if total <= length {
        return components;
    }

    // Like Calibre, shorten the middle of each component proportionally.
    // A one- or two-character ID must survive if other components can shrink.
    // Bound retries so even an impossibly small client budget terminates.
    let mut result = Vec::with_capacity(components.len());
    for extra in (total - length..=total).step_by(2) {
        result.clear();
        let mut size = components.len().saturating_sub(1);
        for (i, part) in components.iter().enumerate() {
            let delta = (part.chars().count() as f64 / total as f64 * extra as f64).ceil() as usize;
            let (base, suffix) = if last_has_extension && i + 1 == components.len() {
                split_ext_keep_kepub(part)
            } else {
                (part.as_str(), "")
            };
            let shortened = shorten_component(base, delta);
            let mut text = shortened.trim_matches([' ', '.']).to_owned();
            if text.is_empty() || extra + 2 > total {
                text = base
                    .trim_matches([' ', '.'])
                    .chars()
                    .next()
                    .unwrap_or('x')
                    .to_string();
            }
            text.push_str(suffix);
            let name = sanitize_windows_reserved(&text);
            size += name.chars().count();
            result.push(name);
        }
        if size <= length {
            break;
        }
    }
    result
}

pub(super) fn split_ext_keep_kepub(name: &str) -> (&str, &str) {
    const KEPUB_EXT: &[u8] = b".kepub.epub";
    if name.len() > KEPUB_EXT.len()
        && name.as_bytes()[name.len() - KEPUB_EXT.len()..].eq_ignore_ascii_case(KEPUB_EXT)
    {
        return name.split_at(name.len() - KEPUB_EXT.len());
    }
    match name.rsplit_once('.') {
        Some((base, ext)) if !base.is_empty() && !ext.is_empty() => name.split_at(base.len()),
        _ => (name, ""),
    }
}
