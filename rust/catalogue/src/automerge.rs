//! Calibre's automatic duplicate handling for desktop Add Books.
use crate::{
    Import, Result, add, journal,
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
        Some(Self { mode, articles })
    }
    fn fuzzy_title(&self, title: &str) -> String {
        let mut title = title.trim().to_lowercase();
        title.retain(|ch| !r##"[](){}<>'";,:#"##.contains(ch));
        let title = self
            .articles
            .as_ref()
            .map(|r| r.replace(&title, ""))
            .unwrap_or_else(|| std::borrow::Cow::Borrowed(&title));
        title
            .replace(['-', '.', '_'], " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Returns the number of new records and the number of existing editions changed.
    pub fn import(&self, root: &Path, file: &Path, mi: &Import) -> Result<(usize, usize)> {
        journal::recover(root)?;
        let ext = extension(file)?;
        let title = self.fuzzy_title(&mi.title);
        let authors: Vec<_> = if mi.authors.is_empty() {
            vec!["unknown".into()]
        } else {
            mi.authors.iter().map(|a| a.to_lowercase()).collect()
        };
        let mut langs = Vec::new();
        for raw in mi
            .fields
            .get("languages")
            .into_iter()
            .flat_map(|l| l.split(','))
            .map(str::trim)
            .filter(|l| !l.is_empty())
        {
            if let Some(code) = crate::languages::canonical(raw)
                && !matches!(code, "und" | "zxx" | "mis" | "mul")
                && !langs.contains(&code)
            {
                langs.push(code);
            }
        }
        let mut conn = crate::connect_read(root)?;
        let db = conn.transaction()?;
        let mut candidates = db.prepare("SELECT DISTINCT b.id,b.title,coalesce(b.uuid,'') FROM books b JOIN books_authors_link l ON l.book=b.id JOIN authors a ON a.id=l.author WHERE rune_lower(replace(a.name,'|',','))=? ORDER BY b.id")?;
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
        if editions.is_empty() || (self.mode == Mode::NewRecord && existing_format) {
            add(root, file, mi)?;
            return Ok((1, 0));
        }
        let mut updated = 0;
        for (id, uuid) in &editions {
            if format_change(
                root,
                *id,
                &ext,
                FormatChange::Update {
                    src: file,
                    uuid,
                    replace: self.mode == Mode::Overwrite,
                    archive: self.mode == Mode::Overwrite,
                    cover: mi.cover.as_deref(),
                },
            )? {
                updated += 1;
            }
        }
        Ok((0, updated))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_mode_counts_only_editions_that_changed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Library");
        crate::create(&root).unwrap();
        let mi = Import {
            title: "Guide".into(),
            authors: vec!["Writer".into()],
            ..Default::default()
        };
        let file = dir.path().join("Guide.txt");
        std::fs::write(&file, "original").unwrap();
        add(&root, &file, &mi).unwrap();
        let merger = AutoMerge {
            mode: Mode::Keep,
            articles: None,
        };
        assert_eq!(merger.import(&root, &file, &mi).unwrap(), (0, 0));
        let second = dir.path().join("Guide.md");
        std::fs::write(&second, "edition").unwrap();
        add(&root, &second, &mi).unwrap();
        assert_eq!(merger.import(&root, &file, &mi).unwrap(), (0, 1));
    }

    #[test]
    fn new_record_mode_creates_new_record_without_mutating_existing_editions() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();

        let txt1 = dir.path().join("a.txt");
        let md1 = dir.path().join("a.md");
        let txt2 = dir.path().join("b.txt");
        let epub1 = dir.path().join("a.epub");
        std::fs::write(&txt1, b"original txt").unwrap();
        std::fs::write(&md1, b"original md").unwrap();
        std::fs::write(&txt2, b"replacement txt").unwrap();
        std::fs::write(&epub1, b"new epub").unwrap();

        let mi_base = Import {
            title: "Same Title".into(),
            authors: vec!["Same Author".into()],
            ..Default::default()
        };
        let id1 = add(&lib, &txt1, &mi_base).unwrap();
        let id2 = add(&lib, &md1, &mi_base).unwrap();

        let merger = AutoMerge {
            mode: Mode::NewRecord,
            articles: None,
        };

        // Importing a format that already exists on edition 1 must create a new record
        // WITHOUT mutating edition 1 (cover/content) or attaching TXT to edition 2.
        let mut cover = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(2, 2, image::Rgb([10, 20, 30])))
            .write_to(
                &mut std::io::Cursor::new(&mut cover),
                image::ImageFormat::Jpeg,
            )
            .unwrap();
        let mi_dup = Import {
            title: "Same Title".into(),
            authors: vec!["Same Author".into()],
            cover: Some(cover),
            ..Default::default()
        };
        let (created, merged) = merger.import(&lib, &txt2, &mi_dup).unwrap();
        assert_eq!((created, merged), (1, 0));

        let opened = crate::library::Library::open(&lib).unwrap();
        assert_eq!(opened.books.len(), 3);
        let m1 = crate::metadata(&lib, id1).unwrap();
        let m2 = crate::metadata(&lib, id2).unwrap();
        assert_eq!(m1["formats"], serde_json::json!(["TXT"]));
        assert_eq!(m1["has_cover"], false);
        assert_eq!(m2["formats"], serde_json::json!(["MD"]));
        assert_eq!(m2["has_cover"], false);

        // When no existing edition has EPUB, NewRecord merges into existing editions.
        let (created2, merged2) = merger.import(&lib, &epub1, &mi_base).unwrap();
        assert_eq!((created2, merged2), (0, 3));
        assert_eq!(crate::library::Library::open(&lib).unwrap().books.len(), 3);
    }

    #[test]
    fn fuzzy_title_trims_punctuation_spaces_and_canonicalizes_languages() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();

        let txt = dir.path().join("book.txt");
        let epub = dir.path().join("book.epub");
        std::fs::write(&txt, b"txt").unwrap();
        std::fs::write(&epub, b"epub").unwrap();

        let id = add(
            &lib,
            &txt,
            &Import {
                title: "The Book".into(),
                authors: vec!["Author".into()],
                fields: std::collections::BTreeMap::from([("languages".into(), "eng".into())]),
                ..Default::default()
            },
        )
        .unwrap();

        let merger = AutoMerge {
            mode: Mode::Keep,
            articles: Some(Regex::new(r"(?i)^(the\s+)").unwrap()),
        };
        let (created, merged) = merger
            .import(
                &lib,
                &epub,
                &Import {
                    title: "The - Book.".into(),
                    authors: vec!["Author".into()],
                    fields: std::collections::BTreeMap::from([(
                        "languages".into(),
                        "English".into(),
                    )]),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!((created, merged), (0, 1));
        assert_eq!(
            crate::metadata(&lib, id).unwrap()["formats"],
            serde_json::json!(["EPUB", "TXT"])
        );
    }

    #[test]
    fn overwrite_mode_archives_replaced_format_to_caltrash() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();

        let v1 = dir.path().join("v1.txt");
        let v2 = dir.path().join("v2.txt");
        std::fs::write(&v1, b"first edition").unwrap();
        std::fs::write(&v2, b"second edition").unwrap();

        let mi = Import {
            title: "Overwrite Test".into(),
            authors: vec!["Author".into()],
            ..Default::default()
        };
        let id = add(&lib, &v1, &mi).unwrap();
        let merger = AutoMerge {
            mode: Mode::Overwrite,
            articles: None,
        };
        assert_eq!(merger.import(&lib, &v2, &mi).unwrap(), (0, 1));

        let opened = crate::library::Library::open(&lib).unwrap();
        let live = opened.books[0]
            .file(&lib, &opened.books[0].formats[0])
            .unwrap();
        assert_eq!(std::fs::read(&live).unwrap(), b"second edition");
        assert!(
            crate::removed_formats(&lib)
                .unwrap()
                .contains(&(id, "TXT".into()))
        );
        crate::restore_format(&lib, id, "TXT").unwrap();
        assert_eq!(std::fs::read(&live).unwrap(), b"first edition");
    }
}
