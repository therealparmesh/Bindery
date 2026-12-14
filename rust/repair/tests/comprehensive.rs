use bindery_repair::{Edition, Mode, Sources, edition, preview_with};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    sync::atomic::{AtomicBool, Ordering},
};
use zip::{ZipWriter, write::SimpleFileOptions};

struct MockSources {
    editions: BTreeMap<(String, String), Vec<Edition>>,
    covers: BTreeMap<String, Vec<u8>>,
}

impl Sources for MockSources {
    fn lookup(&mut self, store: &str, key: &str, _by_isbn: bool) -> Result<Vec<Edition>, String> {
        Ok(self
            .editions
            .get(&(store.to_owned(), key.to_owned()))
            .cloned()
            .unwrap_or_default())
    }
    fn download(&mut self, url: &str, _limit: usize) -> Result<Vec<u8>, String> {
        self.covers
            .get(url)
            .cloned()
            .ok_or_else(|| format!("missing mock cover {url}"))
    }
}

fn epub_with_copyright(path: &std::path::Path, isbn_line: &str) {
    let f = fs::File::create(path).unwrap();
    let mut z = ZipWriter::new(f);
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let defl = SimpleFileOptions::default();
    z.start_file("mimetype", stored).unwrap();
    z.write_all(b"application/epub+zip").unwrap();
    z.start_file("META-INF/container.xml", defl).unwrap();
    z.write_all(br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
    z.start_file("book.opf", defl).unwrap();
    z.write_all(br#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="u">id1</dc:identifier><dc:title>Draft Title</dc:title><dc:creator>Draft Author</dc:creator></metadata><manifest><item id="c" href="copy.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/></spine></package>"#).unwrap();
    z.start_file("copy.xhtml", defl).unwrap();
    z.write_all(
        format!("<html><body><p>Copyright 2024</p><p>{isbn_line}</p></body></html>").as_bytes(),
    )
    .unwrap();
    z.finish().unwrap();
}

fn sample_edition(source: &str, isbn: &str, title: &str, author: &str) -> Edition {
    Edition {
        source: source.into(),
        title: title.into(),
        authors: vec![author.into()],
        publisher: "Verified Press".into(),
        pubdate: "2024-03-15".into(),
        language: "eng".into(),
        series: "Verified Series".into(),
        number: Some(1.0),
        covers: vec![],
        needs_ebook_evidence: false,
        listed_isbn: isbn.into(),
    }
}

#[test]
fn isbn_normalizes_valid_isbn13_and_converts_valid_isbn10() {
    assert_eq!(edition::isbn("978-0-15-603030-4"), "9780156030304");
    assert_eq!(edition::isbn("0-15-603030-6"), "9780156030304");
    assert_eq!(edition::isbn("0-306-40615-2"), "9780306406157");
}

#[test]
fn isbn_rejects_bad_checksums_and_non_book_prefixes() {
    assert_eq!(edition::isbn("9780156030300"), "");
    assert_eq!(edition::isbn("1234567890123"), "");
    assert_eq!(edition::isbn("not-an-isbn"), "");
}

#[test]
fn asin_and_kindle_key_validation() {
    assert_eq!(edition::asin("b08n5wrwnw"), "B08N5WRWNW");
    assert!(edition::kindle_key("mobi-asin"));
    assert!(edition::kindle_key("amazon"));
    assert!(edition::kindle_key("amazon_uk"));
    assert!(!edition::kindle_key("isbn"));
    assert_eq!(edition::asin("not-valid!"), "");
}

#[test]
fn norm_and_known_filter_placeholders() {
    assert_eq!(edition::norm("  The   Book: A Story  "), "the book a story");
    assert!(!edition::known(""));
    assert!(!edition::known("Unknown"));
    assert!(edition::known("Frank Herbert"));
}

#[test]
fn edition_read_extracts_ebook_isbn_from_epub_copyright_page() {
    let dir = tempfile::tempdir().unwrap();
    let epub = dir.path().join("book.epub");
    epub_with_copyright(&epub, "eBook ISBN: 978-0-15-603030-4");
    let ev = edition::read(&epub).unwrap();
    assert!(ev.labelled.contains("9780156030304"), "{ev:?}");
}

#[test]
fn edition_read_handles_epub_without_isbns() {
    let dir = tempfile::tempdir().unwrap();
    let epub = dir.path().join("plain.epub");
    epub_with_copyright(&epub, "All rights reserved.");
    let ev = edition::read(&epub).unwrap();
    assert!(ev.isbns.is_empty());
}

#[test]
fn preview_and_apply_merge_mode_preserves_personal_fields_and_epub_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("book.epub");
    epub_with_copyright(&epub, "eBook ISBN: 978-0-15-603030-4");
    let orig_bytes = fs::read(&epub).unwrap();

    let id = bindery_catalogue::add(
        &lib,
        &epub,
        &bindery_catalogue::Import {
            title: "Draft Title".into(),
            authors: vec!["Draft Author".into()],
            fields: [
                ("tags".into(), "PersonalTag".into()),
                ("comments".into(), "<p>My review</p>".into()),
                ("rating".into(), "5".into()),
            ]
            .into_iter()
            .collect(),
            cover: None,
        },
    )
    .unwrap();

    let mut sources = MockSources {
        editions: BTreeMap::from([
            (
                ("Google Books".into(), "9780156030304".into()),
                vec![sample_edition(
                    "Google Books",
                    "9780156030304",
                    "Draft Title: Complete Edition",
                    "Draft Author",
                )],
            ),
            (
                ("Amazon Kindle".into(), "9780156030304".into()),
                vec![sample_edition(
                    "Amazon Kindle",
                    "9780156030304",
                    "Draft Title: Complete Edition",
                    "Draft Author",
                )],
            ),
        ]),
        covers: BTreeMap::new(),
    };
    let cancel = AtomicBool::new(false);
    let previews = preview_with(&lib, &[id], Mode::Merge, &cancel, &mut sources).unwrap();
    assert_eq!(previews.len(), 1);
    let p = &previews[0];
    assert!(
        p.actionable(),
        "skipped={:?} notes={:?}",
        p.skipped,
        p.notes
    );
    assert!(!p.descriptions().is_empty());
    assert!(p.apply(&lib).unwrap());

    let updated = bindery_catalogue::metadata(&lib, id).unwrap();
    assert_eq!(updated["title"], "Draft Title: Complete Edition");
    assert_eq!(updated["authors"], serde_json::json!(["Draft Author"]));
    assert_eq!(updated["publisher"], "Verified Press");
    // Merge mode keeps personal tags & rating.
    assert_eq!(updated["tags"], serde_json::json!(["PersonalTag"]));
    assert_eq!(updated["rating"], 5.0);

    // Original EPUB payload stays byte-identical after rename/apply.
    let opened = bindery_catalogue::library::Library::open(&lib).unwrap();
    let book = &opened.books[0];
    let saved = bindery_catalogue::library::format_file(
        &lib,
        &book.directory,
        &book.title,
        &book.formats[0],
    )
    .unwrap();
    assert_eq!(fs::read(saved).unwrap(), orig_bytes);
}

#[test]
fn preview_and_apply_wipe_mode_clears_personal_tags_and_comments() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("book.epub");
    epub_with_copyright(&epub, "eBook ISBN: 978-0-15-603030-4");

    let id = bindery_catalogue::add(
        &lib,
        &epub,
        &bindery_catalogue::Import {
            title: "Draft Title".into(),
            authors: vec!["Draft Author".into()],
            fields: [
                ("tags".into(), "OldTag".into()),
                ("comments".into(), "<p>Old comment</p>".into()),
            ]
            .into_iter()
            .collect(),
            cover: None,
        },
    )
    .unwrap();

    let mut sources = MockSources {
        editions: BTreeMap::from([(
            ("Google Books".into(), "9780156030304".into()),
            vec![sample_edition(
                "Google Books",
                "9780156030304",
                "Draft Title: Revised",
                "Draft Author",
            )],
        )]),
        covers: BTreeMap::new(),
    };
    let cancel = AtomicBool::new(false);
    let previews = preview_with(&lib, &[id], Mode::Wipe, &cancel, &mut sources).unwrap();
    assert!(previews[0].apply(&lib).unwrap());

    let updated = bindery_catalogue::metadata(&lib, id).unwrap();
    assert_eq!(updated["title"], "Draft Title: Revised");
    assert_eq!(updated["tags"], serde_json::json!([]));
}

