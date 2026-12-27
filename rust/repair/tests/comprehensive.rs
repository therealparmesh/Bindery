use bindery_repair::{Edition, Mode, Sources, decision::Decider, edition, preview_with_decider};
use std::{collections::BTreeMap, fs, io::Write, sync::atomic::AtomicBool};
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
    z.write_all(br#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="u">id1</dc:identifier><dc:title>Draft Title</dc:title><dc:creator xmlns:opf="http://www.idpf.org/2007/opf" opf:role="aut">Draft Author</dc:creator><dc:creator xmlns:opf="http://www.idpf.org/2007/opf" opf:role="edt">Other Editor</dc:creator><dc:publisher>File Press</dc:publisher></metadata><manifest><item id="c" href="copy.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/></spine></package>"#).unwrap();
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
        incomplete: false,
    }
}

#[test]
fn isbn_normalization_and_validation() {
    assert_eq!(edition::isbn("978-0-15-603030-4"), "9780156030304");
    assert_eq!(edition::isbn("0-15-603030-6"), "9780156030304");
    assert_eq!(edition::isbn("0-306-40615-2"), "9780306406157");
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
fn edition_read_extracts_ebook_isbn_and_handles_missing_isbns() {
    let dir = tempfile::tempdir().unwrap();
    let epub = dir.path().join("book.epub");
    epub_with_copyright(&epub, "eBook ISBN: 978-0-15-603030-4");
    let ev = edition::read(&epub).unwrap();
    assert!(ev.labelled.contains("9780156030304"), "{ev:?}");

    let alias = epub.with_extension("EPUB3");
    fs::copy(&epub, &alias).unwrap();
    assert_eq!(edition::read(&alias).unwrap().labelled, ev.labelled);

    let plain = dir.path().join("plain.epub");
    epub_with_copyright(&plain, "All rights reserved.");
    let ev = edition::read(&plain).unwrap();
    assert!(ev.isbns.is_empty());
    assert!(ev.labelled.is_empty());
}

#[test]
fn repair_rejects_a_different_programming_language_even_with_matching_author_and_isbn() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let isbn = "9780156030304";
    let id = bindery_catalogue::add_checked(
        &lib,
        None,
        &bindery_catalogue::Import {
            title: "C++ Primer".into(),
            authors: vec!["Dana Smith".into()],
            fields: BTreeMap::from([("identifiers".into(), format!("isbn:{isbn}"))]),
            ..Default::default()
        },
        true,
    )
    .unwrap()
    .unwrap();
    let mut sources = MockSources {
        editions: BTreeMap::from([(
            ("Apple Books".into(), isbn.into()),
            vec![sample_edition(
                "Apple Books",
                isbn,
                "C# Primer",
                "Dana Smith",
            )],
        )]),
        covers: BTreeMap::new(),
    };
    let preview = preview_with_decider(
        &lib,
        &[id],
        Mode::Wipe,
        &AtomicBool::new(false),
        &mut sources,
        None,
        |_, _| {},
    )
    .unwrap();
    assert!(preview[0].skipped.is_some(), "{:?}", preview[0].changes);
    assert!(
        preview[0]
            .notes
            .iter()
            .any(|s| s.contains("conflicts with the book"))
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
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        None,
        |_, _| {},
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
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        None,
        |_, _| {},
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
    let mut sources = MockSources {
        editions: BTreeMap::new(),
        covers: BTreeMap::new(),
    };
    let res = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &cancel,
        &mut sources,
        None,
        |_, _| {},
    );
    assert!(res.unwrap().is_empty());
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
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        None,
        |_, _| {},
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
        preview_with_decider(
            &lib,
            &[id],
            Mode::Merge,
            &AtomicBool::new(false),
            s,
            None,
            |_, _| {},
        )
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

#[test]
fn non_html_imprint_manifest_items_do_not_crowd_out_copyright_page() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("many-assets.epub");
    let f = fs::File::create(&path).unwrap();
    let mut z = ZipWriter::new(f);
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let defl = SimpleFileOptions::default();
    z.start_file("mimetype", stored).unwrap();
    z.write_all(b"application/epub+zip").unwrap();
    z.start_file("META-INF/container.xml", defl).unwrap();
    z.write_all(br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();

    let mut manifest = String::new();
    for i in 0..20 {
        manifest.push_str(&format!(
            r#"<item id="img{i}" href="images/imprint-{i}.png" media-type="image/png"/>"#
        ));
        z.start_file(format!("images/imprint-{i}.png"), defl)
            .unwrap();
        z.write_all(&[0u8; 8]).unwrap();
    }
    manifest
        .push_str(r#"<item id="c" href="copyright.xhtml" media-type="application/xhtml+xml"/>"#);
    let opf = format!(
        r#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="u">id1</dc:identifier><dc:title>Draft Title</dc:title><dc:creator>Draft Author</dc:creator></metadata><manifest>{manifest}</manifest><spine><itemref idref="c"/></spine></package>"#
    );
    z.start_file("book.opf", defl).unwrap();
    z.write_all(opf.as_bytes()).unwrap();
    z.start_file("copyright.xhtml", defl).unwrap();
    z.write_all(b"<html><body><p>eBook ISBN: 978-0-15-603030-4</p></body></html>")
        .unwrap();
    z.finish().unwrap();

    let ev = edition::read(&path).unwrap();
    assert!(ev.labelled.contains("9780156030304"), "{ev:?}");
}

#[test]
fn edition_read_ignores_lccn_ebook_and_extracts_urn_asin() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lccn-and-urn-asin.epub");
    let f = fs::File::create(&path).unwrap();
    let mut z = ZipWriter::new(f);
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let defl = SimpleFileOptions::default();
    z.start_file("mimetype", stored).unwrap();
    z.write_all(b"application/epub+zip").unwrap();
    z.start_file("META-INF/container.xml", defl).unwrap();
    z.write_all(br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
    z.start_file("book.opf", defl).unwrap();
    z.write_all(br#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="u">urn:asin:B07BYL6ZJ6</dc:identifier><dc:title>Draft Title</dc:title><dc:creator>Draft Author</dc:creator></metadata><manifest><item id="c" href="copy.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/></spine></package>"#).unwrap();
    z.start_file("copy.xhtml", defl).unwrap();
    // 2023046211 passes the ISBN-10 mod-11 checksum but is an LCCN, not an ISBN.
    z.write_all(b"<html><body><p>Identifiers: LCCN 2023046210 (print) | LCCN 2023046211 (ebook) | ISBN 9780593542927 (hardcover) | ISBN 9780593542934 (ebook)</p></body></html>").unwrap();
    z.finish().unwrap();

    let ev = edition::read(&path).unwrap();
    assert_eq!(
        ev.labelled.into_iter().collect::<Vec<_>>(),
        vec!["9780593542934"]
    );
    assert_eq!(ev.asins.into_iter().collect::<Vec<_>>(), vec!["B07BYL6ZJ6"]);
}

#[test]
fn preview_falls_back_to_asin_when_labelled_isbn_is_unlisted_and_matches_split_authors() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("book.epub");
    let f = fs::File::create(&epub).unwrap();
    let mut z = ZipWriter::new(f);
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let defl = SimpleFileOptions::default();
    z.start_file("mimetype", stored).unwrap();
    z.write_all(b"application/epub+zip").unwrap();
    z.start_file("META-INF/container.xml", defl).unwrap();
    z.write_all(br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
    z.start_file("book.opf", defl).unwrap();
    z.write_all(br#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf"><dc:identifier id="u" opf:scheme="MOBI-ASIN">B074TWG8V7</dc:identifier><dc:title>Draft Title: Old Subtitle</dc:title><dc:creator>Lancing, Logan &amp; Lindsay, James</dc:creator></metadata><manifest><item id="c" href="copy.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/></spine></package>"#).unwrap();
    z.start_file("copy.xhtml", defl).unwrap();
    z.write_all(b"<html><body><p>eBook ISBN: 978-0-15-603030-4</p></body></html>")
        .unwrap();
    z.finish().unwrap();

    let id = bindery_catalogue::add(
        &lib,
        &epub,
        &bindery_catalogue::Import {
            title: "Draft Title".into(),
            authors: vec!["Logan Lancing".into()],
            ..Default::default()
        },
    )
    .unwrap();

    // Case 1: ASIN matches the labelled ebook ISBN -> verified and keeps isbn.
    let mut matching_edition = sample_edition(
        "Amazon Kindle",
        "9780156030304",
        "Draft Title: Store Marketing Subtitle",
        "Logan Lancing",
    );
    matching_edition.authors.push("James Lindsay".into());
    let mut sources = MockSources {
        editions: BTreeMap::from([(
            ("Amazon Kindle".into(), "B074TWG8V7".into()),
            vec![matching_edition],
        )]),
        covers: BTreeMap::new(),
    };
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        None,
        |_, _| {},
    )
    .unwrap();
    assert!(previews[0].actionable(), "{:?}", previews[0]);
    assert_eq!(
        previews[0].changes.get("identifiers").map(String::as_str),
        Some("isbn:9780156030304")
    );

    // Case 2: ASIN lists a conflicting ISBN -> rejected.
    let conflicting = sample_edition(
        "Amazon Kindle",
        "9780306406157",
        "Draft Title: Store Marketing Subtitle",
        "Logan Lancing",
    );
    let mut sources = MockSources {
        editions: BTreeMap::from([(
            ("Amazon Kindle".into(), "B074TWG8V7".into()),
            vec![conflicting],
        )]),
        covers: BTreeMap::new(),
    };
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        None,
        |_, _| {},
    )
    .unwrap();
    assert!(previews[0].skipped.is_some(), "{:?}", previews[0]);
}

#[test]
fn preview_tests_multiple_ebook_isbns_and_picks_closest_match() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("multi.epub");
    epub_with_copyright(
        &epub,
        "EPUB ISBN: 978-0-15-603030-4<br/>Kindle ISBN: 978-0-306-40615-7",
    );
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

    // Both labelled ISBNs verify, but 9780306406157 is corroborated by two stores
    // with an exact title match while 9780156030304 only matches one store.
    let mut sources = MockSources {
        editions: BTreeMap::from([
            (
                ("Google Books".into(), "9780156030304".into()),
                vec![sample_edition(
                    "Google Books",
                    "9780156030304",
                    "Draft Title: Different Edition",
                    "Draft Author",
                )],
            ),
            (
                ("Google Books".into(), "9780306406157".into()),
                vec![sample_edition(
                    "Google Books",
                    "9780306406157",
                    "Draft Title",
                    "Draft Author",
                )],
            ),
            (
                ("Barnes & Noble".into(), "9780306406157".into()),
                vec![sample_edition(
                    "Barnes & Noble",
                    "9780306406157",
                    "Draft Title",
                    "Draft Author",
                )],
            ),
        ]),
        covers: BTreeMap::new(),
    };
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        None,
        |_, _| {},
    )
    .unwrap();
    let p = &previews[0];
    assert!(p.actionable(), "{p:?}");
    assert_eq!(
        p.changes.get("identifiers").map(String::as_str),
        Some("isbn:9780306406157")
    );
    assert!(
        p.notes
            .iter()
            .any(|n| n.contains("selected closest match (isbn:9780306406157)")),
        "{:?}",
        p.notes
    );
}

