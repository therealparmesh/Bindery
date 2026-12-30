//! Fixed metadata and cover providers for the standalone application.
#![forbid(unsafe_code)]
mod edelweiss;
mod http;
mod kindle_covers;
pub use kindle_covers::{KINDLE_COVERS, KindleCover};
mod identify;
use bindery_shared::{config, state};
pub use identify::{ApplyPreferences, urls_from_identifiers};
mod identify_map;
mod listings;
mod metadata;
mod nook;
pub mod preferences;
pub mod repair;

pub use http::Providers;
pub use metadata::{BookMetadata, Lookup};

fn localized_language_name(lower: &str) -> Option<&'static str> {
    match lower {
        "deutsch" => Some("deu"),
        "englisch" | "anglais" | "inglés" | "ingles" | "inglese" | "engels" | "engelska"
        | "英語" | "英语" => Some("eng"),
        "français" | "francais" | "französisch" => Some("fra"),
        "español" | "espanol" | "spanisch" => Some("spa"),
        "italiano" | "italienisch" => Some("ita"),
        "português" | "portugues" => Some("por"),
        "nederlands" => Some("nld"),
        "svenska" => Some("swe"),
        "日本語" => Some("jpn"),
        "中文" | "简体中文" | "繁體中文" => Some("zho"),
        _ => None,
    }
}

pub(crate) fn canonical_language(s: &str, split_on: &[char]) -> Option<&'static str> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    let code = trimmed
        .split(split_on)
        .next()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let trimmed_lower = trimmed.to_lowercase();
    let legacy_iso_639_1 = match code.as_str() {
        "iw" => Some("heb"),
        "in" => Some("ind"),
        "ji" => Some("yid"),
        "mo" => Some("ron"),
        _ => None,
    };
    legacy_iso_639_1
        .or_else(|| bindery_shared::text::iso_639_2b(&code))
        .or_else(|| localized_language_name(&code))
        .or_else(|| localized_language_name(&trimmed_lower))
        .or_else(|| {
            isolang::Language::from_639_1(&code)
                .or_else(|| isolang::Language::from_639_3(&code))
                .or_else(|| isolang::Language::from_name_lowercase(&code))
                .or_else(|| isolang::Language::from_name_lowercase(&trimmed_lower))
                .map(|l| l.to_639_3())
        })
}

pub(crate) fn canonical_languages(s: &str) -> String {
    let mut out = Vec::new();
    for part in s.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let norm = canonical_language(trimmed, &['_', '-', '.', '@'])
            .map(str::to_owned)
            .unwrap_or_else(|| {
                trimmed
                    .split(['_', '-', '.', '@'])
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_lowercase()
            });
        if !norm.is_empty() && !out.iter().any(|existing| existing == &norm) {
            out.push(norm);
        }
    }
    out.join(", ")
}

fn delocalized_month(lower: &str) -> Option<&'static str> {
    match lower {
        "januar" | "janvier" | "janv" | "enero" | "ene" | "janeiro" | "gennaio" | "gen"
        | "genn" | "enn" | "januari" | "jänner" | "jän" | "1月" => Some("Jan"),
        "februar" | "février" | "fevrier" | "févr" | "fevr" | "fév" | "fev" | "febrero"
        | "fevereiro" | "febbraio" | "febb" | "febbr" | "februari" | "2月" => Some("Feb"),
        "märz" | "maerz" | "marz" | "mär" | "maer" | "mrz" | "mars" | "marzo" | "março"
        | "marco" | "maart" | "mrt" | "3月" => Some("Mar"),
        "avril" | "avr" | "abril" | "abr" | "aprile" | "4月" => Some("Apr"),
        "mai" | "mayo" | "maio" | "maggio" | "mag" | "magg" | "maj" | "mei" | "5月" => Some("May"),
        "juni" | "juin" | "junio" | "junho" | "giugno" | "giu" | "6月" => Some("Jun"),
        "juli" | "juillet" | "juil" | "juill" | "julio" | "julho" | "luglio" | "lug" | "7月" => {
            Some("Jul")
        }
        "août" | "aout" | "agosto" | "ago" | "ag" | "augusti" | "augustus" | "8月" => Some("Aug"),
        "sept" | "septembre" | "septiembre" | "setiembre" | "setembro" | "settembre" | "set"
        | "sett" | "9月" => Some("Sep"),
        "oktober" | "okt" | "octobre" | "octubre" | "outubro" | "out" | "ottobre" | "ott"
        | "10月" => Some("Oct"),
        "novembre" | "noviembre" | "novembro" | "11月" => Some("Nov"),
        "dezember" | "dez" | "décembre" | "decembre" | "déc" | "diciembre" | "dic" | "dezembro"
        | "dicembre" | "12月" => Some("Dec"),
        _ => None,
    }
}

