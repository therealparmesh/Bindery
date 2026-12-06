//! Calibre's automatic duplicate handling for desktop Add Books.
use crate::{
    Import, Result, add, connect, journal,
    metadata::{FormatChange, extension, format_change},
    preferences::{read_json, read_tweaks},
};
use regex::Regex;
use serde_json::Value;
use std::path::Path;

#[derive(PartialEq)]
enum Mode {
    Keep,
    Overwrite,
    NewRecord,
}

pub struct AutoMerge {
    mode: Mode,
    articles: Option<Regex>,
    space: Regex,
}

impl AutoMerge {
    pub fn configured() -> Option<Self> {
        let global = read_json("global.py.json");
        if global["add_formats_to_existing"] != true {
            return None;
        }
        let mode = match read_json("gui.json")["automerge"].as_str() {
            Some("overwrite") => Mode::Overwrite,
            Some("new record") => Mode::NewRecord,
            _ => Mode::Keep,
        };
        let tweaks = Value::Object(read_tweaks());
        let articles = crate::title_order::articles(&tweaks, &global, None);
        Some(Self {
            mode,
            articles,
            space: Regex::new(r"\s+").unwrap(),
        })
    }
    fn fuzzy_title(&self, title: &str) -> String {
        let mut title = title.trim().to_lowercase();
        title.retain(|ch| !r##"[](){}<>'";,:#"##.contains(ch));
        let title = self
            .articles
            .as_ref()
            .map(|r| r.replace(&title, ""))
            .unwrap_or_else(|| std::borrow::Cow::Borrowed(&title));
        self.space
            .replace_all(&title.replace(['-', '.', '_'], " "), " ")
            .into_owned()
    }

    /// Returns the number of new records and the number of existing editions processed.
    pub fn import(&self, root: &Path, file: &Path, mi: &Import) -> Result<(usize, usize)> {
        journal::recover(root)?;
        let ext = extension(file)?;
        let title = self.fuzzy_title(&mi.title);
        let authors: Vec<_> = if mi.authors.is_empty() {
            vec!["unknown".into()]
        } else {
            mi.authors.iter().map(|a| a.to_lowercase()).collect()
        };
        let langs: Vec<_> = mi
            .fields
            .get("languages")
            .into_iter()
            .flat_map(|l| l.split(','))
            .map(str::trim)
            .filter(|l| !l.is_empty() && *l != "und")
            .collect();
        let db = connect(root)?;
        let mut candidates = db.prepare("SELECT DISTINCT b.id,b.title,b.uuid FROM books b JOIN books_authors_link l ON l.book=b.id JOIN authors a ON a.id=l.author WHERE rune_lower(replace(a.name,'|',','))=? AND b.uuid IS NOT NULL ORDER BY b.id")?;
        let mut editions = Vec::new();
        let mut existing_format = false;
        for row in candidates.query_map([&authors[0]], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })? {
            let (id, other, uuid) = row?;
            if self.fuzzy_title(&other) != title {
                continue;
            }
            let m = crate::read_metadata(&db, id)?;
            let fields = |key: &str| {
                m[key]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
            };
            let names = fields("authors")
                .into_iter()
                .map(str::to_lowercase)
                .collect::<Vec<_>>();
            let other_langs = fields("languages");
            if authors.iter().all(|a| names.contains(a))
                && (langs.is_empty() || other_langs.is_empty() || langs == other_langs)
            {
                existing_format |= fields("formats")
                    .iter()
                    .any(|f| f.eq_ignore_ascii_case(&ext));
                editions.push((id, uuid));
            }
        }
        drop(candidates);
        drop(db);
        for (id, uuid) in &editions {
            format_change(
                root,
                *id,
                &ext,
                FormatChange::Update {
                    src: file,
                    uuid,
                    replace: self.mode == Mode::Overwrite,
                    archive: false,
                    cover: mi.cover.as_deref(),
                },
            )?;
        }
        let new = editions.is_empty() || (self.mode == Mode::NewRecord && existing_format);
        if new {
            add(root, file, mi)?;
        }
        Ok((usize::from(new), editions.len()))
    }
}
