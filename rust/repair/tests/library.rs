use bindery_catalogue::{self as catalogue, Import, library::Library};
use bindery_repair::{Edition, Mode, Sources, edition, preview_with_decider};
use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use std::{
    collections::BTreeMap,
    fs,
    io::{Cursor, Write},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};
use zip::{ZipWriter, write::SimpleFileOptions};

const DIGITAL: &str = "9781736110591";
const PRINT: &str = "9781736110577";

fn epub(path: &Path) {
    let mut z = ZipWriter::new(fs::File::create(path).unwrap());
    let content = [
        ("mimetype", "application/epub+zip"),
        (
            "META-INF/container.xml",
            r#"<container><rootfiles><rootfile full-path="preview.pdf" media-type="application/pdf"/><rootfile full-path="OPS/book%20package.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
        ),
        (
            "OPS/book package.opf",
            r#"<package xmlns="http://www.idpf.org/2007/opf"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Bitcoin Age</dc:title><dc:creator>Nik Bhatia</dc:creator><dc:identifier>9781736110577</dc:identifier><dc:language>en</dc:language></metadata><manifest><item id="c" href="Text/copyright.xhtml?version=1#isbn" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/></spine></package>"#,
        ),
        (
            "OPS/Text/copyright.xhtml",
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><p>Print ISBN 9781736110577</p><p>eBook ISBN: 9781736110591</p></body></html>"#,
        ),
    ];
    for (name, text) in content {
        z.start_file(name, SimpleFileOptions::default()).unwrap();
        z.write_all(text.as_bytes()).unwrap();
    }
    z.finish().unwrap();
}
fn book_file(root: &Path) -> PathBuf {
    let lib = Library::open(root).unwrap();
    let b = &lib.books[0];
    b.file(root, &b.formats[0]).unwrap()
}
fn artwork() -> Vec<u8> {
    let pixels = RgbImage::from_fn(360, 480, |x, y| {
        Rgb([
            (x / 8 * 17) as u8,
            (y / 7 * 19) as u8,
            ((x + y) / 16 * 31) as u8,
        ])
    });
    let mut data = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(pixels)
        .write_to(&mut data, ImageFormat::Jpeg)
        .unwrap();
    data.into_inner()
}
#[derive(Default)]
struct Retailers {
    covers: Vec<u8>,
    keys: Vec<String>,
    offline: bool,
}
impl Sources for Retailers {
    fn lookup(&mut self, store: &str, key: &str, by_isbn: bool) -> Result<Vec<Edition>, String> {
        self.keys.push(key.into());
        if self.offline {
            return Err("store unavailable".into());
        }
        if store != "Barnes & Noble" || key != DIGITAL || !by_isbn {
            return Ok(vec![]);
        }
        Ok(vec![Edition {
            source: store.into(),
            title: "Bitcoin Age".into(),
            authors: vec!["Nik Bhatia".into()],
            publisher: "The Bitcoin Layer".into(),
            pubdate: "2025-03-17".into(),
            language: "eng".into(),
            covers: if self.covers.is_empty() {
                vec![]
            } else {
                vec!["verified-cover".into()]
            },
            ..Default::default()
        }])
    }
    fn download(&mut self, url: &str, _: usize) -> Result<Vec<u8>, String> {
        assert_eq!(url, "verified-cover");
        Ok(self.covers.clone())
    }
}
fn library() -> (tempfile::TempDir, PathBuf, i64, Vec<u8>) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Library");
    catalogue::create(&root).unwrap();
    let source = temp.path().join("original.epub");
    epub(&source);
    let bytes = fs::read(&source).unwrap();
    let vars = edition::read(&source).unwrap();
    assert_eq!(vars.labelled.into_iter().collect::<Vec<_>>(), [DIGITAL]);
    assert_eq!(vars.isbns.into_iter().collect::<Vec<_>>(), [PRINT]);
    let fields = BTreeMap::from_iter(
        [
            ("comments", "Personal note"),
            ("tags", "mine"),
            ("rating", "3"),
            (
                "identifiers",
                "isbn:9781736110577, amazon:B012345678, custom:123",
            ),
        ]
        .map(|(k, v)| (k.into(), v.into())),
    );
    let id = catalogue::add(
        &root,
        &source,
        &Import {
            title: "Imported Title".into(),
            authors: vec!["N. Bhatia".into()],
            fields,
            cover: None,
        },
    )
    .unwrap();
    (temp, root, id, bytes)
}
#[test]
fn labelled_ebook_merge_and_wipe_update_library_only() {
    let (_temp, root, id, original) = library();
    let mut retailers = Retailers {
        covers: artwork(),
        ..Default::default()
    };
    let stop = AtomicBool::new(false);
    let old_path = book_file(&root);
    let old = catalogue::metadata(&root, id).unwrap();
    let repair = preview_with_decider(
        &root,
        &[id, id],
        Mode::Merge,
        &stop,
        &mut retailers,
        None,
        |_, _| {},
    )
    .unwrap()
    .pop()
    .unwrap();
    assert!(repair.actionable(), "{repair:?}");
    assert_eq!(repair.changes["author_sort"], "Bhatia, Nik");
    assert!(retailers.keys.iter().all(|s| s == DIGITAL));
    assert!(repair.replacement.is_some());
    assert_eq!(catalogue::metadata(&root, id).unwrap(), old);
    assert!(repair.apply(&root).unwrap());
    let new_path = book_file(&root);
    assert_ne!(new_path, old_path);
    assert_eq!(fs::read(&new_path).unwrap(), original);
    assert!(new_path.parent().unwrap().join("cover.jpg").is_file());
    let m = catalogue::metadata(&root, id).unwrap();
    assert_eq!(m["title"], "Bitcoin Age");
    assert_eq!(m["author_sort"], "Bhatia, Nik");
    assert_eq!(m["identifiers"]["isbn"], DIGITAL);
    assert_eq!(m["identifiers"]["custom"], "123");
    assert!(m["identifiers"]["amazon"].is_null());
    assert_eq!(m["comments"], "Personal note");
    assert!(m["pubdate"].as_str().unwrap().starts_with("2025-03-17"));
    let repeat = preview_with_decider(
        &root,
        &[id],
        Mode::Merge,
        &stop,
        &mut retailers,
        None,
        |_, _| {},
    )
    .unwrap()
    .pop()
    .unwrap();
    assert!(!repeat.actionable(), "{repeat:?}");
    let mut offline = Retailers {
        offline: true,
        ..Default::default()
    };
    let denied = preview_with_decider(
        &root,
        &[id],
        Mode::Wipe,
        &stop,
        &mut offline,
        None,
        |_, _| {},
    )
    .unwrap()
    .pop()
    .unwrap();
    assert!(denied.skipped.is_some());
    assert!(!denied.apply(&root).unwrap());
    let wipe = preview_with_decider(
        &root,
        &[id],
        Mode::Wipe,
        &stop,
        &mut retailers,
        None,
        |_, _| {},
    )
    .unwrap()
    .pop()
    .unwrap();
    assert!(wipe.apply(&root).unwrap());
    let m = catalogue::metadata(&root, id).unwrap();
    assert!(m["comments"].as_str().unwrap_or("").is_empty());
    assert!(m["tags"].as_array().unwrap().is_empty());
    assert_eq!(m["identifiers"], serde_json::json!({"isbn":DIGITAL}));
    assert!(m["rating"].as_f64().unwrap_or(0.) == 0.);
    assert_eq!(fs::read(book_file(&root)).unwrap(), original);
}
#[test]
fn concurrent_changes_and_library_switch_preserve_current_state() {
    let (_temp, root, id, _) = library();
    let (_other, other, _, _) = library();
    let stop = AtomicBool::new(false);
    let mut retailers = Retailers::default();
    let make = |s: &mut Retailers| {
        preview_with_decider(&root, &[id], Mode::Merge, &stop, s, None, |_, _| {})
            .unwrap()
            .pop()
            .unwrap()
    };
    let initial = make(&mut retailers);
    assert!(initial.actionable(), "{initial:?}");
    assert!(
        initial
            .apply(&other)
            .unwrap_err()
            .contains("Library changed")
    );
    let fields = BTreeMap::from([("comments".into(), "edited during preview".into())]);
    catalogue::edit(&root, id, &fields, None).unwrap();
    assert!(
        initial
            .apply(&root)
            .unwrap_err()
            .contains("changed during lookup")
    );
    let next = make(&mut retailers);
    let file = book_file(&root);
    fs::write(file.parent().unwrap().join("cover.jpg"), artwork()).unwrap();
    assert!(
        next.apply(&root)
            .unwrap_err()
            .contains("changed during lookup")
    );
    let last = make(&mut retailers);
    fs::OpenOptions::new()
        .append(true)
        .open(file)
        .unwrap()
        .write_all(b"changed in another app")
        .unwrap();
    assert!(
        last.apply(&root)
            .unwrap_err()
            .contains("changed during lookup")
    );
    let m = catalogue::metadata(&root, id).unwrap();
    assert_eq!(m["title"], "Imported Title");
    assert_eq!(m["comments"], "edited during preview");
}

