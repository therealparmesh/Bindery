//! Fixed metadata and cover providers for the standalone application.
#![forbid(unsafe_code)]
mod edelweiss;
mod http;
mod kindle_covers;
pub use kindle_covers::{KINDLE_COVERS, KindleCover};
mod identify;
pub use identify::{ApplyPreferences, urls_from_identifiers};
#[path = "../../shared/config.rs"]
mod config;
mod identify_map;
mod listings;
mod metadata;
mod nook;
pub mod preferences;
pub mod repair;
#[path = "../../shared/state.rs"]
mod state;

pub use http::Providers;
pub use metadata::{BookMetadata, Lookup};

pub(crate) fn canonical_language(s: &str, split_on: &[char]) -> Option<&'static str> {
    let trimmed = s.trim();
    let code = trimmed
        .split(split_on)
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    isolang::Language::from_639_1(&code)
        .or_else(|| isolang::Language::from_639_3(&code))
        .or_else(|| isolang::Language::from_name_lowercase(&trimmed.to_ascii_lowercase()))
        .map(|l| l.to_639_3())
}

fn clean_date_tokens(raw: &str) -> String {
    raw.split_whitespace()
        .map(|tok| {
            let no_dot = tok.trim_end_matches('.');
            if no_dot.eq_ignore_ascii_case("sept") {
                "Sep"
            } else {
                no_dot
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn parse_year_or_month(trimmed: &str) -> Option<(i32, Option<u32>)> {
    if trimmed.len() == 4 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        let y = trimmed.parse::<i32>().ok()?;
        return (1000..=9999).contains(&y).then_some((y, None));
    }
    if trimmed.len() == 7
        && trimmed.is_ascii()
        && trimmed.as_bytes()[4] == b'-'
        && trimmed[..4].bytes().all(|b| b.is_ascii_digit())
        && trimmed[5..7].bytes().all(|b| b.is_ascii_digit())
    {
        let y = trimmed[..4].parse::<i32>().ok()?;
        let m = trimmed[5..7].parse::<u32>().ok()?;
        return ((1000..=9999).contains(&y) && (1..=12).contains(&m)).then_some((y, Some(m)));
    }
    None
}

pub(crate) fn parse_iso_date(raw: &str) -> Option<String> {
    use chrono::{DateTime, Datelike, NaiveDate};
    let trimmed = raw
        .trim()
        .trim_matches(|c: char| c.is_whitespace() || matches!(c, '\u{200e}' | '\u{200f}'));
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.format("%Y-%m-%d").to_string());
    }
    if let Some((y, m)) = parse_year_or_month(trimmed) {
        return Some(match m {
            Some(m) => format!("{y:04}-{m:02}"),
            None => format!("{y:04}"),
        });
    }
    // Normalize dotted month abbreviations (e.g., "Mar. 5, 2024", "Sept. 5, 2024").
    let cleaned = clean_date_tokens(trimmed);
    for fmt in [
        "%Y-%m-%d",
        "%Y/%m/%d",
        "%m/%d/%Y",
        "%m-%d-%Y",
        "%B %e, %Y",
        "%b %e, %Y",
        "%B %e %Y",
        "%b %e %Y",
        "%e %B %Y",
        "%e %b %Y",
        "%e %B, %Y",
        "%e %b, %Y",
    ] {
        if let Ok(d) = NaiveDate::parse_from_str(&cleaned, fmt)
            && (1000..=9999).contains(&d.year())
        {
            return Some(d.format("%Y-%m-%d").to_string());
        }
    }
    for fmt in ["%m/%d/%y", "%m-%d-%y"] {
        if let Ok(d) = NaiveDate::parse_from_str(&cleaned, fmt) {
            return Some(d.format("%Y-%m-%d").to_string());
        }
    }
    // Month + Year (e.g., "May 2024", "Mar 2024")
    let with_day = format!("1 {cleaned}");
    for fmt in ["%e %B %Y", "%e %b %Y"] {
        if let Ok(d) = NaiveDate::parse_from_str(&with_day, fmt)
            && (1000..=9999).contains(&d.year())
        {
            return Some(format!("{:04}-{:02}", d.year(), d.month()));
        }
    }
    None
}

#[cfg(test)]
pub(crate) fn png_bytes(width: u32, height: u32) -> Vec<u8> {
    let img = image::RgbImage::from_pixel(width, height, image::Rgb([12, 34, 56]));
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

#[cfg(test)]
mod contracts;
