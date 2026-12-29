//! Pure text helpers shared across formats, catalogue, and metadata providers.

/// ISO 639-2/B bibliographic codes paired with their canonical ISO 639-3 / 639-2/T codes.
pub const ISO_639_2B: &[(&str, &str)] = &[
    ("alb", "sqi"),
    ("arm", "hye"),
    ("baq", "eus"),
    ("bur", "mya"),
    ("chi", "zho"),
    ("cze", "ces"),
    ("dut", "nld"),
    ("fre", "fra"),
    ("geo", "kat"),
    ("ger", "deu"),
    ("gre", "ell"),
    ("ice", "isl"),
    ("mac", "mkd"),
    ("mao", "mri"),
    ("may", "msa"),
    ("per", "fas"),
    ("rum", "ron"),
    ("scc", "srp"),
    ("scr", "hrv"),
    ("slo", "slk"),
    ("tib", "bod"),
    ("wel", "cym"),
];

/// Map ISO 639-2/B bibliographic codes to their canonical ISO 639-3 / 639-2/T codes.
pub fn iso_639_2b(code: &str) -> Option<&'static str> {
    ISO_639_2B
        .iter()
        .find_map(|&(bib, term)| (bib == code).then_some(term))
}

/// Validate and normalize a bare 10- or 13-digit ISBN (stripping hyphens and whitespace).
/// Rejects degenerate all-equal-digit strings such as `"0000000000"`.
pub fn normalize_bare_isbn(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, 'x' | 'X' | '-') || c.is_whitespace())
    {
        return None;
    }
    let digits: String = trimmed
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    let bytes = digits.as_bytes();
    if bytes.len() >= 2 && bytes.windows(2).all(|w| w[0] == w[1]) {
        return None;
    }
    match bytes.len() {
        10 => {
            if !bytes[..9].iter().all(u8::is_ascii_digit) {
                return None;
            }
            let sum: u32 = bytes
                .iter()
                .enumerate()
                .map(|(i, &b)| {
                    let v = if b == b'X' { 10 } else { u32::from(b - b'0') };
                    (10 - i as u32) * v
                })
                .sum();
            sum.is_multiple_of(11).then_some(digits)
        }
        13 => {
            if !(digits.starts_with("978") || digits.starts_with("979"))
                || !bytes.iter().all(u8::is_ascii_digit)
            {
                return None;
            }
            let sum: u32 = bytes
                .iter()
                .enumerate()
                .map(|(i, &b)| {
                    let weight = if i % 2 == 0 { 1 } else { 3 };
                    weight * u32::from(b - b'0')
                })
                .sum();
            sum.is_multiple_of(10).then_some(digits)
        }
        _ => None,
    }
}

/// Join author names with `" & "`, escaping literal `&` inside names as `"&&"`.
pub fn join_authors<I, S>(authors: I) -> String
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    authors
        .into_iter()
        .map(|s| s.as_ref().trim().replace('&', "&&"))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" & ")
}

/// Split an author string joined with `" & "`, restoring escaped `"&&"` to `"&"`.
pub fn split_authors_escaped(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&' {
            if chars.peek() == Some(&'&') {
                chars.next();
                cur.push('&');
            } else {
                let trimmed = cur.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_owned());
                }
                cur.clear();
            }
        } else {
            cur.push(c);
        }
    }
    let trimmed = cur.trim();
    if !trimmed.is_empty() {
        out.push(trimmed.to_owned());
    }
    out
}