#[test]
fn edition_read_extracts_unlabelled_copyright_isbns_for_store_filtering() {
    let dir = tempfile::tempdir().unwrap();
    let epub = dir.path().join("unlabelled.epub");
    epub_with_copyright(
        &epub,
        "Hardcover ISBN 978-0-15-603030-4 | ISBN 978-0-306-40615-7",
    );
    let ev = edition::read(&epub).unwrap();
    assert!(ev.labelled.is_empty());
    assert!(ev.isbns.contains("9780156030304"), "{ev:?}");
    assert!(ev.isbns.contains("9780306406157"), "{ev:?}");
}

#[test]
fn edition_read_rejects_partial_numbers_and_non_isbn_labels() {
    let dir = tempfile::tempdir().unwrap();
    let epub = dir.path().join("boundaries.epub");
    epub_with_copyright(
        &epub,
        concat!(
            "Support: 1-800-555-0197 (ebook)<br/>",
            "DOI: 10.1000/0156030306 (ebook)<br/>",
            "DOI: 2023046211 (ebook)<br/>",
            "OCLC No. 2023046211 (ebook)<br/>",
            "OCLC Num. 2023046211 (ebook)<br/>",
            "LCCN. 2023046211 (ebook)<br/>",
            "eBook ISBN: 0156030306X<br/>",
            "eBook ISBN-13 978-0-15-603030-4<br/>",
            "Copyright 2024<br/>978-0-306-40615-7 (ebook)"
        ),
    );
    let ev = edition::read(&epub).unwrap();
    assert_eq!(
        ev.labelled.into_iter().collect::<Vec<_>>(),
        vec!["9780156030304", "9780306406157"]
    );
    assert!(ev.isbns.is_empty(), "{:?}", ev.isbns);
}