#[test]
fn apply_refuses_stale_preview_after_concurrent_edit() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("book.epub");
    epub_with_copyright(&epub, "eBook ISBN: 978-0-15-603030-4");
    let id = bindery_catalogue::add(
        &lib,
        &epub,
        &bindery_catalogue::Import {
            title: "Draft Title".into(),
            authors: vec!["Draft Author".into()],
            ..Default::default()
        },
    )
    .unwrap();

    let mut sources = MockSources {
        editions: BTreeMap::from([(
            ("Google Books".into(), "9780156030304".into()),
            vec![sample_edition(
                "Google Books",
                "9780156030304",
                "Draft Title: Complete",
                "Draft Author",
            )],
        )]),
        covers: BTreeMap::new(),
    };
    let previews = preview_with(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
    )
    .unwrap();
    assert!(previews[0].actionable());

    // Mutate book between preview and apply -> apply must reject stale preview.
    bindery_catalogue::edit(
        &lib,
        id,
        &BTreeMap::from([("title".into(), "Edited Elsewhere".into())]),
        None,
    )
    .unwrap();
    assert!(previews[0].apply(&lib).is_err());
    assert_eq!(
        bindery_catalogue::metadata(&lib, id).unwrap()["title"],
        "Edited Elsewhere"
    );
}

