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
        lookup
    });
    let language = raw.split(['-', '_', '@']).next()?.trim().to_lowercase();
    LOOKUP.get(language.as_str()).copied()
}

fn locale(raw: &str) -> Option<(&'static str, Option<&'static str>)> {
    static COUNTRIES: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
        let mut m = HashMap::new();
        for row in include_str!("country_codes.tsv").lines() {
            let (long, short) = row.split_once('\t').unwrap();
            m.insert(long, short);
            m.insert(short, short);
        }
        m
    });
    let mut parts = raw
        .trim()
        .split(['-', '_'])
        .filter(|s| !matches!(*s, "Cyrl" | "Latn"));
    let language = canonical(parts.next()?)?;
    let country = parts
        .next()
        .and_then(|c| COUNTRIES.get(c.to_uppercase().as_str()).copied());
    Some((language, country))
}

/// OPF updates keep a publisher's country suffix unless the new metadata specifies one.
pub(crate) fn for_opf<'a>(original: impl Iterator<Item = &'a str>, requested: &str) -> Vec<String> {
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
    let countries: HashMap<_, _> = original.filter_map(locale).collect();
    requested
        .split(',')
        .filter_map(locale)
        .map(|(code, country)| {
            let code2 = SHORT.get(code).copied().unwrap_or(code);
            match country.or_else(|| countries.get(code).copied().flatten()) {
                Some(region) => format!("{code2}-{region}"),
                None => code2.into(),
            }
        })
        .collect()
}