#[test]
fn edition_read_checks_opf_scheme_and_strips_isbn_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("opf-schemes.epub");
    let f = fs::File::create(&path).unwrap();
    let mut z = ZipWriter::new(f);
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let defl = SimpleFileOptions::default();
    z.start_file("mimetype", stored).unwrap();
    z.write_all(b"application/epub+zip").unwrap();
    z.start_file("META-INF/container.xml", defl).unwrap();
    z.write_all(br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
    z.start_file("book.opf", defl).unwrap();
    z.write_all(br#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf"><dc:identifier id="u" opf:scheme="LCCN">2023046211</dc:identifier><dc:identifier opf:scheme="OCLC">2023046211</dc:identifier><dc:identifier>isbn:978-0-15-603030-4</dc:identifier><dc:title>Draft Title</dc:title><dc:creator>Draft Author</dc:creator></metadata><manifest><item id="c" href="copy.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/></spine></package>"#).unwrap();
    z.start_file("copy.xhtml", defl).unwrap();
    z.write_all(b"<html><body><p>All rights reserved.</p></body></html>")
        .unwrap();
    z.finish().unwrap();

    let ev = edition::read(&path).unwrap();
    assert_eq!(
        ev.isbns.into_iter().collect::<Vec<_>>(),
        vec!["9780156030304"]
    );
    assert_eq!(edition::isbn("ISBN: 978-0-15-603030-4"), "9780156030304");
}

#[test]
fn edition_read_scans_body_br_div_direct_text_and_extra_blocks() {
    let dir = tempfile::tempdir().unwrap();
    for (name, body, expected) in [
        (
            "body-br.epub",
            "<body>eBook ISBN: 978-0-15-603030-4<br/>Copyright 2024</body>",
            "9780156030304",
        ),
        (
            "div-direct.epub",
            "<body><div>eBook ISBN: 978-0-306-40615-7<p>Copyright 2024</p></div></body>",
            "9780306406157",
        ),
        (
            "table-tr.epub",
            "<body><table><tr><td>eBook ISBN</td><td>978-0-15-603030-4</td></tr></table></body>",
            "9780156030304",
        ),
        (
            "dl-dd.epub",
            "<body><dl><dd>eBook ISBN: 978-0-306-40615-7</dd></dl></body>",
            "9780306406157",
        ),
        (
            "pre.epub",
            "<body><pre>eBook ISBN: 978-0-15-603030-4</pre></body>",
            "9780156030304",
        ),
        (
            "blockquote.epub",
            "<body><blockquote>eBook ISBN: 978-0-306-40615-7</blockquote></body>",
            "9780306406157",
        ),
    ] {
        let path = dir.path().join(name);
        let f = fs::File::create(&path).unwrap();
        let mut z = ZipWriter::new(f);
        let stored =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        let defl = SimpleFileOptions::default();
        z.start_file("mimetype", stored).unwrap();
        z.write_all(b"application/epub+zip").unwrap();
        z.start_file("META-INF/container.xml", defl).unwrap();
        z.write_all(br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
        z.start_file("book.opf", defl).unwrap();
        z.write_all(br#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="u">id1</dc:identifier><dc:title>Draft Title</dc:title><dc:creator>Draft Author</dc:creator></metadata><manifest><item id="c" href="copy.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/></spine></package>"#).unwrap();
        z.start_file("copy.xhtml", defl).unwrap();
        z.write_all(format!("<html>{body}</html>").as_bytes())
            .unwrap();
        z.finish().unwrap();

        let ev = edition::read(&path).unwrap();
        assert!(ev.labelled.contains(expected), "{name}: {ev:?}");
    }
}

#[test]
fn per_candidate_completeness_and_asin_fallback_after_isbn_conflict() {
    struct FallibleSources {
        editions: BTreeMap<(String, String), Vec<Edition>>,
        errors: BTreeMap<(String, String), String>,
    }
    impl Sources for FallibleSources {
        fn lookup(
            &mut self,
            store: &str,
            key: &str,
            _by_isbn: bool,
        ) -> Result<Vec<Edition>, String> {
            if let Some(err) = self.errors.get(&(store.to_owned(), key.to_owned())) {
                return Err(err.clone());
            }
            Ok(self
                .editions
                .get(&(store.to_owned(), key.to_owned()))
                .cloned()
                .unwrap_or_default())
        }
        fn download(&mut self, url: &str, _limit: usize) -> Result<Vec<u8>, String> {
            Err(format!("missing cover {url}"))
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();

    // Case 1: Candidate #1 errors on a store, candidate #2 succeeds cleanly across all stores.
    // Wipe mode should still clear unresolved series because the winning candidate was complete.
    let epub1 = dir.path().join("two-labelled.epub");
    epub_with_copyright(
        &epub1,
        "EPUB ISBN: 978-0-15-603030-4<br/>Kindle ISBN: 978-0-306-40615-7",
    );
    let id1 = bindery_catalogue::add(
        &lib,
        &epub1,
        &bindery_catalogue::Import {
            title: "Draft Title".into(),
            authors: vec!["Draft Author".into()],
            fields: BTreeMap::from([("series".into(), "Stale Series".into())]),
            ..Default::default()
        },
    )
    .unwrap();
    let mut clean_edition = sample_edition(
        "Google Books",
        "9780306406157",
        "Draft Title",
        "Draft Author",
    );
    clean_edition.series.clear();
    clean_edition.number = None;
    let mut sources = FallibleSources {
        editions: BTreeMap::from([(
            ("Google Books".into(), "9780306406157".into()),
            vec![clean_edition],
        )]),
        errors: BTreeMap::from([(
            ("Google Books".into(), "9780156030304".into()),
            "timeout".into(),
        )]),
    };
    let previews = preview_with_decider(
        &lib,
        &[id1],
        Mode::Wipe,
        &AtomicBool::new(false),
        &mut sources,
        None,
        |_, _| {},
    )
    .unwrap();
    assert!(previews[0].actionable(), "{:?}", previews[0]);
    assert_eq!(
        previews[0].changes.get("series").map(String::as_str),
        Some(""),
        "winning candidate was complete, so Wipe should clear stale series: {:?}",
        previews[0].changes
    );

    // Case 2: Unlabelled ISBN conflicts with a different book (no store outage) -> ASIN fallback
    // still runs; if the ISBN had a store error, ASIN fallback is blocked.
    let epub2 = dir.path().join("conflict-then-asin.epub");
    epub_with_copyright(&epub2, "ISBN: 978-0-15-603030-4");
    let id2 = bindery_catalogue::add(
        &lib,
        &epub2,
        &bindery_catalogue::Import {
            title: "Draft Title".into(),
            authors: vec!["Draft Author".into()],
            fields: BTreeMap::from([("identifiers".into(), "amazon:B074TWG8V7".into())]),
            ..Default::default()
        },
    )
    .unwrap();
    let mut conflict_sources = FallibleSources {
        editions: BTreeMap::from([
            (
                ("Google Books".into(), "9780156030304".into()),
                vec![sample_edition(
                    "Google Books",
                    "9780156030304",
                    "Unrelated Book",
                    "Other Author",
                )],
            ),
            (
                ("Amazon Kindle".into(), "B074TWG8V7".into()),
                vec![sample_edition(
                    "Amazon Kindle",
                    "",
                    "Draft Title",
                    "Draft Author",
                )],
            ),
        ]),
        errors: BTreeMap::new(),
    };
    let previews = preview_with_decider(
        &lib,
        &[id2],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut conflict_sources,
        None,
        |_, _| {},
    )
    .unwrap();
    assert!(previews[0].actionable(), "{:?}", previews[0]);

    let mut outage_sources = FallibleSources {
        editions: BTreeMap::from([(
            ("Amazon Kindle".into(), "B074TWG8V7".into()),
            vec![sample_edition(
                "Amazon Kindle",
                "",
                "Draft Title",
                "Draft Author",
            )],
        )]),
        errors: BTreeMap::from([(
            ("Google Books".into(), "9780156030304".into()),
            "HTTP 503".into(),
        )]),
    };
    let previews = preview_with_decider(
        &lib,
        &[id2],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut outage_sources,
        None,
        |_, _| {},
    )
    .unwrap();
    assert!(previews[0].skipped.is_some(), "{:?}", previews[0]);
}

#[test]
fn amazon_isbn10_identifiers_are_extracted_as_isbns_from_opf_and_library() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("amazon-isbn10.epub");
    let f = fs::File::create(&path).unwrap();
    let mut z = ZipWriter::new(f);
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let defl = SimpleFileOptions::default();
    z.start_file("mimetype", stored).unwrap();
    z.write_all(b"application/epub+zip").unwrap();
    z.start_file("META-INF/container.xml", defl).unwrap();
    z.write_all(br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
    z.start_file("book.opf", defl).unwrap();
    z.write_all(br#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf"><dc:identifier id="u" opf:scheme="AMAZON">0156030306</dc:identifier><dc:identifier opf:scheme="AMAZON_UK">0-8044-2957-x</dc:identifier><dc:identifier>urn:asin:0306406152</dc:identifier><dc:identifier opf:scheme="LCCN">2023046211</dc:identifier><dc:title>Draft Title</dc:title><dc:creator>Draft Author</dc:creator></metadata><manifest><item id="c" href="copy.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/></spine></package>"#).unwrap();
    z.start_file("copy.xhtml", defl).unwrap();
    z.write_all(b"<html><body><p>All rights reserved.</p></body></html>")
        .unwrap();
    z.finish().unwrap();

    let ev = edition::read(&path).unwrap();
    assert!(ev.asins.is_empty(), "{ev:?}");
    assert_eq!(
        ev.isbns.into_iter().collect::<Vec<_>>(),
        vec!["9780156030304", "9780306406157", "9780804429573"]
    );

    // Library metadata with only amazon:<ISBN-10> also resolves as an ISBN.
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let plain = dir.path().join("plain.epub");
    epub_with_copyright(&plain, "All rights reserved.");
    let id = bindery_catalogue::add(
        &lib,
        &plain,
        &bindery_catalogue::Import {
            title: "Draft Title".into(),
            authors: vec!["Draft Author".into()],
            fields: BTreeMap::from([("identifiers".into(), "amazon:0156030306".into())]),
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
                "Draft Title",
                "Draft Author",
            )],
        )]),
        covers: BTreeMap::new(),
    };
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        None,
        |_, _| {},
    )
    .unwrap();
    assert!(previews[0].actionable(), "{:?}", previews[0]);
    assert_eq!(
        previews[0].changes.get("identifiers").map(String::as_str),
        Some("isbn:9780156030304")
    );
}

#[test]
fn kindle_listed_isbn_upgrade_requires_confirmed_ebook_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let plain = dir.path().join("plain.epub");
    epub_with_copyright(&plain, "All rights reserved.");
    let id = bindery_catalogue::add(
        &lib,
        &plain,
        &bindery_catalogue::Import {
            title: "Draft Title".into(),
            authors: vec!["Draft Author".into()],
            fields: BTreeMap::from([("identifiers".into(), "amazon:B074TWG8V7".into())]),
            ..Default::default()
        },
    )
    .unwrap();

    // Unconfirmed Google Atom feed hit (needs_ebook_evidence: true) must NOT upgrade the ASIN.
    let mut unconfirmed_google = sample_edition(
        "Google Books",
        "9780156030304",
        "Draft Title",
        "Draft Author",
    );
    unconfirmed_google.needs_ebook_evidence = true;
    unconfirmed_google.publisher = "Print Press".into();
    let mut sources = MockSources {
        editions: BTreeMap::from([
            (
                ("Amazon Kindle".into(), "B074TWG8V7".into()),
                vec![sample_edition(
                    "Amazon Kindle",
                    "9780156030304",
                    "Draft Title",
                    "Draft Author",
                )],
            ),
            (
                ("Google Books".into(), "9780156030304".into()),
                vec![unconfirmed_google],
            ),
        ]),
        covers: BTreeMap::new(),
    };
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        None,
        |_, _| {},
    )
    .unwrap();
    assert!(previews[0].actionable(), "{:?}", previews[0]);
    assert!(
        !previews[0].changes.contains_key("identifiers"),
        "unconfirmed feed hit must not upgrade amazon:B074TWG8V7: {:?}",
        previews[0].changes
    );
    assert_eq!(
        previews[0].changes.get("publisher").map(String::as_str),
        Some("Verified Press")
    );

    // Confirmed ebook listing (needs_ebook_evidence: false) DOES upgrade to isbn.
    sources
        .editions
        .get_mut(&("Google Books".into(), "9780156030304".into()))
        .unwrap()[0]
        .needs_ebook_evidence = false;
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        None,
        |_, _| {},
    )
    .unwrap();
    assert!(previews[0].actionable(), "{:?}", previews[0]);
    assert_eq!(
        previews[0].changes.get("identifiers").map(String::as_str),
        Some("isbn:9780156030304")
    );
}

#[test]
fn merge_preserves_custom_identifier_with_comma_colon_and_reports_progress() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("book.epub");
    epub_with_copyright(&epub, "eBook ISBN: 978-0-15-603030-4");
    let custom_val = "https://example.org/a, ref:123";
    let id = bindery_catalogue::add(
        &lib,
        &epub,
        &bindery_catalogue::Import {
            title: "Draft Title".into(),
            authors: vec!["Draft Author".into()],
            fields: BTreeMap::from([(
                "identifiers".into(),
                serde_json::json!({"custom": custom_val}).to_string(),
            )]),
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
                "Draft Title",
                "Draft Author",
            )],
        )]),
        covers: BTreeMap::new(),
    };
    let mut ticks = Vec::new();
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        None,
        |done, total| ticks.push((done, total)),
    )
    .unwrap();
    assert_eq!(ticks, vec![(1, 1)]);
    assert!(previews[0].actionable(), "{:?}", previews[0]);
    assert!(
        previews[0]
            .descriptions()
            .iter()
            .any(|d| d.contains(&format!("custom:{custom_val}")))
    );
    assert!(previews[0].apply(&lib).unwrap());
    let updated = bindery_catalogue::metadata(&lib, id).unwrap();
    assert_eq!(updated["identifiers"]["custom"], custom_val);
    assert_eq!(updated["identifiers"]["isbn"], "9780156030304");
}

