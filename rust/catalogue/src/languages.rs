//! Calibre 9.20's ISO 639 lookup table, produced by upstream setup/translations.py.
//! Each row contains the three-letter code, optional two-letter code, and lookup name.
use std::{collections::HashMap, sync::LazyLock};

pub(crate) fn canonical(raw: &str) -> Option<&'static str> {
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