fn clean_date_tokens(raw: &str) -> String {
    raw.split_whitespace()
        .filter(|tok| !tok.eq_ignore_ascii_case("de"))
        .map(|tok| {
            let (core, has_comma) = match tok.strip_suffix(',') {
                Some(s) => (s, true),
                None => (tok, false),
            };
            let no_dot = core.trim_end_matches('.');
            let lower = no_dot.to_lowercase();
            let normalized = if lower == "1er" {
                "1"
            } else if let Some(month) = delocalized_month(&lower) {
                month
            } else {
                no_dot
            };
            if has_comma {
                format!("{normalized},")
            } else {
                normalized.to_owned()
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
        "%Y年%m月%d日",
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

#[cfg(test)]
mod date_tests {
    use super::parse_iso_date;

    #[test]
    fn parse_iso_date_delocalizes_regional_amazon_dates() {
        for (raw, expected) in [
            // German
            ("25. März 2020", "2020-03-25"),
            ("10. Dez. 2020", "2020-12-10"),
            ("14. Mai 2024", "2024-05-14"),
            ("3. Okt. 2021", "2021-10-03"),
            ("25. Mär. 2020", "2020-03-25"),
            // French
            ("15 févr. 2020", "2020-02-15"),
            ("25 août 2020", "2020-08-25"),
            ("1er janvier 2020", "2020-01-01"),
            ("12 juil. 2020", "2020-07-12"),
            ("8 déc. 2020", "2020-12-08"),
            ("5 avr. 2020", "2020-04-05"),
            // Spanish
            ("25 de marzo de 2020", "2020-03-25"),
            ("10 de enero de 2020", "2020-01-10"),
            ("15 de diciembre de 2020", "2020-12-15"),
            // Portuguese
            ("25 de março de 2020", "2020-03-25"),
            ("10 de janeiro de 2020", "2020-01-10"),
            ("20 de outubro de 2020", "2020-10-20"),
            // Italian
            ("25 gennaio 2020", "2020-01-25"),
            ("10 enn. 2020", "2020-01-10"),
            ("15 febbr. 2020", "2020-02-15"),
            ("15 maggio 2020", "2020-05-15"),
            ("10 magg. 2020", "2020-05-10"),
            ("25 ag. 2020", "2020-08-25"),
            ("12 sett. 2020", "2020-09-12"),
            ("5 ott. 2020", "2020-10-05"),
            ("10 dicembre 2020", "2020-12-10"),
            ("8 dic. 2020", "2020-12-08"),
            // Dutch
            ("25 maart 2020", "2020-03-25"),
            ("15 mei 2020", "2020-05-15"),
            ("25 augustus 2020", "2020-08-25"),
            // Swedish
            ("25 januari 2020", "2020-01-25"),
            ("15 maj 2020", "2020-05-15"),
            ("10 okt. 2020", "2020-10-10"),
            // Japanese
            ("2020年3月25日", "2020-03-25"),
            ("2020年12月5日", "2020-12-05"),
            // Localized month + year
            ("März 2020", "2020-03"),
            ("marzo de 2020", "2020-03"),
        ] {
            assert_eq!(
                parse_iso_date(raw).as_deref(),
                Some(expected),
                "failed for localized date {raw:?}"
            );
        }
        assert_eq!(parse_iso_date("August 25, 24"), None);
    }

    #[test]
    fn canonical_language_normalizes_delimited_language_names() {
        assert_eq!(
            super::canonical_language("English, French", &['-', '_', ',']),
            Some("eng")
        );
        assert_eq!(
            super::canonical_language("Deutsch-DE", &['-', '_', ',']),
            Some("deu")
        );
        assert_eq!(
            super::canonical_language("English_US", &['-', '_']),
            Some("eng")
        );
        assert_eq!(super::canonical_languages("sr@latin"), "srp");
        assert_eq!(super::canonical_languages("de@euro"), "deu");
        assert_eq!(
            super::canonical_language("VOLAPÜK", &['-', '_', '@']),
            Some("vol")
        );
        assert_eq!(
            super::canonical_language("NORWEGIAN BOKMÅL", &['-', '_', '@']),
            Some("nob")
        );
    }
}