#[test]
fn per_field_store_precedence_applies_independently_by_field() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("precedence.epub");
    let isbn = "9780156030304";
    epub_with_copyright(&epub, &format!("eBook ISBN: {isbn}"));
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

    // Case 1: Apple Books wins title/authors/language; Amazon Kindle wins series/number;
    // when Apple Books has no publisher, Amazon Kindle / B&N beats Google Books ("Macmillan + ORM").
    let apple = Edition {
        source: "Apple Books".into(),
        title: "Draft Title: Apple Subtitle".into(),
        authors: vec!["Draft Author".into(), "Co Author".into()],
        publisher: String::new(),
        pubdate: "2024-03-15".into(),
        language: "fra".into(),
        series: "Apple Series".into(),
        number: Some(9.0),
        covers: vec![],
        needs_ebook_evidence: false,
        listed_isbn: isbn.into(),
        incomplete: false,
    };
    let google = Edition {
        source: "Google Books".into(),
        title: "Draft Title: Google Subtitle".into(),
        authors: vec!["Draft Author".into()],
        publisher: "Macmillan + ORM".into(),
        pubdate: "2024-03-15".into(),
        language: "eng".into(),
        series: "Google Series".into(),
        number: Some(4.0),
        covers: vec![],
        needs_ebook_evidence: false,
        listed_isbn: isbn.into(),
        incomplete: false,
    };
    let amazon = Edition {
        source: "Amazon Kindle".into(),
        title: "Draft Title: Kindle Subtitle".into(),
        authors: vec!["Draft Author".into()],
        publisher: "Macmillan".into(),
        pubdate: "2024-03-15".into(),
        language: "eng".into(),
        series: "Kindle Series".into(),
        number: Some(2.0),
        covers: vec![],
        needs_ebook_evidence: false,
        listed_isbn: isbn.into(),
        incomplete: false,
    };
    let bn = Edition {
        source: "Barnes & Noble".into(),
        title: "Draft Title: BN Subtitle".into(),
        authors: vec!["Draft Author".into()],
        publisher: "Tor Books".into(),
        pubdate: "2024-03-15".into(),
        language: "eng".into(),
        series: "BN Series".into(),
        number: Some(3.0),
        covers: vec![],
        needs_ebook_evidence: false,
        listed_isbn: isbn.into(),
        incomplete: false,
    };

    let mut sources = MockSources {
        editions: BTreeMap::from([
            (("Apple Books".into(), isbn.into()), vec![apple]),
            (("Google Books".into(), isbn.into()), vec![google]),
            (("Amazon Kindle".into(), isbn.into()), vec![amazon]),
            (("Barnes & Noble".into(), isbn.into()), vec![bn]),
        ]),
        covers: BTreeMap::new(),
    };

    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        None,
        |_, _| {},
    )
    .unwrap();
    let p = &previews[0];
    assert!(p.actionable(), "{p:?}");
    assert_eq!(
        p.changes.get("title").map(String::as_str),
        Some("Draft Title: Apple Subtitle")
    );
    assert_eq!(
        p.changes.get("authors").map(String::as_str),
        Some("Draft Author & Co Author")
    );
    assert_eq!(p.changes.get("languages").map(String::as_str), Some("fra"));
    assert_eq!(
        p.changes.get("publisher").map(String::as_str),
        Some("Macmillan")
    );
    assert_eq!(
        p.changes.get("series").map(String::as_str),
        Some("Kindle Series")
    );
    assert_eq!(p.changes.get("series_index").map(String::as_str), Some("2"));

    // Case 2: Without Amazon publisher, Barnes & Noble still beats Google Books ("Macmillan + ORM").
    sources
        .editions
        .get_mut(&("Amazon Kindle".into(), isbn.into()))
        .unwrap()[0]
        .publisher
        .clear();
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        None,
        |_, _| {},
    )
    .unwrap();
    assert_eq!(
        previews[0].changes.get("publisher").map(String::as_str),
        Some("Tor Books")
    );

    // Case 3: When Apple Books supplies a publisher, Apple Books wins publisher.
    sources
        .editions
        .get_mut(&("Apple Books".into(), isbn.into()))
        .unwrap()[0]
        .publisher = "Apple Press".into();
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        None,
        |_, _| {},
    )
    .unwrap();
    assert_eq!(
        previews[0].changes.get("publisher").map(String::as_str),
        Some("Apple Press")
    );
}

#[test]
fn pubdate_picks_earliest_valid_full_date_and_handles_invalid_and_partial_dates() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("dates.epub");
    let isbn = "9780156030304";
    epub_with_copyright(&epub, &format!("eBook ISBN: {isbn}"));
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

    // Case 1: Apple Books has a later reissue date, Google Books has an invalid earlier date,
    // Amazon Kindle has conflicting intra-store dates, and Barnes & Noble has the earliest valid full date.
    let mut apple = sample_edition("Apple Books", isbn, "Draft Title", "Draft Author");
    apple.pubdate = "2025-06-01".into();

    let mut google_invalid = sample_edition("Google Books", isbn, "Draft Title", "Draft Author");
    google_invalid.pubdate = "2020-02-30".into();

    let mut amazon_a = sample_edition("Amazon Kindle", isbn, "Draft Title", "Draft Author");
    amazon_a.pubdate = "2021-01-10".into();
    let mut amazon_b = sample_edition("Amazon Kindle", isbn, "Draft Title", "Draft Author");
    amazon_b.pubdate = "2022-05-20".into();

    let mut bn = sample_edition("Barnes & Noble", isbn, "Draft Title", "Draft Author");
    bn.pubdate = "2023-04-12".into();

    let mut sources = MockSources {
        editions: BTreeMap::from([
            (("Apple Books".into(), isbn.into()), vec![apple]),
            (("Google Books".into(), isbn.into()), vec![google_invalid]),
            (
                ("Amazon Kindle".into(), isbn.into()),
                vec![amazon_a, amazon_b],
            ),
            (("Barnes & Noble".into(), isbn.into()), vec![bn]),
        ]),
        covers: BTreeMap::new(),
    };
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        None,
        |_, _| {},
    )
    .unwrap();
    let p = &previews[0];
    assert!(p.actionable(), "{p:?}");
    assert_eq!(
        p.changes.get("pubdate").map(String::as_str),
        Some("2023-04-12T12:00:00+00:00")
    );
    assert!(
        p.notes
            .iter()
            .any(|n| n.contains("Store publication dates differ") && n.contains("2023-04-12")),
        "{:?}",
        p.notes
    );
    assert!(
        p.notes
            .iter()
            .any(|n| n.contains("Google Books supplied an invalid")),
        "{:?}",
        p.notes
    );
    assert!(
        p.notes
            .iter()
            .any(|n| n.contains("Amazon Kindle has conflicting")),
        "{:?}",
        p.notes
    );

    // Case 2: Tie on earliest valid full date breaks by STORES order (Google Books before Barnes & Noble).
    let mut google_tie = sample_edition("Google Books", isbn, "Draft Title", "Draft Author");
    google_tie.pubdate = "2023-04-12".into();
    sources
        .editions
        .insert(("Google Books".into(), isbn.into()), vec![google_tie]);
    sources
        .editions
        .remove(&("Amazon Kindle".into(), isbn.into()));
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        None,
        |_, _| {},
    )
    .unwrap();
    let p = &previews[0];
    assert_eq!(
        p.changes.get("pubdate").map(String::as_str),
        Some("2023-04-12T12:00:00+00:00")
    );
    assert!(
        p.notes
            .iter()
            .any(|n| n.contains("Google Books (2023-04-12)")),
        "{:?}",
        p.notes
    );

    // Case 3: Partial dates only -> falls back to partial-date refinement and leaves pubdate unresolved.
    let mut apple_partial = sample_edition("Apple Books", isbn, "Draft Title", "Draft Author");
    apple_partial.pubdate = "2023".into();
    let mut google_partial = sample_edition("Google Books", isbn, "Draft Title", "Draft Author");
    google_partial.pubdate = "2024-05".into();
    let mut partial_sources = MockSources {
        editions: BTreeMap::from([
            (("Apple Books".into(), isbn.into()), vec![apple_partial]),
            (("Google Books".into(), isbn.into()), vec![google_partial]),
        ]),
        covers: BTreeMap::new(),
    };
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut partial_sources,
        None,
        |_, _| {},
    )
    .unwrap();
    let p = &previews[0];
    assert!(!p.changes.contains_key("pubdate"), "{:?}", p.changes);
    assert!(
        p.notes
            .iter()
            .any(|n| n.contains("Ebook publication day unresolved")),
        "{:?}",
        p.notes
    );
}

