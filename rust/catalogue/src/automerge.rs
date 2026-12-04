//! Calibre's automatic duplicate handling for desktop Add Books.
use crate::{
    Import, Result, add, connect, journal,
    metadata::{FormatChange, extension, format_change},
    preferences::config_dir,
};
use regex::Regex;
use serde_json::Value;
use std::{fs, path::Path};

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
        let dir = config_dir()?;
        let read = |name: &str| -> Value {
            fs::read(dir.join(name))
                .ok()
                .and_then(|v| serde_json::from_slice(&v).ok())
                .unwrap_or_default()
        };
        let global = read("global.py.json");
        if global["add_formats_to_existing"] != true {
            return None;
        }
        let mode = match read("gui.json")["automerge"].as_str() {
            Some("overwrite") => Mode::Overwrite,
            Some("new record") => Mode::NewRecord,
            _ => Mode::Keep,
        };
        let tweaks = read("tweaks.json");
        let locale = std::env::var("LC_ALL")
            .ok()
            .filter(|x| !x.is_empty())
            .or_else(|| std::env::var("LC_MESSAGES").ok())
            .or_else(|| std::env::var("LANG").ok())
            .unwrap_or_default();
        let lang = tweaks["default_language_for_title_sort"]
            .as_str()
            .or(global["language"].as_str())
            .unwrap_or(&locale)
            .split(['_', '-', '.'])
            .next()
            .unwrap_or("");
        let lang = isolang::Language::from_639_1(lang)
            .or_else(|| isolang::Language::from_639_3(lang))
            .map(|x| x.to_639_3())
            .unwrap_or("eng");
        let defaults: Value =
            serde_json::from_str(include_str!("title_articles.json")).expect("title articles");
        let patterns = tweaks["per_language_title_sort_articles"]
            .as_object()
            .unwrap_or_else(|| defaults.as_object().unwrap());
        let patterns = patterns
            .get(lang)
            .or_else(|| patterns.get("eng"))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("|")
            })
            .unwrap_or_else(|| r"(a|an|the)\s+".into());
        let articles = if patterns.is_empty() {
            None
        } else {
            Some(
                Regex::new(&format!("(?i)^({patterns})"))
                    .unwrap_or_else(|_| Regex::new(r"(?i)^(a|an|the)\s+").unwrap()),
            )
        };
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