#[test]
fn preview_rejects_conflicting_store_edition_identity() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("book.epub");
    epub_with_copyright(&epub, "eBook ISBN: 978-0-15-603030-4");
    let id = bindery_catalogue::add(
        &lib,
        &epub,
        &bindery_catalogue::Import {
            title: "Draft Title".into(),
            authors: vec!["Draft Author".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let mut sources = MockSources {
        editions: BTreeMap::from([(
            ("Google Books".into(), "9780156030304".into()),
            vec![sample_edition(
                "Google Books",
                "9780156030304",
                "Completely Unrelated Book",
                "Someone Else",
            )],
        )]),
        covers: BTreeMap::new(),
    };
    let previews = preview_with(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
    )
    .unwrap();
    assert!(!previews[0].actionable());
    assert!(previews[0].skipped.is_some());
}

#[test]
fn preview_skips_book_when_no_identifiers_or_sources_match() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let txt = dir.path().join("note.txt");
    fs::write(&txt, "No ISBN anywhere.").unwrap();
    let id = bindery_catalogue::add(
        &lib,
        &txt,
        &bindery_catalogue::Import {
            title: "Mystery".into(),
            authors: vec!["Unknown".into()],
            ..Default::default()
        },
    )
    .unwrap();

    let mut sources = MockSources {
        editions: BTreeMap::new(),
        covers: BTreeMap::new(),
    };
    let previews = preview_with(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
    )
    .unwrap();
    assert!(!previews[0].actionable());
    assert!(previews[0].skipped.is_some());
}

#[test]
fn preview_stops_cleanly_when_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let txt = dir.path().join("a.txt");
    fs::write(&txt, "body").unwrap();
    let id = bindery_catalogue::add(
        &lib,
        &txt,
        &bindery_catalogue::Import {
            title: "Cancel Me".into(),
            authors: vec!["Author".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let cancel = AtomicBool::new(true);
    assert!(cancel.load(Ordering::Relaxed));
    let mut sources = MockSources {
        editions: BTreeMap::new(),
        covers: BTreeMap::new(),
    };
    let res = preview_with(&lib, &[id], Mode::Merge, &cancel, &mut sources);
    assert!(res.is_err() || res.unwrap().is_empty());
}

#[test]
fn edition_read_extracts_hyphenated_isbn_split_by_inline_spans() {
    let dir = tempfile::tempdir().unwrap();
    let epub = dir.path().join("spanned.epub");
    epub_with_copyright(&epub, "eBook ISBN: 978-0-<span>15</span>-603030-4");
    let ev = edition::read(&epub).unwrap();
    assert!(ev.labelled.contains("9780156030304"), "{ev:?}");

    let epub2 = dir.path().join("spanned_multiline.epub");
    epub_with_copyright(
        &epub2,
        "Print ISBN: 978-1-73611-057-7<br/>eBook ISBN: 978-1-\n<span>73611</span>-059-1",
    );
    let ev2 = edition::read(&epub2).unwrap();
    assert!(ev2.labelled.contains("9781736110591"), "{ev2:?}");
    assert!(!ev2.labelled.contains("9781736110577"), "{ev2:?}");
}

#[test]
fn preview_omits_noop_author_sort_diff_when_author_sort_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("book.epub");
    epub_with_copyright(&epub, "eBook ISBN: 978-0-15-603030-4");

    // Stored author is inverted ("Author, Draft") so author_sort is already "Author, Draft".
    // Repair normalizes author to "Draft Author" whose computed author_sort is still "Author, Draft".
    let id = bindery_catalogue::add(
        &lib,
        &epub,
        &bindery_catalogue::Import {
            title: "Draft Title".into(),
            authors: vec!["Author, Draft".into()],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        bindery_catalogue::metadata(&lib, id).unwrap()["author_sort"],
        "Author, Draft"
    );

    let mut sources = MockSources {
        editions: BTreeMap::from([(
            ("Google Books".into(), "9780156030304".into()),
            vec![sample_edition(
                "Google Books",
                "9780156030304",
                "Draft Title",
                "Draft Author",
            )],
        )]),
        covers: BTreeMap::new(),
    };
    let previews = preview_with(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
    )
    .unwrap();
    let p = &previews[0];
    assert!(p.actionable(), "{p:?}");
    assert_eq!(
        p.changes.get("authors").map(String::as_str),
        Some("Draft Author")
    );
    assert!(
        !p.changes.contains_key("author_sort"),
        "spurious no-op author_sort change emitted: {:?}",
        p.changes
    );
    assert!(
        !p.descriptions()
            .iter()
            .any(|d| d.starts_with("author sort:")),
        "spurious author_sort diff in descriptions: {:?}",
        p.descriptions()
    );
    assert!(p.apply(&lib).unwrap());
    let updated = bindery_catalogue::metadata(&lib, id).unwrap();
    assert_eq!(updated["authors"], serde_json::json!(["Draft Author"]));
    assert_eq!(updated["author_sort"], "Author, Draft");
}

#[test]
fn verified_cover_selection_prefers_resolution_and_rejects_conflicting_art() {
    use image::{ImageFormat, Rgb, RgbImage};
    fn cover(width: u32, inverse: bool) -> Vec<u8> {
        let art = RgbImage::from_fn(width, width * 3 / 2, |x, y| {
            let bright = ((x + y) / (width / 16)).is_multiple_of(2) ^ inverse;
            Rgb([if bright { 240u8 } else { 20 }; 3])
        });
        let mut bytes = std::io::Cursor::new(Vec::new());
        art.write_to(&mut bytes, ImageFormat::Png).unwrap();
        bytes.into_inner()
    }
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let path = dir.path().join("book.epub");
    let isbn = "9780156030304";
    epub_with_copyright(&path, &format!("eBook ISBN: {isbn}"));
    let id = bindery_catalogue::add(
        &lib,
        &path,
        &bindery_catalogue::Import {
            title: "Draft Title".into(),
            authors: vec!["Draft Author".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let mut sources = MockSources {
        editions: BTreeMap::new(),
        covers: BTreeMap::new(),
    };
    for (store, width) in [
        ("Google Books", 320),
        ("Amazon Kindle", 480),
        ("Barnes & Noble", 640),
    ] {
        let mut book = sample_edition(store, isbn, "Draft Title", "Draft Author");
        book.covers.push(store.to_string());
        sources
            .editions
            .insert((store.into(), isbn.into()), vec![book]);
        sources.covers.insert(store.into(), cover(width, false));
    }
    let preview = |s: &mut MockSources| {
        preview_with(&lib, &[id], Mode::Merge, &AtomicBool::new(false), s)
            .unwrap()
            .remove(0)
    };
    let first = preview(&mut sources);
    assert!(
        first.replacement.as_ref() == Some(&sources.covers["Barnes & Noble"]),
        "{:?}",
        first.notes
    );
    sources
        .covers
        .insert("Barnes & Noble".into(), cover(640, true));
    let second = preview(&mut sources);
    assert!(second.replacement.is_none());
    assert!(second.notes.iter().any(|s| s.contains("artwork differs")));
}