#[test]
fn mode_wipe_preserves_fields_when_winning_row_is_incomplete() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("wipe_incomplete.epub");
    let isbn = "9780156030304";
    epub_with_copyright(&epub, &format!("eBook ISBN: {isbn}"));
    let id = bindery_catalogue::add(
        &lib,
        &epub,
        &bindery_catalogue::Import {
            title: "Draft Title".into(),
            authors: vec!["Draft Author".into()],
            fields: BTreeMap::from([
                ("publisher".into(), "Existing Publisher".into()),
                ("languages".into(), "eng".into()),
                ("series".into(), "Existing Series".into()),
                ("series_index".into(), "2".into()),
                ("pubdate".into(), "2022-01-01T12:00:00+00:00".into()),
            ]),
            ..Default::default()
        },
    )
    .unwrap();

    let incomplete_apple = Edition {
        source: "Apple Books".into(),
        title: "Draft Title".into(),
        authors: vec!["Draft Author".into()],
        publisher: String::new(),
        pubdate: "2024-03-15".into(),
        language: String::new(),
        series: String::new(),
        number: None,
        covers: vec![],
        needs_ebook_evidence: true,
        listed_isbn: String::new(),
        incomplete: true,
    };
    let mut sources = MockSources {
        editions: BTreeMap::from([(("Apple Books".into(), isbn.into()), vec![incomplete_apple])]),
        covers: BTreeMap::new(),
    };

    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Wipe,
        &AtomicBool::new(false),
        &mut sources,
        None,
        |_, _| {},
    )
    .unwrap();
    let p = &previews[0];
    assert!(p.skipped.is_none(), "{p:?}");
    assert!(!p.changes.contains_key("publisher"), "{:?}", p.changes);
    assert!(!p.changes.contains_key("languages"), "{:?}", p.changes);
    assert!(!p.changes.contains_key("series"), "{:?}", p.changes);
    assert_eq!(
        p.changes.get("pubdate").map(String::as_str),
        Some("2024-03-15T12:00:00+00:00")
    );
}

#[test]
fn unverified_degraded_row_does_not_confirm_unlabelled_isbn() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("unlabelled.epub");
    let isbn = "9780156030304";
    // Plain "ISBN:" without an ebook label requires store ebook confirmation.
    epub_with_copyright(&epub, &format!("ISBN: {isbn}"));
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

    let degraded = Edition {
        source: "Apple Books".into(),
        title: "Draft Title".into(),
        authors: vec!["Draft Author".into()],
        pubdate: "2024-03-15".into(),
        needs_ebook_evidence: true,
        listed_isbn: String::new(),
        incomplete: true,
        ..Default::default()
    };
    let mut sources = MockSources {
        editions: BTreeMap::from([(("Apple Books".into(), isbn.into()), vec![degraded])]),
        covers: BTreeMap::new(),
    };

    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        None,
        |_, _| {},
    )
    .unwrap();
    assert_eq!(
        previews[0].skipped.as_deref(),
        Some("no verified ebook edition")
    );
}

#[test]
fn store_row_with_empty_authors_is_rejected_when_local_authors_known() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("empty_authors.epub");
    let isbn = "9780156030304";
    epub_with_copyright(&epub, &format!("eBook ISBN: {isbn}"));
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

    let mut no_authors = sample_edition("Apple Books", isbn, "Draft Title", "Draft Author");
    no_authors.authors.clear();
    let mut sources = MockSources {
        editions: BTreeMap::from([(("Apple Books".into(), isbn.into()), vec![no_authors])]),
        covers: BTreeMap::new(),
    };

    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        None,
        |_, _| {},
    )
    .unwrap();
    assert_eq!(
        previews[0].skipped.as_deref(),
        Some("no verified ebook edition")
    );
    assert!(
        previews[0]
            .notes
            .iter()
            .any(|n| n.contains("conflicts with the book title or authors")),
        "{:?}",
        previews[0].notes
    );
}

struct MockDecider {
    pick: usize,
    prob: f32,
    calls: usize,
}

impl Decider for MockDecider {
    fn choose(
        &mut self,
        _state: &str,
        _question: &str,
        options: &[(&str, &str)],
    ) -> Result<Option<(usize, f32)>, String> {
        self.calls += 1;
        Ok((self.pick < options.len()).then_some((self.pick, self.prob)))
    }
}

#[test]
fn decider_resolves_title_and_publisher_conflicts_above_threshold() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("conflict.epub");
    let isbn = "9780156030304";
    epub_with_copyright(&epub, &format!("eBook ISBN: {isbn}"));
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

    let mut apple = sample_edition(
        "Apple Books",
        isbn,
        "Draft Title: A Bestselling Promo Edition",
        "Draft Author",
    );
    apple.publisher = "BigCorp + ORM".into();
    let mut google = sample_edition("Google Books", isbn, "Draft Title", "Draft Author");
    google.publisher = "O'Reilly Media".into();

    let mut sources = MockSources {
        editions: BTreeMap::from([
            (("Apple Books".into(), isbn.into()), vec![apple]),
            (("Google Books".into(), isbn.into()), vec![google]),
        ]),
        covers: BTreeMap::new(),
    };

    // High confidence picks option 1 (Google Books) over higher-precedence Apple Books.
    let mut decider = MockDecider {
        pick: 1,
        prob: 0.91,
        calls: 0,
    };
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        Some(&mut decider),
        |_, _| {},
    )
    .unwrap();
    assert_eq!(decider.calls, 2);
    // Title stayed "Draft Title" (so no title change needed).
    assert!(
        !previews[0].changes.contains_key("title"),
        "{:?}",
        previews[0].changes
    );
    assert_eq!(
        previews[0].changes.get("publisher").map(String::as_str),
        Some("O'Reilly Media")
    );
    assert!(
        previews[0]
            .notes
            .iter()
            .any(|n| n.contains("Local decision model chose title from Google Books (91%)")),
        "{:?}",
        previews[0].notes
    );
    assert!(
        previews[0]
            .notes
            .iter()
            .any(|n| n.contains("Local decision model chose publisher from Google Books (91%)")),
        "{:?}",
        previews[0].notes
    );
}

#[test]
fn decider_falls_back_to_store_precedence_below_confidence_threshold() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("fallback.epub");
    let isbn = "9780156030304";
    epub_with_copyright(&epub, &format!("eBook ISBN: {isbn}"));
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

    let mut apple = sample_edition(
        "Apple Books",
        isbn,
        "Draft Title: Apple Subtitle",
        "Draft Author",
    );
    apple.publisher = "Apple Imprint".into();
    let mut google = sample_edition("Google Books", isbn, "Draft Title", "Draft Author");
    google.publisher = "Google Imprint".into();

    let mut sources = MockSources {
        editions: BTreeMap::from([
            (("Apple Books".into(), isbn.into()), vec![apple]),
            (("Google Books".into(), isbn.into()), vec![google]),
        ]),
        covers: BTreeMap::new(),
    };

    // Confidence 0.79 is below CONFIDENCE_THRESHOLD (0.80) -> deterministic Apple Books wins.
    let mut decider = MockDecider {
        pick: 1,
        prob: 0.79,
        calls: 0,
    };
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        Some(&mut decider),
        |_, _| {},
    )
    .unwrap();
    assert_eq!(decider.calls, 2);
    assert_eq!(
        previews[0].changes.get("title").map(String::as_str),
        Some("Draft Title: Apple Subtitle")
    );
    assert_eq!(
        previews[0].changes.get("publisher").map(String::as_str),
        Some("Apple Imprint")
    );
    assert!(
        !previews[0]
            .notes
            .iter()
            .any(|n| n.contains("Local decision model chose")),
        "{:?}",
        previews[0].notes
    );
}

#[test]
fn decider_protects_clean_existing_title_from_single_store_marketing_blurb() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("blurb.epub");
    let isbn = "9780156030304";
    epub_with_copyright(&epub, &format!("eBook ISBN: {isbn}"));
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

    let kindle = sample_edition(
        "Amazon Kindle",
        isbn,
        "Draft Title: The #1 New York Times Bestselling Deluxe Collector's Edition",
        "Draft Author",
    );
    let mut sources = MockSources {
        editions: BTreeMap::from([(("Amazon Kindle".into(), isbn.into()), vec![kindle])]),
        covers: BTreeMap::new(),
    };

    // Option 0 is "Keep existing title".
    let mut decider = MockDecider {
        pick: 0,
        prob: 0.94,
        calls: 0,
    };
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        Some(&mut decider),
        |_, _| {},
    )
    .unwrap();
    assert_eq!(decider.calls, 1);
    assert!(
        !previews[0].changes.contains_key("title"),
        "expected existing title to be preserved, got {:?}",
        previews[0].changes
    );
    assert!(
        previews[0]
            .notes
            .iter()
            .any(|n| n.contains("Local decision model chose existing title (94%)")),
        "{:?}",
        previews[0].notes
    );
}

#[test]
fn decider_mode_wipe_skips_single_store_existing_title_guard() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("wipe_blurb.epub");
    let isbn = "9780156030304";
    epub_with_copyright(&epub, &format!("eBook ISBN: {isbn}"));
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

    let long_title = "Draft Title: The #1 New York Times Bestselling Deluxe Collector's Edition";
    let kindle = sample_edition("Amazon Kindle", isbn, long_title, "Draft Author");
    let mut sources = MockSources {
        editions: BTreeMap::from([(("Amazon Kindle".into(), isbn.into()), vec![kindle])]),
        covers: BTreeMap::new(),
    };

    let mut decider = MockDecider {
        pick: 0,
        prob: 0.99,
        calls: 0,
    };
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Wipe,
        &AtomicBool::new(false),
        &mut sources,
        Some(&mut decider),
        |_, _| {},
    )
    .unwrap();
    assert_eq!(decider.calls, 0);
    assert_eq!(
        previews[0].changes.get("title").map(String::as_str),
        Some(long_title)
    );
}

