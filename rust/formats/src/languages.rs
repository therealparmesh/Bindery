//! Calibre 9.20's ISO 639 lookup table, produced by upstream setup/translations.py.
//! Each row contains the three-letter code, optional two-letter code, and lookup name.
use std::{collections::HashMap, sync::LazyLock};

pub fn canonical(raw: &str) -> Option<&'static str> {
    static LOOKUP: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
        let rows = include_str!("languages.tsv").lines().map(|row| {
            let mut fields = row.splitn(3, '\t');
            (
                fields.next().unwrap(),
                fields.next().unwrap(),
                fields.next().unwrap(),
            )
        });
        let mut lookup: HashMap<_, _> = rows.clone().map(|(code, _, name)| (name, code)).collect();
        // A language code takes precedence over another language's name.
        for (code, short, _) in rows {
            lookup.insert(code, code);
            if !short.is_empty() {
                lookup.insert(short, code);
            }
        }
        for &(bib, term) in bindery_shared::text::ISO_639_2B {
            lookup.insert(bib, term);
        }
        lookup
    });
    let language = raw.split(['-', '_', '@']).next()?.trim().to_lowercase();
    LOOKUP
        .get(language.as_str())
        .or_else(|| LOOKUP.get(raw.trim().to_lowercase().as_str()))
        .copied()
}

fn script_subtag(part: &str) -> Option<&'static str> {
    if part.eq_ignore_ascii_case("hans") {
        Some("Hans")
    } else if part.eq_ignore_ascii_case("hant") {
        Some("Hant")
    } else if part.eq_ignore_ascii_case("cyrl") {
        Some("Cyrl")
    } else if part.eq_ignore_ascii_case("latn") {
        Some("Latn")
    } else {
        None
    }
}

pub(crate) fn short_code(iso3: &str) -> Option<&'static str> {
    static SHORT: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
        include_str!("languages.tsv")
            .lines()
            .filter_map(|row| {
                let mut fields = row.split('\t');
                let code = fields.next()?;
                let short = fields.next()?;
                (!short.is_empty()).then_some((code, short))
            })
            .collect()
    });
    SHORT.get(iso3).copied()
}

/// Raw lowercase English lookup name from Calibre's `languages.tsv` for a canonical ISO 639-3 code.
pub fn raw_name(iso3: &str) -> Option<&'static str> {
    static NAMES: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
        include_str!("languages.tsv")
            .lines()
            .filter_map(|row| {
                let mut fields = row.splitn(3, '\t');
                let code = fields.next()?;
                let _short = fields.next()?;
                let name = fields.next()?;
                Some((code, name))
            })
            .collect()
    });
    NAMES.get(iso3).copied()
}

pub(crate) fn locale(
    raw: &str,
) -> Option<(&'static str, Option<&'static str>, Option<&'static str>)> {
    static COUNTRIES: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
        let mut m = HashMap::new();
        for row in include_str!("country_codes.tsv").lines() {
            let (long, short) = row.split_once('\t').unwrap();
            m.insert(long, short);
            m.insert(short, short);
        }
        m
    });
    let trimmed = raw.trim();
    let mut parts = trimmed.split(['-', '_', '@']);
    let Some(language) = parts.next().and_then(canonical) else {
        return canonical(trimmed).map(|c| (c, None, None));
    };
    let mut script = None;
    let mut country = None;
    for part in parts {
        if script.is_none()
            && let Some(sc) = script_subtag(part)
        {
            script = Some(sc);
        } else if country.is_none()
            && let Some(&region) = COUNTRIES.get(part.to_uppercase().as_str())
        {
            country = Some(region);
        }
    }
    Some((language, script, country))
}

fn format_bcp47(code2: &str, script: Option<&str>, country: Option<&str>) -> String {
    match (script, country) {
        (Some(sc), Some(region)) => format!("{code2}-{sc}-{region}"),
        (Some(sc), None) => format!("{code2}-{sc}"),
        (None, Some(region)) => format!("{code2}-{region}"),
        (None, None) => code2.into(),
    }
}

pub(crate) fn bcp47(raw: &str) -> Option<String> {
    let (code, script, country) = locale(raw)?;
    Some(format_bcp47(
        short_code(code).unwrap_or(code),
        script,
        country,
    ))
}

/// OPF updates keep a publisher's script/country suffix unless the new metadata specifies one.
pub fn for_opf<'a>(original: impl Iterator<Item = &'a str>, requested: &str) -> Vec<String> {
    let originals: HashMap<_, _> = original
        .filter_map(locale)
        .map(|(code, script, country)| (code, (script, country)))
        .collect();
    requested
        .split(',')
        .filter_map(locale)
        .map(|(code, req_script, req_country)| {
            let code2 = short_code(code).unwrap_or(code);
            let (script, country) = if req_script.is_some() || req_country.is_some() {
                (req_script, req_country)
            } else {
                originals.get(code).copied().unwrap_or((None, None))
            };
            format_bcp47(code2, script, country)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hyphenated_language_names_and_bcp47_split_precedence() {
        assert_eq!(canonical("aka-BO"), Some("aka"));
        assert_eq!(locale("aka-BO"), Some(("aka", None, Some("BO"))));
        assert_eq!(bcp47("aka-BO").as_deref(), Some("ak-BO"));

        assert_eq!(canonical("serbo-croatian"), Some("hbs"));
        assert_eq!(canonical("  Judeo-Arabic  "), Some("jrb"));
        assert_eq!(locale("serbo-croatian"), Some(("hbs", None, None)));
        assert_eq!(locale("  Judeo-Arabic  "), Some(("jrb", None, None)));
        assert_eq!(bcp47("serbo-croatian").as_deref(), Some("sh"));
        assert_eq!(bcp47("judeo-arabic").as_deref(), Some("jrb"));
        assert_eq!(
            for_opf(std::iter::empty(), "serbo-croatian, judeo-arabic"),
            vec!["sh", "jrb"]
        );
        assert_eq!(
            for_opf(["sh-HR"].into_iter(), "serbo-croatian"),
            vec!["sh-HR"]
        );
        assert_eq!(canonical("unknown-lang"), None);
        assert_eq!(locale("unknown-lang"), None);
    }
}