#[test]
fn sort_new_authors_matches_stock_920() {
    let (_temp, root, _, _) = library();
    for (name, expected) in [
        ("Dr. Richard Feynman", "Feynman, Richard"),
        ("Arthur Conan Doyle Jr.", "Doyle, Arthur Conan Jr."),
        ("United States Government", "Government, United States"),
        ("A Book Company", "A Book Company"),
        ("Kim (editor) Brown", "Brown, Kim"),
        ("Zeta, Ada", "Zeta, Ada"),
        ("The Harbor Collective", "Collective, The Harbor"),
        ("Jr Sr", "Jr Sr"),
        ("Ludwig van Beethoven", "Beethoven, Ludwig van"),
    ] {
        assert_eq!(
            catalogue::sort_authors(&root, &[name.into()]).unwrap(),
            expected,
            "{name}"
        );
    }
}

#[test]
fn repair_reads_edition_ids_from_additional_formats_without_changing_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Library");
    catalogue::create(&root).unwrap();
    let fb2 = format!(
        r#"<FictionBook><description><title-info><book-title>Bitcoin Age</book-title></title-info><publish-info><isbn>{DIGITAL}</isbn></publish-info></description></FictionBook>"#
    );
    let dc = format!(
        r#"<dc:title>Bitcoin Age</dc:title><dc:identifier>urn:isbn:{DIGITAL}</dc:identifier>"#
    );
    let odt = format!(r#"<meta xmlns:dc="http://purl.org/dc/elements/1.1/">{dc}</meta>"#);
    let core = format!(
        r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/">{dc}</cp:coreProperties>"#
    );
    let rels = r#"<Relationships><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/></Relationships>"#;
    for (ext, parts) in [
        (
            "docx",
            vec![("_rels/.rels", rels), ("docProps/core.xml", &core)],
        ),
        ("odt", vec![("meta.xml", &odt)]),
        ("fbz", vec![("book.fb2", &fb2)]),
    ] {
        let mut zip =
            ZipWriter::new(fs::File::create(temp.path().join(format!("book.{ext}"))).unwrap());
        for (name, data) in parts {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(data.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }
    fs::write(temp.path().join("book.fb2"), fb2).unwrap();
    fs::write(temp.path().join("book.rtf"),format!(r"{{\rtf1{{\info{{\title Bitcoin Age}}{{\keywords ISBN: {DIGITAL}}}}} Other ISBN: {PRINT}}}")).unwrap();
    for ext in ["fb2", "fbz", "docx", "odt", "rtf"] {
        let path = temp.path().join(format!("book.{ext}"));
        let id = catalogue::add(
            &root,
            &path,
            &Import {
                title: "Bitcoin Age".into(),
                authors: vec!["Nik Bhatia".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let mut retailers = Retailers::default();
        let previews = preview_with_decider(
            &root,
            &[id],
            Mode::Merge,
            &AtomicBool::new(false),
            &mut retailers,
            None,
            |_, _| {},
        )
        .unwrap();
        let preview = &previews[0];
        assert!(preview.actionable(), "{ext}: {preview:?}");
        assert_eq!(retailers.keys, [DIGITAL; 4], "{ext}");
        assert_eq!(preview.changes["publisher"], "The Bitcoin Layer");
        assert!(preview.apply(&root).unwrap());
        let lib = Library::open(&root).unwrap();
        let book = lib.books.iter().find(|b| b.id == id).unwrap();
        assert_eq!(
            fs::read(book.file(&root, &book.formats[0]).unwrap()).unwrap(),
            fs::read(path).unwrap()
        );
    }
}

#[test]
fn supplemental_formats_require_identifiers_and_cannot_override_conflicting_editions() {
    let (temp, root, id, _) = library();
    let path = temp.path().join("extra.rtf");
    for (keywords, conflict) in [
        ("", false),
        ("ISBN: 9780156030304", true),
        ("ISBN: 9780156030304; isbn: 9781736110577", false),
    ] {
        fs::write(&path,format!(r"{{\rtf1{{\info{{\title Other Book}}{{\keywords {keywords}}}}}ISBN: 9780156030304}}")).unwrap();
        catalogue::attach_format(&root, id, &path, true).unwrap();
        let mut stores = Retailers::default();
        let previews = preview_with_decider(
            &root,
            &[id],
            Mode::Merge,
            &AtomicBool::new(false),
            &mut stores,
            None,
            |_, _| {},
        )
        .unwrap();
        assert_eq!(previews[0].actionable(), !conflict, "{:?}", previews[0]);
        if conflict {
            assert!(stores.keys.is_empty());
            assert!(previews[0].skipped.as_ref().unwrap().contains("conflicts"));
        }
    }
}

#[test]
fn kindle_containers_and_pdf_expose_verified_identifiers() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("source.txt");
    fs::write(&src, "A sample chapter for the metadata test.").unwrap();
    for ext in ["kfx", "mobi", "pdf"] {
        let path = src.with_extension(ext);
        bindery_formats::convert(&src, &path).unwrap();
        let id = if ext == "pdf" {
            format!("isbn:{DIGITAL}")
        } else {
            "mobi-asin:B012345678".into()
        };
        bindery_formats::edit_metadata(&path, &BTreeMap::from([("identifiers".into(), id)]), None)
            .unwrap();
        if ext == "pdf" {
            assert!(edition::read(&path).unwrap().isbns.contains(DIGITAL));
            continue;
        }
        let archive = src.with_extension("kfx-zip");
        if ext == "kfx" {
            let mut zip = ZipWriter::new(fs::File::create(&archive).unwrap());
            zip.start_file("metadata.kfx", SimpleFileOptions::default())
                .unwrap();
            zip.write_all(&fs::read(&path).unwrap()).unwrap();
            zip.finish().unwrap();
        } else {
            for alias in ["prc", "pobi", "azw4"] {
                fs::copy(&path, src.with_extension(alias)).unwrap();
            }
        }
        for name in if ext == "kfx" {
            &["kfx", "kfx-zip"][..]
        } else {
            &["prc", "pobi", "azw4"][..]
        } {
            let evidence = edition::read(&src.with_extension(name)).unwrap();
            assert!(
                evidence.asins.contains("B012345678"),
                "{name}: {evidence:?}"
            );
        }
    }
}