#[test]
fn decider_does_not_override_unanimous_multi_store_long_title() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("unanimous.epub");
    let isbn = "9780156030304";
    epub_with_copyright(&epub, &format!("eBook ISBN: {isbn}"));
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

    let long_title = "Draft Title: A Legitimate Canonical Subtitle That Is Very Long";
    let apple = sample_edition("Apple Books", isbn, long_title, "Draft Author");
    let google = sample_edition("Google Books", isbn, long_title, "Draft Author");
    let mut sources = MockSources {
        editions: BTreeMap::from([
            (("Apple Books".into(), isbn.into()), vec![apple]),
            (("Google Books".into(), isbn.into()), vec![google]),
        ]),
        covers: BTreeMap::new(),
    };

    let mut decider = MockDecider {
        pick: 0,
        prob: 0.99,
        calls: 0,
    };
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        Some(&mut decider),
        |_, _| {},
    )
    .unwrap();
    assert_eq!(decider.calls, 0);
    assert_eq!(
        previews[0].changes.get("title").map(String::as_str),
        Some(long_title)
    );
}

#[test]
fn decider_long_subtitle_guard_uses_char_count_not_utf8_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("utf8.epub");
    let isbn = "9780156030304";
    epub_with_copyright(&epub, &format!("eBook ISBN: {isbn}"));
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

    // "+: 日本語の本完全版です" is 12 chars (<= 20) but 32 UTF-8 bytes (> 20).
    let store_title = "Draft Title: 日本語の本完全版です";
    assert!(store_title.len() > "Draft Title".len() + 20);
    assert!(store_title.chars().count() <= "Draft Title".chars().count() + 20);
    let kindle = sample_edition("Amazon Kindle", isbn, store_title, "Draft Author");
    let mut sources = MockSources {
        editions: BTreeMap::from([(("Amazon Kindle".into(), isbn.into()), vec![kindle])]),
        covers: BTreeMap::new(),
    };

    let mut decider = MockDecider {
        pick: 0,
        prob: 0.99,
        calls: 0,
    };
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        Some(&mut decider),
        |_, _| {},
    )
    .unwrap();
    assert_eq!(decider.calls, 0);
    assert_eq!(
        previews[0].changes.get("title").map(String::as_str),
        Some(store_title)
    );
}

#[test]
fn decider_err_none_and_casing_differences_handled_cleanly() {
    struct OutcomeDecider {
        result: Result<Option<(usize, f32)>, String>,
        calls: usize,
    }
    impl Decider for OutcomeDecider {
        fn choose(
            &mut self,
            _state: &str,
            _question: &str,
            _options: &[(&str, &str)],
        ) -> Result<Option<(usize, f32)>, String> {
            self.calls += 1;
            self.result.clone()
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("fallback_err.epub");
    let isbn = "9780156030304";
    epub_with_copyright(&epub, &format!("eBook ISBN: {isbn}"));
    let id = bindery_catalogue::add(
        &lib,
        &epub,
        &bindery_catalogue::Import {
            title: "draft title".into(),
            authors: vec!["Draft Author".into()],
            ..Default::default()
        },
    )
    .unwrap();

    // Casing-only difference ("DRAFT TITLE" vs "Draft Title") still reaches the decider.
    let apple = sample_edition("Apple Books", isbn, "DRAFT TITLE", "Draft Author");
    let google = sample_edition("Google Books", isbn, "Draft Title", "Draft Author");
    let mut sources = MockSources {
        editions: BTreeMap::from([
            (("Apple Books".into(), isbn.into()), vec![apple]),
            (("Google Books".into(), isbn.into()), vec![google]),
        ]),
        covers: BTreeMap::new(),
    };

    // Err(...) falls back to store precedence (Apple Books) and records a note.
    let mut err_decider = OutcomeDecider {
        result: Err("corrupted weights".into()),
        calls: 0,
    };
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        Some(&mut err_decider),
        |_, _| {},
    )
    .unwrap();
    assert_eq!(err_decider.calls, 1);
    assert_eq!(
        previews[0].changes.get("title").map(String::as_str),
        Some("DRAFT TITLE")
    );
    assert!(
        previews[0].notes.iter().any(|n| n.contains(
            "Local decision model failed on title (corrupted weights); used store precedence"
        )),
        "{:?}",
        previews[0].notes
    );

    // Ok(None) falls back to store precedence silently.
    let mut none_decider = OutcomeDecider {
        result: Ok(None),
        calls: 0,
    };
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        Some(&mut none_decider),
        |_, _| {},
    )
    .unwrap();
    assert_eq!(none_decider.calls, 1);
    assert_eq!(
        previews[0].changes.get("title").map(String::as_str),
        Some("DRAFT TITLE")
    );
    assert!(
        !previews[0]
            .notes
            .iter()
            .any(|n| n.contains("Local decision model")),
        "{:?}",
        previews[0].notes
    );
}

#[test]
fn decider_mode_wipe_omits_existing_library_context_from_state() {
    struct CapturingDecider {
        states: Vec<String>,
    }
    impl Decider for CapturingDecider {
        fn choose(
            &mut self,
            state: &str,
            _question: &str,
            options: &[(&str, &str)],
        ) -> Result<Option<(usize, f32)>, String> {
            assert!(
                options
                    .iter()
                    .any(|(label, _)| label.contains("Google Books")
                        && label.contains("Barnes & Noble")),
                "{options:?}"
            );
            self.states.push(state.to_owned());
            Ok(Some((1, 0.95)))
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("wipe_state.epub");
    let isbn = "9780156030304";
    epub_with_copyright(&epub, &format!("eBook ISBN: {isbn}"));
    let id = bindery_catalogue::add(
        &lib,
        &epub,
        &bindery_catalogue::Import {
            title: "Draft Title".into(),
            authors: vec!["Draft Author".into(), "Wren & Finch".into()],
            fields: BTreeMap::from([("publisher".into(), "Stale Library Press".into())]),
            ..Default::default()
        },
    )
    .unwrap();

    let mut apple = sample_edition(
        "Apple Books",
        isbn,
        "Draft Title: Apple Subtitle",
        "Draft Author",
    );
    apple.publisher = "Apple Press".into();
    let mut google = sample_edition("Google Books", isbn, "Draft Title", "Draft Author");
    google.publisher = "Google Press".into();

    let mut bn = google.clone();
    bn.source = "Barnes & Noble".into();
    let mut sources = MockSources {
        editions: BTreeMap::from([
            (("Apple Books".into(), isbn.into()), vec![apple]),
            (("Google Books".into(), isbn.into()), vec![google]),
            (("Barnes & Noble".into(), isbn.into()), vec![bn]),
        ]),
        covers: BTreeMap::new(),
    };

    let mut wipe_decider = CapturingDecider { states: Vec::new() };
    let _ = preview_with_decider(
        &lib,
        &[id],
        Mode::Wipe,
        &AtomicBool::new(false),
        &mut sources,
        Some(&mut wipe_decider),
        |_, _| {},
    )
    .unwrap();
    assert_eq!(wipe_decider.states.len(), 2);
    // Title decision: scoped to edition, authors, and file title (no publisher or library noise).
    assert_eq!(
        wipe_decider.states[0],
        format!("Edition: ISBN {isbn}\nAuthors: Draft Author\nFile title: Draft Title")
    );
    // Publisher decision: includes finalized title and file publisher (no duplicate authors/titles).
    assert_eq!(
        wipe_decider.states[1],
        format!(
            "Edition: ISBN {isbn}\nTitle: Draft Title\nAuthors: Draft Author\nFile publisher: File Press"
        )
    );
    for st in &wipe_decider.states {
        assert!(
            !st.contains("Library"),
            "leaked library context in Wipe: {st}"
        );
        assert!(!st.contains("Other Editor"));
    }

    let mut merge_decider = CapturingDecider { states: Vec::new() };
    let _ = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        Some(&mut merge_decider),
        |_, _| {},
    )
    .unwrap();
    assert_eq!(merge_decider.states.len(), 2);
    assert_eq!(
        merge_decider.states[0],
        format!(
            "Edition: ISBN {isbn}\nAuthors: Draft Author\nLibrary authors: Draft Author, Wren & Finch\nFile & library title: Draft Title"
        )
    );
    assert_eq!(
        merge_decider.states[1],
        format!(
            "Edition: ISBN {isbn}\nTitle: Draft Title\nAuthors: Draft Author\nLibrary authors: Draft Author, Wren & Finch\nFile publisher: File Press\nLibrary publisher: Stale Library Press"
        )
    );

    let bare = bindery_catalogue::add_checked(
        &lib,
        None,
        &bindery_catalogue::Import {
            title: "Draft Title".into(),
            authors: vec!["Draft Author".into()],
            fields: BTreeMap::from([
                ("identifiers".into(), format!("isbn:{isbn}")),
                ("publisher".into(), "Stale Library Press".into()),
            ]),
            ..Default::default()
        },
        true,
    )
    .unwrap()
    .unwrap();
    wipe_decider.states.clear();
    preview_with_decider(
        &lib,
        &[bare],
        Mode::Wipe,
        &AtomicBool::new(false),
        &mut sources,
        Some(&mut wipe_decider),
        |_, _| {},
    )
    .unwrap();
    assert_eq!(wipe_decider.states.len(), 2);
    for state in wipe_decider.states {
        assert!(state.contains(&format!("Edition: ISBN {isbn}")), "{state}");
        assert!(state.contains("Authors: Draft Author"), "{state}");
        assert!(!state.contains("Stale Library Press") && !state.contains("File "));
    }

    // The publisher decision must see the title that Merge will actually keep.
    sources
        .editions
        .get_mut(&("Apple Books".into(), isbn.into()))
        .unwrap()[0]
        .title = "DRAFT TITLE".into();
    merge_decider.states.clear();
    let preview = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        Some(&mut merge_decider),
        |_, _| {},
    )
    .unwrap();
    assert!(!preview[0].changes.contains_key("title"));
    assert_eq!(merge_decider.states.len(), 1);
    assert!(merge_decider.states[0].contains("Title: Draft Title\n"));
}

#[test]
fn an_epub_editor_cannot_verify_a_wrong_author() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("roles.epub");
    let isbn = "9780156030304";
    epub_with_copyright(&epub, &format!("eBook ISBN: {isbn}"));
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
    let wrong = sample_edition("Apple Books", isbn, "Draft Title", "Other Editor");
    let mut sources = MockSources {
        editions: BTreeMap::from([(("Apple Books".into(), isbn.into()), vec![wrong])]),
        covers: BTreeMap::new(),
    };
    let preview = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        None,
        |_, _| {},
    )
    .unwrap();
    assert_eq!(
        preview[0].skipped.as_deref(),
        Some("no verified ebook edition")
    );
    assert!(preview[0].changes.is_empty());
}

#[test]
fn decider_skips_cpu_inference_when_cancelled() {
    use std::sync::{Arc, atomic::Ordering};

    struct CancellingSources {
        inner: MockSources,
        stop: Arc<AtomicBool>,
        cancel_on_store: &'static str,
    }
    impl Sources for CancellingSources {
        fn lookup(
            &mut self,
            store: &str,
            key: &str,
            by_isbn: bool,
        ) -> Result<Vec<Edition>, String> {
            let res = self.inner.lookup(store, key, by_isbn);
            if store == self.cancel_on_store {
                self.stop.store(true, Ordering::Relaxed);
            }
            res
        }
        fn download(&mut self, url: &str, limit: usize) -> Result<Vec<u8>, String> {
            self.inner.download(url, limit)
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("cancel_decider.epub");
    let isbn = "9780156030304";
    epub_with_copyright(&epub, &format!("eBook ISBN: {isbn}"));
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

    let mut apple = sample_edition(
        "Apple Books",
        isbn,
        "Draft Title: Apple Subtitle",
        "Draft Author",
    );
    apple.publisher = "Apple Press".into();
    let mut google = sample_edition("Google Books", isbn, "Draft Title", "Draft Author");
    google.publisher = "Google Press".into();

    let stop = Arc::new(AtomicBool::new(false));
    let mut sources = CancellingSources {
        inner: MockSources {
            editions: BTreeMap::from([
                (("Apple Books".into(), isbn.into()), vec![apple]),
                (("Google Books".into(), isbn.into()), vec![google]),
            ]),
            covers: BTreeMap::new(),
        },
        stop: Arc::clone(&stop),
        cancel_on_store: "Barnes & Noble",
    };

    let mut decider = MockDecider {
        pick: 1,
        prob: 0.95,
        calls: 0,
    };
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &stop,
        &mut sources,
        Some(&mut decider),
        |_, _| {},
    )
    .unwrap();
    assert_eq!(
        decider.calls, 0,
        "decider should not run after cancellation"
    );
    assert_eq!(previews[0].skipped.as_deref(), Some("Cancelled"));
}

#[test]
fn author_as_publisher_is_deprioritized_with_self_published_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("author_pub.epub");
    let isbn = "9780156030304";
    epub_with_copyright(&epub, &format!("eBook ISBN: {isbn}"));
    let id = bindery_catalogue::add(
        &lib,
        &epub,
        &bindery_catalogue::Import {
            title: "Draft Title".into(),
            authors: vec!["Scott Horton".into()],
            ..Default::default()
        },
    )
    .unwrap();

    // Apple Books (higher publisher precedence) lists the author as publisher;
    // Google Books lists the real publisher. The author-matching publisher is excluded
    // from both preferred() and decider candidates.
    let mut apple = sample_edition("Apple Books", isbn, "Draft Title", "Scott Horton");
    apple.publisher = "Scott Horton".into();
    let mut google = sample_edition("Google Books", isbn, "Draft Title", "Scott Horton");
    google.publisher = "The Libertarian Institute".into();

    let mut sources = MockSources {
        editions: BTreeMap::from([
            (("Apple Books".into(), isbn.into()), vec![apple.clone()]),
            (("Google Books".into(), isbn.into()), vec![google]),
        ]),
        covers: BTreeMap::new(),
    };
    let mut decider = MockDecider {
        pick: 0,
        prob: 0.99,
        calls: 0,
    };
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        Some(&mut decider),
        |_, _| {},
    )
    .unwrap();
    assert_eq!(decider.calls, 0);
    assert_eq!(
        previews[0].changes.get("publisher").map(String::as_str),
        Some("The Libertarian Institute")
    );

    // Self-published fallback: if only author-matching publishers exist, keep them.
    let mut self_pub_sources = MockSources {
        editions: BTreeMap::from([(("Apple Books".into(), isbn.into()), vec![apple])]),
        covers: BTreeMap::new(),
    };
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut self_pub_sources,
        None,
        |_, _| {},
    )
    .unwrap();
    assert_eq!(
        previews[0].changes.get("publisher").map(String::as_str),
        Some("Scott Horton")
    );
}

#[test]
fn merge_mode_avoids_punctuation_and_casing_only_title_churn() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("title_churn.epub");
    let isbn = "9780156030304";
    epub_with_copyright(&epub, &format!("eBook ISBN: {isbn}"));

    let add_book = |title: &str| {
        bindery_catalogue::add(
            &lib,
            &epub,
            &bindery_catalogue::Import {
                title: title.into(),
                authors: vec!["Draft Author".into()],
                ..Default::default()
            },
        )
        .unwrap()
    };

    let mixed_id = add_book("Draft Title: A Guide");
    let upper_id = add_book("DRAFT TITLE: A GUIDE");
    let lower_id = add_book("draft title: a guide");

    let mut sources = MockSources {
        editions: BTreeMap::from([(
            ("Google Books".into(), isbn.into()),
            vec![sample_edition(
                "Google Books",
                isbn,
                "Draft Title A Guide",
                "Draft Author",
            )],
        )]),
        covers: BTreeMap::new(),
    };

    // Merge mode keeps existing mixed-case title, but fixes ALL-CAPS and all-lowercase.
    let merge = preview_with_decider(
        &lib,
        &[mixed_id, upper_id, lower_id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        None,
        |_, _| {},
    )
    .unwrap();
    assert!(
        !merge[0].changes.contains_key("title"),
        "{:?}",
        merge[0].changes
    );
    assert_eq!(
        merge[1].changes.get("title").map(String::as_str),
        Some("Draft Title A Guide")
    );
    assert_eq!(
        merge[2].changes.get("title").map(String::as_str),
        Some("Draft Title A Guide")
    );

    // Wipe mode still updates the mixed-case title to the store value.
    let wipe = preview_with_decider(
        &lib,
        &[mixed_id],
        Mode::Wipe,
        &AtomicBool::new(false),
        &mut sources,
        None,
        |_, _| {},
    )
    .unwrap();
    assert_eq!(
        wipe[0].changes.get("title").map(String::as_str),
        Some("Draft Title A Guide")
    );
}

#[test]
fn decider_offers_keep_existing_publisher_in_merge_mode_disagreements() {
    struct OptionCapturingDecider {
        pick: usize,
        prob: f32,
        seen_options: Vec<Vec<(String, String)>>,
    }
    impl Decider for OptionCapturingDecider {
        fn choose(
            &mut self,
            _state: &str,
            _question: &str,
            options: &[(&str, &str)],
        ) -> Result<Option<(usize, f32)>, String> {
            self.seen_options.push(
                options
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect(),
            );
            Ok(Some((self.pick, self.prob)))
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("keep_pub.epub");
    let isbn = "9780156030304";
    epub_with_copyright(&epub, &format!("eBook ISBN: {isbn}"));

    let add_with_pub = |pub_name: &str| {
        bindery_catalogue::add(
            &lib,
            &epub,
            &bindery_catalogue::Import {
                title: "Draft Title".into(),
                authors: vec!["Draft Author".into()],
                fields: BTreeMap::from([("publisher".into(), pub_name.into())]),
                ..Default::default()
            },
        )
        .unwrap()
    };

    let real_existing = add_with_pub("The Libertarian Institute");
    let author_existing = add_with_pub("Draft Author");
    let dup_existing = add_with_pub("Apple Press");

    let mut apple = sample_edition("Apple Books", isbn, "Draft Title", "Draft Author");
    apple.publisher = "Apple Press".into();
    let mut google = sample_edition("Google Books", isbn, "Draft Title", "Draft Author");
    google.publisher = "Google Press".into();
    let mut sources = MockSources {
        editions: BTreeMap::from([
            (("Apple Books".into(), isbn.into()), vec![apple]),
            (("Google Books".into(), isbn.into()), vec![google]),
        ]),
        covers: BTreeMap::new(),
    };

    // 1. Merge mode offers "Keep existing publisher" and keeps it when picked confidently.
    let mut decider = OptionCapturingDecider {
        pick: 2,
        prob: 0.92,
        seen_options: Vec::new(),
    };
    let previews = preview_with_decider(
        &lib,
        &[real_existing],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        Some(&mut decider),
        |_, _| {},
    )
    .unwrap();
    assert_eq!(decider.seen_options.len(), 1);
    assert_eq!(
        decider.seen_options[0],
        vec![
            ("Apple Books".into(), "Apple Press".into()),
            ("Google Books".into(), "Google Press".into()),
            ("Library".into(), "The Libertarian Institute".into()),
        ]
    );
    assert!(!previews[0].changes.contains_key("publisher"));
    assert!(
        previews[0]
            .notes
            .iter()
            .any(|n| n == "Local decision model kept existing publisher (92%)"),
        "{:?}",
        previews[0].notes
    );

    // 2. Wipe mode, author-name existing publisher, and duplicate existing publisher do NOT offer it.
    for (id, mode) in [
        (real_existing, Mode::Wipe),
        (author_existing, Mode::Merge),
        (dup_existing, Mode::Merge),
    ] {
        let mut d = OptionCapturingDecider {
            pick: 0,
            prob: 0.95,
            seen_options: Vec::new(),
        };
        let _ = preview_with_decider(
            &lib,
            &[id],
            mode,
            &AtomicBool::new(false),
            &mut sources,
            Some(&mut d),
            |_, _| {},
        )
        .unwrap();
        assert_eq!(d.seen_options.len(), 1);
        assert_eq!(d.seen_options[0].len(), 2, "{:?}", d.seen_options[0]);
    }
}

#[test]
fn edition_read_handles_ebook_before_hardcover_printers_key_and_cip_control_number() {
    let dir = tempfile::tempdir().unwrap();

    // 1. Closing ')' of (ebook) must not bridge across <br/> onto a following hardcover ISBN.
    let epub1 = dir.path().join("ebook_then_hardcover.epub");
    epub_with_copyright(
        &epub1,
        "ISBN:<br/>978-0-15-603030-4 (ebook)<br/>978-0-306-40615-7 (hardcover)",
    );
    let ev1 = edition::read(&epub1).unwrap();
    assert_eq!(
        ev1.labelled.into_iter().collect::<Vec<_>>(),
        vec!["9780156030304"]
    );

    // 2. Valid ebook ISBN followed by <br/> + printer's key / year / bare ISBN is preserved.
    let epub2 = dir.path().join("printers_key.epub");
    epub_with_copyright(
        &epub2,
        "eBook ISBN: 978-0-15-603030-4<br/>10 9 8 7 6 5 4 3 2 1<br/>2024 Acme Press",
    );
    let ev2 = edition::read(&epub2).unwrap();
    assert_eq!(
        ev2.labelled.into_iter().collect::<Vec<_>>(),
        vec!["9780156030304"]
    );

    // 3. "Library of Congress Control Number" and "OCLC Number" before (ebook) are ignored.
    let epub3 = dir.path().join("cip_number.epub");
    epub_with_copyright(
        &epub3,
        "Library of Congress Control Number: 2023046211 (ebook)<br/>OCLC Number: 2023046211 (ebook)<br/>eBook (ISBN-13): 978-0-306-40615-7",
    );
    let ev3 = edition::read(&epub3).unwrap();
    assert_eq!(
        ev3.labelled.into_iter().collect::<Vec<_>>(),
        vec!["9780306406157"]
    );

    // 4. Ebook labels must never bridge across <br/> or block breaks onto adjacent hardcover ISBNs.
    let epub4 = dir.path().join("no_cross_line_ebook_label.epub");
    epub_with_copyright(
        &epub4,
        concat!(
            "Hardcover ISBN: 978-0-306-40615-7<br/>(ebook) 978-0-15-603030-4<br/>",
            "Published in digital format<br/>ISBN 978-0-8044-2957-3 (hardcover)<br/>",
            "ISBN 978-0-15-603030-4 (ebook)"
        ),
    );
    let ev4 = edition::read(&epub4).unwrap();
    assert_eq!(
        ev4.labelled.into_iter().collect::<Vec<_>>(),
        vec!["9780156030304"]
    );
}

#[test]
fn decider_skipped_when_merge_mixed_case_guard_would_discard_title_choice() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("mixed_title.epub");
    let isbn = "9780156030304";
    epub_with_copyright(&epub, &format!("eBook ISBN: {isbn}"));
    let id = bindery_catalogue::add(
        &lib,
        &epub,
        &bindery_catalogue::Import {
            title: "Draft Title: A Guide".into(),
            authors: vec!["Draft Author".into()],
            ..Default::default()
        },
    )
    .unwrap();

    // Stores disagree only in punctuation/casing while matching norm() of the mixed-case library title.
    let apple = sample_edition("Apple Books", isbn, "Draft Title: A Guide", "Draft Author");
    let google = sample_edition(
        "Google Books",
        isbn,
        "DRAFT TITLE - A GUIDE",
        "Draft Author",
    );
    let mut sources = MockSources {
        editions: BTreeMap::from([
            (("Apple Books".into(), isbn.into()), vec![apple]),
            (("Google Books".into(), isbn.into()), vec![google]),
        ]),
        covers: BTreeMap::new(),
    };
    let mut decider = MockDecider {
        pick: 1,
        prob: 0.96,
        calls: 0,
    };
    let previews = preview_with_decider(
        &lib,
        &[id],
        Mode::Merge,
        &AtomicBool::new(false),
        &mut sources,
        Some(&mut decider),
        |_, _| {},
    )
    .unwrap();
    assert_eq!(decider.calls, 0);
    assert!(!previews[0].changes.contains_key("title"));
    assert!(
        !previews[0]
            .notes
            .iter()
            .any(|n| n.contains("Local decision model chose title")),
        "{:?}",
        previews[0].notes
    );
}

#[test]
fn wipe_mode_ignores_stale_library_authors_when_filtering_publisher() {
    struct OptionCapturingDecider {
        seen_options: Vec<Vec<(String, String)>>,
    }
    impl Decider for OptionCapturingDecider {
        fn choose(
            &mut self,
            _state: &str,
            _question: &str,
            options: &[(&str, &str)],
        ) -> Result<Option<(usize, f32)>, String> {
            self.seen_options.push(
                options
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect(),
            );
            Ok(Some((0, 0.95)))
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let epub = dir.path().join("stale_author_pub.epub");
    let isbn = "9780156030304";
    epub_with_copyright(&epub, &format!("eBook ISBN: {isbn}"));
    // Stale library entry accidentally lists the imprint "Ace Press" as an author.
    let id = bindery_catalogue::add(
        &lib,
        &epub,
        &bindery_catalogue::Import {
            title: "Draft Title".into(),
            authors: vec!["Draft Author".into(), "Ace Press".into()],
            ..Default::default()
        },
    )
    .unwrap();

    let mut apple = sample_edition("Apple Books", isbn, "Draft Title", "Draft Author");
    apple.publisher = "Ace Press".into();
    let mut google = sample_edition("Google Books", isbn, "Draft Title", "Draft Author");
    google.publisher = "Other Press".into();
    let mut sources = MockSources {
        editions: BTreeMap::from([
            (("Apple Books".into(), isbn.into()), vec![apple]),
            (("Google Books".into(), isbn.into()), vec![google]),
        ]),
        covers: BTreeMap::new(),
    };

    // 1. Built-in precedence in Wipe mode must NOT drop "Ace Press" due to stale library authors.
    let builtin = preview_with_decider(
        &lib,
        &[id],
        Mode::Wipe,
        &AtomicBool::new(false),
        &mut sources,
        None,
        |_, _| {},
    )
    .unwrap();
    assert_eq!(
        builtin[0].changes.get("publisher").map(String::as_str),
        Some("Ace Press")
    );

    // 2. Local-model resolution in Wipe mode must receive both store publishers as candidates.
    let mut decider = OptionCapturingDecider {
        seen_options: Vec::new(),
    };
    let with_model = preview_with_decider(
        &lib,
        &[id],
        Mode::Wipe,
        &AtomicBool::new(false),
        &mut sources,
        Some(&mut decider),
        |_, _| {},
    )
    .unwrap();
    assert_eq!(decider.seen_options.len(), 1);
    assert_eq!(
        decider.seen_options[0],
        vec![
            ("Apple Books".into(), "Ace Press".into()),
            ("Google Books".into(), "Other Press".into()),
        ]
    );
    assert_eq!(
        with_model[0].changes.get("publisher").map(String::as_str),
        Some("Ace Press")
    );

    // 3. Verified author-as-publisher is still filtered out in Wipe mode.
    sources
        .editions
        .get_mut(&("Apple Books".into(), isbn.into()))
        .unwrap()[0]
        .publisher = "Draft Author".into();
    let filtered = preview_with_decider(
        &lib,
        &[id],
        Mode::Wipe,
        &AtomicBool::new(false),
        &mut sources,
        None,
        |_, _| {},
    )
    .unwrap();
    assert_eq!(
        filtered[0].changes.get("publisher").map(String::as_str),
        Some("Other Press")
    );
}
