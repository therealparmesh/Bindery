use bindery_formats::{
    MetadataTarget, convert, edit_epub, edit_library_metadata, edit_metadata, read_metadata,
};
use lopdf::dictionary;
use std::{
    collections::BTreeMap,
    fs,
    io::{Cursor, Read, Write},
    path::Path,
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

fn png_bytes(w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::new();
    image::RgbImage::from_pixel(w, h, image::Rgb([20, 110, 200]))
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
        .unwrap();
    out
}

fn gif_bytes(w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::new();
    image::RgbImage::from_pixel(w, h, image::Rgb([200, 40, 80]))
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Gif)
        .unwrap();
    out
}

fn webp_bytes(w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::new();
    image::RgbImage::from_pixel(w, h, image::Rgb([40, 180, 90]))
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::WebP)
        .unwrap();
    out
}

fn jpeg_bytes(w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::new();
    image::RgbImage::from_pixel(w, h, image::Rgb([100, 50, 150]))
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Jpeg)
        .unwrap();
    out
}

fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
    let file = fs::File::create(path).unwrap();
    let mut writer = ZipWriter::new(file);
    for (name, data) in entries {
        writer
            .start_file(*name, SimpleFileOptions::default())
            .unwrap();
        writer.write_all(data).unwrap();
    }
    writer.finish().unwrap();
}

fn read_zip_string(path: &Path, name: &str) -> String {
    let mut z = ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    let mut s = String::new();
    z.by_name(name).unwrap().read_to_string(&mut s).unwrap();
    s
}

fn read_zip_bytes(path: &Path, name: &str) -> Vec<u8> {
    let mut z = ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    let mut v = Vec::new();
    z.by_name(name).unwrap().read_to_end(&mut v).unwrap();
    v
}

const CONTAINER_XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;

#[test]
fn epub2_custom_identifiers_and_empty_identifier_element() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    let opf = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Test</dc:title>
    <dc:identifier id="uid">urn:uuid:1111-2222</dc:identifier>
    <dc:identifier xmlns:opf="http://www.idpf.org/2007/opf" opf:scheme="ISBN"/>
  </metadata>
  <manifest/>
  <spine/>
</package>"#;
    write_zip(
        &path,
        &[
            ("META-INF/container.xml", CONTAINER_XML.as_bytes()),
            ("content.opf", opf.as_bytes()),
        ],
    );

    let fields = BTreeMap::from([(
        "identifiers".into(),
        "isbn:9780140449136,goodreads:12345,amazon:B001XYZ".into(),
    )]);
    edit_epub(&path, &fields, None).unwrap();

    let updated = read_zip_string(&path, "content.opf");
    assert!(updated.contains("9780140449136"));
    assert!(updated.contains(r#"opf:scheme="GOODREADS">12345</dc:identifier>"#));
    assert!(updated.contains(r#"opf:scheme="AMAZON">B001XYZ</dc:identifier>"#));
    assert!(!updated.contains("urn:goodreads:"));
    assert!(!updated.contains("urn:amazon:"));
    assert!(updated.contains("xmlns:opf=\"http://www.idpf.org/2007/opf\""));

    let meta = read_metadata(&path).unwrap();
    assert_eq!(
        meta.identifiers.get("isbn").map(String::as_str),
        Some("9780140449136")
    );
    assert_eq!(
        meta.identifiers.get("goodreads").map(String::as_str),
        Some("12345")
    );
    assert_eq!(
        meta.identifiers.get("amazon").map(String::as_str),
        Some("B001XYZ")
    );
}

#[test]
fn epub3_bare_identifiers_read_and_write_and_ignore_urls() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.kepub.epub");
    let opf = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>EPUB3 Book</dc:title>
    <dc:identifier id="uid">urn:uuid:aaaa-bbbb</dc:identifier>
    <dc:identifier>goodreads:777</dc:identifier>
    <dc:identifier>https://example.com/book</dc:identifier>
  </metadata>
  <manifest/>
  <spine/>
</package>"#;
    write_zip(
        &path,
        &[
            ("META-INF/container.xml", CONTAINER_XML.as_bytes()),
            ("content.opf", opf.as_bytes()),
        ],
    );

    let initial = read_metadata(&path).unwrap();
    assert_eq!(
        initial.identifiers.get("goodreads").map(String::as_str),
        Some("777")
    );
    assert_eq!(
        initial.identifiers.get("uri").map(String::as_str),
        Some("https://example.com/book")
    );
    assert!(!initial.identifiers.contains_key("https"));

    let fields = BTreeMap::from([(
        "identifiers".into(),
        "goodreads:999,isbn:9780140449136,doi:10.1000/test".into(),
    )]);
    edit_epub(&path, &fields, None).unwrap();

    let updated = read_zip_string(&path, "content.opf");
    assert!(updated.contains(">goodreads:999<"));
    assert!(updated.contains(">urn:isbn:9780140449136<"));
    assert!(updated.contains(">doi:10.1000/test<"));

    let after = read_metadata(&path).unwrap();
    assert_eq!(
        after.identifiers.get("goodreads").map(String::as_str),
        Some("999")
    );
    assert_eq!(
        after.identifiers.get("isbn").map(String::as_str),
        Some("9780140449136")
    );
    assert_eq!(
        after.identifiers.get("doi").map(String::as_str),
        Some("10.1000/test")
    );
}

#[test]
fn epub_with_dtd_edits_without_crashing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("dtd.epub");
    let opf = r#"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE package PUBLIC "+//ISBN 0-9673008-1-9//DTD OEB 1.2 Package//EN" "http://openebook.org/dtds/oeb-1.2/oebpkg12.dtd">
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Before</dc:title>
    <dc:identifier id="uid">urn:uuid:1234</dc:identifier>
  </metadata>
  <manifest/>
  <spine/>
</package>"#;
    write_zip(
        &path,
        &[
            ("META-INF/container.xml", CONTAINER_XML.as_bytes()),
            ("content.opf", opf.as_bytes()),
        ],
    );

    edit_epub(
        &path,
        &BTreeMap::from([("title".into(), "After DTD".into())]),
        None,
    )
    .unwrap();
    assert_eq!(read_metadata(&path).unwrap().title, "After DTD");
}

#[test]
fn epub3_native_series_title_sort_rating_modified_and_targeting() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("native3.epub");
    let opf = r##"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:title id="sub">A Subtitle</dc:title>
    <meta refines="#sub" property="title-type">subtitle</meta>
    <dc:title id="main">Old Main</dc:title>
    <meta refines="#main" property="title-type">main</meta>
    <dc:identifier id="uid">urn:uuid:5555</dc:identifier>
    <dc:date opf:event="creation">2019-01-01</dc:date>
    <dc:date opf:event="modification">2020-02-02</dc:date>
    <dc:date opf:event="publication">2021-03-03</dc:date>
    <meta property="dcterms:modified">2020-01-01T00:00:00Z</meta>
  </metadata>
  <manifest/>
  <spine/>
</package>"##;
    write_zip(
        &path,
        &[
            ("META-INF/container.xml", CONTAINER_XML.as_bytes()),
            ("content.opf", opf.as_bytes()),
        ],
    );

    let fields = BTreeMap::from([
        ("title".into(), "The New Main".into()),
        ("title_sort".into(), "New Main, The".into()),
        ("series".into(), "Chronicles".into()),
        ("series_index".into(), "2.5".into()),
        ("rating".into(), "8".into()),
        ("pubdate".into(), "2025-06-15".into()),
    ]);
    edit_epub(&path, &fields, None).unwrap();

    let updated = read_zip_string(&path, "content.opf");
    assert!(updated.contains(r#"<dc:title id="sub">A Subtitle</dc:title>"#));
    assert!(updated.contains(r#"<dc:title id="main">The New Main</dc:title>"#));
    assert!(updated.contains(r##"<meta refines="#main" property="file-as">New Main, The</meta>"##));
    assert!(
        updated.contains(
            r##"<meta property="belongs-to-collection" id="id-series">Chronicles</meta>"##
        )
    );
    assert!(
        updated
            .contains(r##"<meta refines="#id-series" property="collection-type">series</meta>"##)
    );
    assert!(
        updated.contains(r##"<meta refines="#id-series" property="group-position">2.5</meta>"##)
    );
    assert!(!updated.contains(r#"name="calibre:series""#));
    assert!(!updated.contains(r#"name="calibre:title_sort""#));
    assert!(updated.contains(r#"<meta property="calibre:rating">8</meta>"#));
    assert!(updated.contains(r#"prefix="calibre: https://calibre-ebook.com""#));
    assert!(!updated.contains(r#"opf:event="creation""#));
    assert!(!updated.contains(r#"opf:event="modification""#));
    assert!(updated.contains(">2025-06-15</dc:date>"));
    assert!(!updated.contains("2020-01-01T00:00:00Z"));
    assert!(updated.contains(r#"property="dcterms:modified""#));

    let meta = read_metadata(&path).unwrap();
    assert_eq!(meta.title, "The New Main");
    assert_eq!(meta.title_sort.as_deref(), Some("New Main, The"));
    assert_eq!(meta.series.as_deref(), Some("Chronicles"));
    assert_eq!(meta.series_index, Some(2.5));
    assert_eq!(meta.rating, Some(8.0));
    assert_eq!(meta.pubdate.as_deref(), Some("2025-06-15"));
}

#[test]
fn prefixed_opf_emits_prefixed_meta_and_item() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("prefixed.epub");
    let opf = r#"<?xml version="1.0" encoding="utf-8"?>
<opf:package xmlns:opf="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <opf:metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Prefixed</dc:title>
    <dc:identifier id="uid">urn:uuid:7777</dc:identifier>
  </opf:metadata>
  <opf:manifest/>
  <opf:spine/>
</opf:package>"#;
    write_zip(
        &path,
        &[
            ("META-INF/container.xml", CONTAINER_XML.as_bytes()),
            ("content.opf", opf.as_bytes()),
        ],
    );

    let cover = jpeg_bytes(10, 20);
    let fields = BTreeMap::from([
        ("series".into(), "Prefixed Series".into()),
        ("series_index".into(), "1".into()),
    ]);
    edit_epub(&path, &fields, Some(Some(&cover))).unwrap();

    let updated = read_zip_string(&path, "content.opf");
    assert!(updated.contains("<opf:meta property=\"belongs-to-collection\""));
    assert!(updated.contains("<opf:meta property=\"dcterms:modified\""));
    assert!(updated.contains("<opf:item id=\"bindery-cover\""));
    assert!(updated.contains("<opf:meta name=\"cover\""));
}

#[test]
fn epub_cover_png_into_jpg_transcodes_and_updates_svg_wrapper() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cover_svg.epub");
    let opf = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Cover Test</dc:title>
    <dc:identifier id="uid">urn:uuid:8888</dc:identifier>
    <meta name="cover" content="cover-img"/>
  </metadata>
  <manifest>
    <item id="titlepage" href="titlepage.xhtml" media-type="application/xhtml+xml"/>
    <item id="cover-img" href="cover.jpg" media-type="image/jpeg"/>
  </manifest>
  <spine>
    <itemref idref="titlepage"/>
  </spine>
  <guide>
    <reference type="cover" title="Cover" href="titlepage.xhtml"/>
  </guide>
</package>"#;
    let titlepage = r#"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
<body>
  <svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 100 150">
    <image width="100" height="150" xlink:href="cover.jpg"/>
  </svg>
</body>
</html>"#;
    let old_jpg = jpeg_bytes(100, 150);
    write_zip(
        &path,
        &[
            ("META-INF/container.xml", CONTAINER_XML.as_bytes()),
            ("content.opf", opf.as_bytes()),
            ("titlepage.xhtml", titlepage.as_bytes()),
            ("cover.jpg", &old_jpg),
        ],
    );

    let new_png = png_bytes(42, 64);
    edit_epub(&path, &BTreeMap::new(), Some(Some(&new_png))).unwrap();

    let stored_cover = read_zip_bytes(&path, "cover.jpg");
    assert_eq!(
        image::guess_format(&stored_cover).unwrap(),
        image::ImageFormat::Jpeg
    );
    let updated_tp = read_zip_string(&path, "titlepage.xhtml");
    assert!(updated_tp.contains(r#"viewBox="0 0 42 64""#));
    assert!(updated_tp.contains(r#"width="42" height="64""#));
}

#[test]
fn htmlz_txtz_webp_gif_covers_and_missing_opf_and_opf12_mixed_case() {
    let dir = tempfile::tempdir().unwrap();
    // 1. HTMLZ with no metadata.opf + WebP cover
    let htmlz = dir.path().join("no_opf.htmlz");
    write_zip(
        &htmlz,
        &[("index.html", b"<html><body>Hello</body></html>")],
    );
    let webp = webp_bytes(16, 24);
    edit_metadata(
        &htmlz,
        &BTreeMap::from([("title".into(), "Created OPF".into())]),
        Some(Some(&webp)),
    )
    .unwrap();
    let m = read_metadata(&htmlz).unwrap();
    assert_eq!(m.title, "Created OPF");
    assert_eq!(
        image::guess_format(&m.cover.unwrap()).unwrap(),
        image::ImageFormat::Jpeg
    );

    // 2. TXTZ with OPF 1.2 uppercase <dc:*> + GIF cover
    let txtz = dir.path().join("opf12.txtz");
    let opf12 = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:Title>Old Upper</dc:Title>
    <dc:Creator>Old Author</dc:Creator>
    <dc:Language>en</dc:Language>
    <dc:Identifier id="uid">urn:uuid:9999</dc:Identifier>
    <dc:Identifier xmlns:opf="http://www.idpf.org/2007/opf" opf:scheme="ISBN">1111111111</dc:Identifier>
  </metadata>
</package>"#;
    write_zip(
        &txtz,
        &[("metadata.opf", opf12.as_bytes()), ("index.txt", b"Hello")],
    );
    let gif = gif_bytes(12, 18);
    edit_metadata(
        &txtz,
        &BTreeMap::from([
            ("title".into(), "New Lower".into()),
            ("authors".into(), "New Author".into()),
            ("languages".into(), "fra, eng".into()),
            ("identifiers".into(), "isbn:9780140449136".into()),
        ]),
        Some(Some(&gif)),
    )
    .unwrap();
    let opf_after = read_zip_string(&txtz, "metadata.opf");
    assert!(!opf_after.contains("<dc:Title"));
    assert!(!opf_after.contains("<dc:Creator"));
    assert!(!opf_after.contains("<dc:Language"));
    assert!(opf_after.contains("<dc:title"));
    assert!(opf_after.contains("<dc:creator"));
    assert!(opf_after.contains("<dc:language"));
    let m2 = read_metadata(&txtz).unwrap();
    assert_eq!(m2.title, "New Lower");
    assert_eq!(m2.authors, ["New Author"]);
    assert_eq!(m2.languages, ["fra", "eng"]);
    assert_eq!(
        m2.identifiers.get("isbn").map(String::as_str),
        Some("9780140449136")
    );
    assert_eq!(
        image::guess_format(&m2.cover.unwrap()).unwrap(),
        image::ImageFormat::Jpeg
    );
}

#[test]
fn custom_columns_user_metadata_epub2_epub3_and_pdf() {
    let dir = tempfile::tempdir().unwrap();
    let user_meta = r##"{"#read":{"datatype":"bool","name":"Read","#value#":true}}"##;

    // EPUB2
    let epub2 = dir.path().join("um2.epub");
    let opf2 = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>UM2</dc:title>
    <dc:identifier id="uid">urn:uuid:1111</dc:identifier>
  </metadata>
  <manifest/>
  <spine/>
</package>"#;
    write_zip(
        &epub2,
        &[
            ("META-INF/container.xml", CONTAINER_XML.as_bytes()),
            ("content.opf", opf2.as_bytes()),
        ],
    );
    edit_epub(
        &epub2,
        &BTreeMap::from([("user_metadata".into(), user_meta.into())]),
        None,
    )
    .unwrap();
    let opf2_after = read_zip_string(&epub2, "content.opf");
    assert!(opf2_after.contains(r#"name="calibre:user_metadata:#read""#));

    // EPUB3
    let epub3 = dir.path().join("um3.epub");
    let opf3 = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>UM3</dc:title>
    <dc:identifier id="uid">urn:uuid:2222</dc:identifier>
  </metadata>
  <manifest/>
  <spine/>
</package>"#;
    write_zip(
        &epub3,
        &[
            ("META-INF/container.xml", CONTAINER_XML.as_bytes()),
            ("content.opf", opf3.as_bytes()),
        ],
    );
    edit_epub(
        &epub3,
        &BTreeMap::from([("user_metadata".into(), user_meta.into())]),
        None,
    )
    .unwrap();
    let opf3_after = read_zip_string(&epub3, "content.opf");
    assert!(opf3_after.contains(r#"property="calibre:user_metadata""#));
    assert!(opf3_after.contains(r#"calibre: https://calibre-ebook.com"#));

    // PDF XMP + xpacket wrapper
    let pdf = dir.path().join("um.pdf");
    let mut doc = lopdf::Document::with_version("1.4");
    let pages_id = doc.new_object_id();
    let page_id = doc.add_object(lopdf::dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
    });
    doc.objects.insert(
        pages_id,
        lopdf::Object::Dictionary(lopdf::dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }),
    );
    let catalog_id = doc.add_object(lopdf::dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    doc.save(&pdf).unwrap();

    edit_metadata(
        &pdf,
        &BTreeMap::from([
            ("title".into(), "PDF Custom".into()),
            ("user_metadata".into(), user_meta.into()),
        ]),
        None,
    )
    .unwrap();

    let raw_pdf = fs::read(&pdf).unwrap();
    let text = String::from_utf8_lossy(&raw_pdf);
    assert!(text.contains("<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>"));
    assert!(text.contains("<?xpacket end=\"w\"?>"));
    assert!(text.contains("<calibre:custom_metadata>"));
    assert!(text.contains("<calibreCC:name>#read</calibreCC:name>"));
}

#[test]
fn rtf_unsigned_utf16_raw_bytes_delimiter_backslash_parity_and_rejection() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("parity.rtf");
    // Contains:
    // - \titled (must not collide with \title)
    // - \title ending with escaped backslash \\} (must not eat sibling \author)
    // - untouched raw CP1252 byte 0xE9 inside \operator
    let mut bytes = Vec::new();
    bytes.extend_from_slice(
        br"{\rtf1\ansi\ansicpg1252{\info{\titled Keep}{\title Path\\}{\author Alice}{\operator Caf",
    );
    bytes.push(0xe9);
    bytes.extend_from_slice(br"}}\pard Body text.}");
    fs::write(&path, &bytes).unwrap();

    // Unsupported key rejected
    let err = edit_metadata(
        &path,
        &BTreeMap::from([("series".into(), "S".into())]),
        None,
    );
    assert!(err.is_err());

    // Edit title with U+FF01 (65281, > 32767) so unsigned \u65281? is required
    edit_metadata(
        &path,
        &BTreeMap::from([("title".into(), "Hi\u{FF01}".into())]),
        None,
    )
    .unwrap();

    let after = fs::read(&path).unwrap();
    assert!(after.windows(8).any(|w| w == br"\u65281?"));
    assert!(!after.windows(3).any(|w| w == br"\u-"));
    assert!(
        after
            .windows(br"{\titled Keep}".len())
            .any(|w| w == br"{\titled Keep}")
    );
    assert!(
        after
            .windows(br"{\author Alice}".len())
            .any(|w| w == br"{\author Alice}")
    );
    // Raw CP1252 0xE9 preserved untouched (no U+FFFD replacement)
    let mut expected_op = br"{\operator Caf".to_vec();
    expected_op.push(0xe9);
    expected_op.push(b'}');
    assert!(
        after
            .windows(expected_op.len())
            .any(|w| w == expected_op.as_slice())
    );

    let meta = read_metadata(&path).unwrap();
    assert_eq!(meta.title, "Hi\u{FF01}");
    assert_eq!(meta.authors, ["Alice"]);
}

#[test]
fn kindle_primary_language_preserve_asin_and_cover_without_eof_marker() {
    let dir = tempfile::tempdir().unwrap();
    let src_txt = dir.path().join("src.txt");
    fs::write(&src_txt, "Hello Kindle world.\n").unwrap();
    let mobi = dir.path().join("book.mobi");
    convert(&src_txt, &mobi).unwrap();

    // Set ASIN first
    edit_metadata(
        &mobi,
        &BTreeMap::from([
            (
                "identifiers".into(),
                "mobi-asin:B00TESTASIN,isbn:9780140449136".into(),
            ),
            ("languages".into(), "fra, eng, deu".into()),
        ]),
        None,
    )
    .unwrap();
    let m1 = read_metadata(&mobi).unwrap();
    assert_eq!(m1.languages, ["fra"]);
    assert_eq!(
        m1.identifiers.get("mobi-asin").map(String::as_str),
        Some("B00TESTASIN")
    );

    // Update identifiers with ONLY isbn (no amazon/asin/mobi-asin) + empty languages
    edit_metadata(
        &mobi,
        &BTreeMap::from([
            ("identifiers".into(), "isbn:9780000000002".into()),
            ("languages".into(), "".into()),
        ]),
        None,
    )
    .unwrap();
    let m2 = read_metadata(&mobi).unwrap();
    assert_eq!(
        m2.identifiers.get("mobi-asin").map(String::as_str),
        Some("B00TESTASIN")
    );
    assert_eq!(
        m2.identifiers.get("isbn").map(String::as_str),
        Some("9780000000002")
    );
    // Offset 92 locale preserved (fra) when languages was empty
    assert_eq!(m2.languages, ["fra"]);

    // Strip standard 4-byte EOF marker [0xe9, 0x8e, 0x0d, 0x0a] if present and test adding cover
    let mut raw = fs::read(&mobi).unwrap();
    if raw.ends_with(&[0xe9, 0x8e, 0x0d, 0x0a]) {
        let len = raw.len();
        raw[len - 4..].copy_from_slice(b"NOEF");
        fs::write(&mobi, &raw).unwrap();
    }
    let cover = jpeg_bytes(20, 30);
    edit_metadata(&mobi, &BTreeMap::new(), Some(Some(&cover))).unwrap();
    let m3 = read_metadata(&mobi).unwrap();
    assert!(m3.cover.is_some());
}

#[test]
fn odt_preserves_existing_series_index_when_updating_series() {
    let dir = tempfile::tempdir().unwrap();
    let odt = dir.path().join("book.odt");
    let meta_xml = r#"<?xml version="1.0" encoding="utf-8"?>
<office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0" xmlns:dc="http://purl.org/dc/elements/1.1/" office:version="1.3">
  <office:meta>
    <dc:title>ODT Book</dc:title>
    <meta:user-defined meta:name="opf.metadata" meta:value-type="boolean">true</meta:user-defined>
    <meta:user-defined meta:name="opf.series" meta:value-type="string">Old Series</meta:user-defined>
    <meta:user-defined meta:name="opf.seriesindex" meta:value-type="string">4.5</meta:user-defined>
  </office:meta>
</office:document-meta>"#;
    write_zip(&odt, &[("meta.xml", meta_xml.as_bytes())]);

    edit_metadata(
        &odt,
        &BTreeMap::from([("series".into(), "Renamed Series".into())]),
        None,
    )
    .unwrap();

    let meta = read_metadata(&odt).unwrap();
    assert_eq!(meta.series.as_deref(), Some("Renamed Series"));
    assert_eq!(meta.series_index, Some(4.5));
}

#[test]
fn fb2_identifiers_isbn_and_xsd_title_info_ordering() {
    let dir = tempfile::tempdir().unwrap();
    let fb2 = dir.path().join("book.fb2");
    let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0" xmlns:l="http://www.w3.org/1999/xlink">
  <description>
    <title-info>
      <lang>en</lang>
      <keywords>alpha</keywords>
      <date>2020</date>
      <src-lang>ru</src-lang>
      <translator><first-name>T</first-name><last-name>One</last-name></translator>
      <custom-ext>keep</custom-ext>
    </title-info>
  </description>
  <body><section><p>Text</p></section></body>
</FictionBook>"#;
    fs::write(&fb2, xml).unwrap();

    let cover = jpeg_bytes(16, 24);
    edit_metadata(
        &fb2,
        &BTreeMap::from([
            ("tags".into(), "sf, adventure".into()),
            ("authors".into(), "Ada Lovelace".into()),
            ("title".into(), "Engine".into()),
            ("comments".into(), "Notes".into()),
            ("languages".into(), "fra".into()),
            ("series".into(), "Analytic".into()),
            ("series_index".into(), "3".into()),
            ("identifiers".into(), "isbn:9780140449136".into()),
        ]),
        Some(Some(&cover)),
    )
    .unwrap();

    let after = fs::read_to_string(&fb2).unwrap();
    let doc = roxmltree::Document::parse(&after).unwrap();
    let ti = doc
        .descendants()
        .find(|n| n.tag_name().name() == "title-info")
        .unwrap();
    let order: Vec<&str> = ti
        .children()
        .filter(|n| n.is_element())
        .map(|n| n.tag_name().name())
        .collect();
    assert_eq!(
        order,
        vec![
            "genre",
            "genre",
            "author",
            "book-title",
            "annotation",
            "keywords",
            "date",
            "coverpage",
            "lang",
            "src-lang",
            "translator",
            "sequence",
            "custom-ext",
        ]
    );

    let meta = read_metadata(&fb2).unwrap();
    assert_eq!(
        meta.identifiers.get("isbn").map(String::as_str),
        Some("9780140449136")
    );
    assert_eq!(meta.title, "Engine");
    assert_eq!(meta.series.as_deref(), Some("Analytic"));
    assert_eq!(meta.series_index, Some(3.0));
}

#[test]
fn kindle_rgba_cover_and_device_send_preserves_exth_104_isbn() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src.epub");
    let azw3 = dir.path().join("book.azw3");
    let init_png = png_bytes(80, 120);
    write_zip(
        &src,
        &[
            ("mimetype", b"application/epub+zip"),
            (
                "META-INF/container.xml",
                br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            ),
            (
                "content.opf",
                br#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Kindle</dc:title><dc:identifier id="u">urn:uuid:k</dc:identifier><dc:language>en</dc:language><meta name="cover" content="cov"/></metadata><manifest><item id="cov" href="cover.png" media-type="image/png"/><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#,
            ),
            ("cover.png", &init_png),
            (
                "ch1.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>1</title></head><body><p>Hello</p></body></html>"#,
            ),
        ],
    );
    convert(&src, &azw3).unwrap();

    // RGBA WebP cover triggers both full-cover and EXTH 202 thumbnail JPEG encoding.
    let rgba = image::RgbaImage::from_pixel(64, 96, image::Rgba([30, 140, 200, 180]));
    let mut webp_buf = Vec::new();
    image::DynamicImage::ImageRgba8(rgba)
        .write_to(&mut Cursor::new(&mut webp_buf), image::ImageFormat::WebP)
        .unwrap();
    edit_metadata(
        &azw3,
        &BTreeMap::from([("identifiers".into(), "isbn:9780140449136".into())]),
        Some(Some(&webp_buf)),
    )
    .unwrap();
    assert!(read_metadata(&azw3).unwrap().cover.is_some());
    assert_eq!(
        read_metadata(&azw3)
            .unwrap()
            .identifiers
            .get("isbn")
            .map(String::as_str),
        Some("9780140449136")
    );

    // Device send with only non-ISBN identifiers must NOT wipe EXTH 104 ISBN.
    edit_library_metadata(
        &azw3,
        BTreeMap::from([
            ("title".into(), "Sent Title".into()),
            ("identifiers".into(), "goodreads:99999".into()),
        ]),
        None,
        MetadataTarget::Device,
    )
    .unwrap();
    let after_non_isbn = read_metadata(&azw3).unwrap();
    assert_eq!(after_non_isbn.title, "Sent Title");
    assert_eq!(
        after_non_isbn.identifiers.get("isbn").map(String::as_str),
        Some("9780140449136")
    );

    // Device send with comma inside URI and uppercase ISBN updates ISBN cleanly.
    edit_library_metadata(
        &azw3,
        BTreeMap::from([(
            "identifiers".into(),
            "uri:https://example.com/a,b,ISBN:9780140449143".into(),
        )]),
        None,
        MetadataTarget::Device,
    )
    .unwrap();
    assert_eq!(
        read_metadata(&azw3)
            .unwrap()
            .identifiers
            .get("isbn")
            .map(String::as_str),
        Some("9780140449143")
    );
}

#[test]
fn rtf_ansi_without_ansicpg_and_multiline_comments_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let rtf = dir.path().join("ansi.rtf");
    fs::write(
        &rtf,
        br"{\rtf1\ansi{\info{\title Caf\'e9 \u233\'e9}{\subject First\line Second\line\line \linear}}\pard Body}",
    )
    .unwrap();

    let meta = read_metadata(&rtf).unwrap();
    assert_eq!(meta.title, "Café é");
    assert_eq!(meta.comments.as_deref(), Some("First\nSecond\n\n\\linear"));

    // Round-trip multiline comments through edit + read.
    edit_metadata(
        &rtf,
        &BTreeMap::from([("comments".into(), "Line A\nLine B\n\nLine C".into())]),
        None,
    )
    .unwrap();
    let meta2 = read_metadata(&rtf).unwrap();
    assert_eq!(meta2.comments.as_deref(), Some("Line A\nLine B\n\nLine C"));
}

#[test]
fn epub_edit_conflicts_merged_isbn_cleared_title_and_mixed_case_title() {
    let dir = tempfile::tempdir().unwrap();
    let epub = dir.path().join("conflicts.epub");
    write_zip(
        &epub,
        &[
            ("mimetype", b"application/epub+zip"),
            (
                "META-INF/container.xml",
                br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            ),
            (
                "content.opf",
                br#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:Title>Old Mixed</dc:Title><dc:identifier id="u">urn:uuid:c1</dc:identifier><dc:identifier>urn:isbn:1111111111</dc:identifier><dc:language>en</dc:language></metadata><manifest/><spine/></package>"#,
            ),
        ],
    );

    // 1. Both identifiers + isbn together + mixed-case <dc:Title> replaced with title_sort.
    edit_epub(
        &epub,
        &BTreeMap::from([
            ("identifiers".into(), "goodreads:42,isbn:0000000000".into()),
            ("isbn".into(), "9780140449136".into()),
            ("title".into(), "The Book".into()),
            ("title_sort".into(), "Book, The".into()),
        ]),
        None,
    )
    .unwrap();
    let m1 = read_metadata(&epub).unwrap();
    assert_eq!(m1.title, "The Book");
    assert_eq!(m1.title_sort.as_deref(), Some("Book, The"));
    assert_eq!(
        m1.identifiers.get("goodreads").map(String::as_str),
        Some("42")
    );
    assert_eq!(
        m1.identifiers.get("isbn").map(String::as_str),
        Some("9780140449136")
    );

    // 2. Clearing title on EPUB 3 while title_sort is passed skips emitting dangling file-as.
    edit_epub(
        &epub,
        &BTreeMap::from([
            ("title".into(), String::new()),
            ("title_sort".into(), "Orphan".into()),
        ]),
        None,
    )
    .unwrap();
    let opf2 = read_zip_string(&epub, "content.opf");
    roxmltree::Document::parse(&opf2).unwrap();
    assert!(!opf2.contains(r#"property="file-as""#), "{opf2}");

    // 3. Mixed-case <dc:Title> with ONLY title_sort edit (no title field).
    let mixed = dir.path().join("mixed_only_sort.epub");
    write_zip(
        &mixed,
        &[
            ("mimetype", b"application/epub+zip"),
            (
                "META-INF/container.xml",
                br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            ),
            (
                "content.opf",
                br#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:Title>Mixed Only</dc:Title><dc:identifier id="u">urn:uuid:m2</dc:identifier><dc:language>en</dc:language></metadata><manifest/><spine/></package>"#,
            ),
        ],
    );
    edit_epub(
        &mixed,
        &BTreeMap::from([("title_sort".into(), "Only, Mixed".into())]),
        None,
    )
    .unwrap();
    assert_eq!(
        read_metadata(&mixed).unwrap().title_sort.as_deref(),
        Some("Only, Mixed")
    );

    // 4. Self-closing <metadata/> with both field and cover edit.
    let sc = dir.path().join("self_closing_edit.epub");
    write_zip(
        &sc,
        &[
            ("mimetype", b"application/epub+zip"),
            (
                "META-INF/container.xml",
                br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            ),
            (
                "content.opf",
                br#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0"><metadata/><manifest/><spine/></package>"#,
            ),
        ],
    );
    let cov = jpeg_bytes(16, 24);
    edit_epub(
        &sc,
        &BTreeMap::from([("title".into(), "Created".into())]),
        Some(Some(&cov)),
    )
    .unwrap();
    assert_eq!(read_metadata(&sc).unwrap().title, "Created");
    assert!(read_metadata(&sc).unwrap().cover.is_some());
}

#[test]
fn odt_preserves_meta_and_child_namespaces_and_unprefixed_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let odt1 = dir.path().join("ns.odt");
    let meta_xml = r#"<?xml version="1.0" encoding="utf-8"?>
<office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0" xmlns:dc="http://purl.org/dc/elements/1.1/" office:version="1.3">
  <office:meta xmlns:xlink="http://www.w3.org/1999/xlink">
    <dc:title>Before</dc:title>
    <meta:template xlink:href="template.ott"/>
    <ext:note xmlns:ext="urn:example:ext">keep-me</ext:note>
    <custom xmlns="urn:example:default">default-ns</custom>
  </office:meta>
</office:document-meta>"#;
    write_zip(&odt1, &[("meta.xml", meta_xml.as_bytes())]);

    edit_metadata(
        &odt1,
        &BTreeMap::from([("title".into(), "After".into())]),
        None,
    )
    .unwrap();
    let updated_meta = read_zip_string(&odt1, "meta.xml");
    let doc = roxmltree::Document::parse(&updated_meta).unwrap();
    assert_eq!(read_metadata(&odt1).unwrap().title, "After");
    assert!(
        doc.descendants().any(|n| n.tag_name().name() == "template"
            && n.attribute(("http://www.w3.org/1999/xlink", "href")) == Some("template.ott")),
        "{updated_meta}"
    );
    assert!(
        doc.descendants()
            .any(|n| n.tag_name().namespace() == Some("urn:example:ext")
                && n.tag_name().name() == "note"),
        "{updated_meta}"
    );
    assert!(
        doc.descendants()
            .any(|n| n.tag_name().namespace() == Some("urn:example:default")
                && n.tag_name().name() == "custom"),
        "{updated_meta}"
    );

    // Unprefixed default-namespace META-INF/manifest.xml without meta.xml.
    let odt2 = dir.path().join("unprefixed_manifest.odt");
    let manifest = r#"<?xml version="1.0" encoding="utf-8"?><manifest xmlns="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" version="1.3"><file-entry full-path="/" media-type="application/vnd.oasis.opendocument.text"/></manifest>"#;
    write_zip(&odt2, &[("META-INF/manifest.xml", manifest.as_bytes())]);

    edit_metadata(
        &odt2,
        &BTreeMap::from([("title".into(), "Unprefixed".into())]),
        None,
    )
    .unwrap();
    let updated_manifest = read_zip_string(&odt2, "META-INF/manifest.xml");
    let mdoc = roxmltree::Document::parse(&updated_manifest).unwrap();
    let manifest_ns = "urn:oasis:names:tc:opendocument:xmlns:manifest:1.0";
    assert!(
        mdoc.descendants()
            .any(|n| n.tag_name().namespace() == Some(manifest_ns)
                && n.tag_name().name() == "file-entry"
                && n.attribute((manifest_ns, "full-path")) == Some("meta.xml")
                && n.attribute((manifest_ns, "media-type")) == Some("text/xml")),
        "manifest file-entry attributes must be in MANIFESTNS per XML Namespaces 1.0 §6.2: {updated_manifest}"
    );
    assert_eq!(read_metadata(&odt2).unwrap().title, "Unprefixed");
}

#[test]
fn kindle_empty_full_title_and_cp1252_transliteration() {
    let dir = tempfile::tempdir().unwrap();
    let src_txt = dir.path().join("src.txt");
    fs::write(&src_txt, "Hello CP1252 Kindle.\n").unwrap();
    let mobi = dir.path().join("empty_title_1252.mobi");
    convert(&src_txt, &mobi).unwrap();

    // Mutate MOBI record 0: set encoding = 1252 (offset 28) and full_name_offset = 0, full_name_length = 0 (offsets 84, 88).
    let mut raw = fs::read(&mobi).unwrap();
    let rec0_off = u32::from_be_bytes(raw[78..82].try_into().unwrap()) as usize;
    raw[rec0_off + 28..rec0_off + 32].copy_from_slice(&1252u32.to_be_bytes());
    raw[rec0_off + 84..rec0_off + 88].copy_from_slice(&0u32.to_be_bytes());
    raw[rec0_off + 88..rec0_off + 92].copy_from_slice(&0u32.to_be_bytes());
    fs::write(&mobi, &raw).unwrap();

    edit_metadata(
        &mobi,
        &BTreeMap::from([
            ("title".into(), "Łódź Café 日本語".into()),
            ("authors".into(), "Stanisław Lem".into()),
        ]),
        None,
    )
    .unwrap();

    let after_bytes = fs::read(&mobi).unwrap();
    assert!(
        !after_bytes.windows(2).any(|w| w == b"&#"),
        "CP1252 Kindle metadata must not contain literal HTML numeric entities"
    );
    let meta = read_metadata(&mobi).unwrap();
    assert_eq!(meta.title, "Lódz Café ???");
    assert_eq!(meta.authors, vec!["Stanislaw Lem"]);
}

#[test]
fn opf12_dc_metadata_and_x_metadata_replace_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let epub = dir.path().join("opf12_nested.epub");
    let opf = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://openebook.org/namespaces/oeb-package/1.0/" unique-identifier="uid">
  <metadata>
    <dc-metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:oebpackage="http://openebook.org/namespaces/oeb-package/1.0/">
      <dc:Title>Old OPF12</dc:Title>
      <dc:Creator>Old Writer</dc:Creator>
      <dc:Language>en</dc:Language>
      <dc:Identifier id="uid">urn:uuid:1234</dc:Identifier>
    </dc-metadata>
    <x-metadata>
      <meta name="cover" content="cov1"/>
      <meta name="calibre:series" content="Old Series"/>
    </x-metadata>
  </metadata>
  <manifest>
    <item id="cov1" href="cover.jpg" media-type="image/jpeg"/>
  </manifest>
  <spine/>
</package>"#;
    let old_cover = jpeg_bytes(10, 10);
    write_zip(
        &epub,
        &[
            ("META-INF/container.xml", CONTAINER_XML.as_bytes()),
            ("content.opf", opf.as_bytes()),
            ("cover.jpg", &old_cover),
        ],
    );

    let new_cover = jpeg_bytes(24, 32);
    edit_epub(
        &epub,
        &BTreeMap::from([
            ("title".into(), "New OPF12".into()),
            ("authors".into(), "New Writer".into()),
            ("series".into(), "New Series".into()),
            ("languages".into(), "fra".into()),
        ]),
        Some(Some(&new_cover)),
    )
    .unwrap();

    let updated = read_zip_string(&epub, "content.opf");
    assert!(!updated.contains("Old OPF12"), "{updated}");
    assert!(!updated.contains("Old Writer"), "{updated}");
    assert!(!updated.contains("Old Series"), "{updated}");
    let doc = roxmltree::Document::parse(&updated).unwrap();
    let dc_meta = doc
        .descendants()
        .find(|n| n.tag_name().name() == "dc-metadata")
        .unwrap();
    assert!(
        dc_meta
            .children()
            .any(|n| n.tag_name().name() == "title" && n.text() == Some("New OPF12")),
        "{updated}"
    );
    let x_meta = doc
        .descendants()
        .find(|n| n.tag_name().name() == "x-metadata")
        .unwrap();
    assert!(
        x_meta
            .children()
            .any(|n| n.attribute("name") == Some("calibre:series")
                && n.attribute("content") == Some("New Series")),
        "{updated}"
    );

    let meta = read_metadata(&epub).unwrap();
    assert_eq!(meta.title, "New OPF12");
    assert_eq!(meta.authors, vec!["New Writer"]);
    assert_eq!(meta.series.as_deref(), Some("New Series"));
    assert_eq!(meta.languages, vec!["fra"]);
    assert_eq!(meta.cover.as_deref(), Some(new_cover.as_slice()));
}

#[test]
fn epub3_series_omitted_type_legacy_index_and_translator_only_author() {
    let dir = tempfile::tempdir().unwrap();

    // 1. Omitted collection-type accepted, explicit "set" excluded.
    let epub_untyped = dir.path().join("untyped_series.epub");
    let opf_untyped = r##"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Book</dc:title>
    <dc:identifier id="uid">urn:uuid:s1</dc:identifier>
    <meta property="belongs-to-collection" id="set1">Box Set</meta>
    <meta refines="#set1" property="collection-type">set</meta>
    <meta property="belongs-to-collection">Untyped Saga</meta>
  </metadata>
  <manifest/>
  <spine/>
</package>"##;
    write_zip(
        &epub_untyped,
        &[
            ("META-INF/container.xml", CONTAINER_XML.as_bytes()),
            ("content.opf", opf_untyped.as_bytes()),
        ],
    );
    assert_eq!(
        read_metadata(&epub_untyped).unwrap().series.as_deref(),
        Some("Untyped Saga")
    );
    edit_epub(
        &epub_untyped,
        &BTreeMap::from([("series_index".into(), "3".into())]),
        None,
    )
    .unwrap();
    let m1 = read_metadata(&epub_untyped).unwrap();
    assert_eq!(m1.series.as_deref(), Some("Untyped Saga"));
    assert_eq!(m1.series_index, Some(3.0));
    assert!(read_zip_string(&epub_untyped, "content.opf").contains("Box Set"));

    // 2. Legacy calibre:series preserved when editing series_index alone on EPUB 3.
    let epub_legacy = dir.path().join("legacy_series.epub");
    let opf_legacy = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Legacy</dc:title>
    <dc:identifier id="uid">urn:uuid:s2</dc:identifier>
    <meta name="calibre:series" content="Legacy Saga"/>
    <meta name="calibre:series_index" content="1"/>
  </metadata>
  <manifest/>
  <spine/>
</package>"#;
    write_zip(
        &epub_legacy,
        &[
            ("META-INF/container.xml", CONTAINER_XML.as_bytes()),
            ("content.opf", opf_legacy.as_bytes()),
        ],
    );
    edit_epub(
        &epub_legacy,
        &BTreeMap::from([("series_index".into(), "4.5".into())]),
        None,
    )
    .unwrap();
    let m2 = read_metadata(&epub_legacy).unwrap();
    assert_eq!(m2.series.as_deref(), Some("Legacy Saga"));
    assert_eq!(m2.series_index, Some(4.5));

    // 3. Translator-only EPUB 3 must not synthesize "Unknown" when editing author_sort alone.
    let epub_trl = dir.path().join("translator_only.epub");
    let opf_trl = r##"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Translated</dc:title>
    <dc:creator id="c1">Translator Name</dc:creator>
    <meta refines="#c1" property="role" scheme="marc:relators">trl</meta>
    <dc:identifier id="uid">urn:uuid:s3</dc:identifier>
  </metadata>
  <manifest/>
  <spine/>
</package>"##;
    write_zip(
        &epub_trl,
        &[
            ("META-INF/container.xml", CONTAINER_XML.as_bytes()),
            ("content.opf", opf_trl.as_bytes()),
        ],
    );
    edit_epub(
        &epub_trl,
        &BTreeMap::from([("author_sort".into(), "Sort, Ignored".into())]),
        None,
    )
    .unwrap();
    let opf_trl_after = read_zip_string(&epub_trl, "content.opf");
    assert!(
        !opf_trl_after.contains(">Unknown<"),
        "must not synthesize Unknown creator: {opf_trl_after}"
    );
    assert!(opf_trl_after.contains("Translator Name"));
}

#[test]
fn epub2_case_insensitive_role_secondary_file_as_and_chinese_unknown_languages() {
    let dir = tempfile::tempdir().unwrap();
    let epub = dir.path().join("epub2_auth_lang.epub");
    let opf = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:title>Dual</dc:title>
    <dc:creator opf:role="AUT" opf:file-as="Old, Alice">Alice Old</dc:creator>
    <dc:creator opf:role="Aut" opf:file-as="Old, Bob">Bob Old</dc:creator>
    <dc:language>en</dc:language>
    <dc:identifier id="uid">urn:uuid:e2</dc:identifier>
  </metadata>
  <manifest/>
  <spine/>
</package>"#;
    write_zip(
        &epub,
        &[
            ("META-INF/container.xml", CONTAINER_XML.as_bytes()),
            ("content.opf", opf.as_bytes()),
        ],
    );

    edit_epub(
        &epub,
        &BTreeMap::from([
            ("authors".into(), "Charlie New & Dana New".into()),
            ("author_sort".into(), "New, Charlie".into()),
            ("languages".into(), "zh-Hans-CN, zh-Hant-TW".into()),
        ]),
        None,
    )
    .unwrap();
    let opf1 = read_zip_string(&epub, "content.opf");
    assert!(
        !opf1.contains("Old, Bob"),
        "stale secondary file-as: {opf1}"
    );
    assert!(opf1.contains("New, Charlie"), "{opf1}");
    assert!(opf1.contains(">zh-Hans-CN<"), "{opf1}");
    assert!(opf1.contains(">zh-Hant-TW<"), "{opf1}");

    // Clearing author_sort clears all file-as; zh-Hans / zh-Hant preserved; unknown language does not wipe existing.
    edit_epub(
        &epub,
        &BTreeMap::from([
            ("author_sort".into(), String::new()),
            ("languages".into(), "zh-Hans, zh-Hant".into()),
        ]),
        None,
    )
    .unwrap();
    let opf2 = read_zip_string(&epub, "content.opf");
    assert!(opf2.contains(">zh-Hans<"), "{opf2}");
    assert!(opf2.contains(">zh-Hant<"), "{opf2}");
    assert_eq!(read_metadata(&epub).unwrap().author_sort, None);

    edit_epub(
        &epub,
        &BTreeMap::from([("languages".into(), "not_a_real_lang".into())]),
        None,
    )
    .unwrap();
    let opf3 = read_zip_string(&epub, "content.opf");
    assert!(
        opf3.contains("<dc:language"),
        "unknown language must not wipe all dc:language elements: {opf3}"
    );
}

#[test]
fn rtf_cjk_utf8_codepages_sectd_and_uc_tracking() {
    let dir = tempfile::tempdir().unwrap();

    // 1. \sectd before {\info and \ansicpg65001 UTF-8 multi-byte \'xx
    let rtf_utf8 = dir.path().join("utf8_sectd.rtf");
    fs::write(
        &rtf_utf8,
        br"{\rtf1\ansi\ansicpg65001\sectd\sectdefaultcl{\info{\title \'e6\'97\'a5\'e6\'9c\'ac}}\pard Body}",
    )
    .unwrap();
    assert_eq!(read_metadata(&rtf_utf8).unwrap().title, "日本");

    // 2. \ansicpg932 Shift-JIS with \uc2 skipping 2 fallback \'xx bytes
    let rtf_sjis = dir.path().join("sjis_uc2.rtf");
    fs::write(
        &rtf_sjis,
        br"{\rtf1\ansi\ansicpg932\uc2{\info{\title \u26085\'93\'fa!}}\pard Body}",
    )
    .unwrap();
    assert_eq!(read_metadata(&rtf_sjis).unwrap().title, "日!");

    // 3. \uc0 skipping 0 fallback chars + editing with non-ASCII resets \uc1 cleanly
    let rtf_uc0 = dir.path().join("uc0.rtf");
    fs::write(
        &rtf_uc0,
        br"{\rtf1\ansi\ansicpg1252\uc0{\info{\title \u233A}}\pard Body}",
    )
    .unwrap();
    assert_eq!(read_metadata(&rtf_uc0).unwrap().title, "éA");

    edit_metadata(
        &rtf_uc0,
        &BTreeMap::from([("title".into(), "Café Z".into())]),
        None,
    )
    .unwrap();
    assert_eq!(read_metadata(&rtf_uc0).unwrap().title, "Café Z");
}

#[test]
fn kfx_container_info_index_offset_and_explicit_cover_resolution() {
    use bindery_formats::ebook_rs::kfx::ion::{ION_BVM, IonValue, encode_stream};

    let dir = tempfile::tempdir().unwrap();
    let kfx_path = dir.path().join("custom_offset_cover.kfx");

    // Create two distinct images: body image (red) first, actual cover image (blue) second.
    let mut red_jpg = Vec::new();
    image::RgbImage::from_pixel(8, 8, image::Rgb([220, 20, 20]))
        .write_to(&mut Cursor::new(&mut red_jpg), image::ImageFormat::Jpeg)
        .unwrap();
    let mut blue_jpg = Vec::new();
    image::RgbImage::from_pixel(12, 16, image::Rgb([20, 60, 230]))
        .write_to(&mut Cursor::new(&mut blue_jpg), image::ImageFormat::Jpeg)
        .unwrap();

    // Local symbols start at YJ_MAX_ID + 1 = 852:
    // 852 = "e_body", 853 = "rsrc_body", 854 = "e_cover", 855 = "rsrc_cover"
    let doc_symbols = encode_stream(&[IonValue::Struct(vec![(
        7,
        IonValue::List(vec![
            IonValue::String("e_body".into()),
            IonValue::String("rsrc_body".into()),
            IonValue::String("e_cover".into()),
            IonValue::String("rsrc_cover".into()),
        ]),
    )])]);

    let enty_hdr = b"ENTY\x01\x00\x0a\x00\x00\x00";
    let mut payload = Vec::new();
    let mut entries: Vec<(u32, u32, u64, u64)> = Vec::new();
    let mut push_entity = |entity_id: u32, type_id: u32, body: &[u8]| {
        let off = payload.len() as u64;
        payload.extend_from_slice(enty_hdr);
        payload.extend_from_slice(body);
        entries.push((
            entity_id,
            type_id,
            off,
            (enty_hdr.len() + body.len()) as u64,
        ));
    };

    // Put body 417 image FIRST so naive first-417 fallback would pick the wrong image!
    push_entity(853, 417, &red_jpg);
    push_entity(855, 417, &blue_jpg);
    // Entity 164 external_resource mapping e_cover (854) -> location "rsrc_cover"
    let ext_cover = encode_stream(&[IonValue::Struct(vec![
        (165, IonValue::String("rsrc_cover".into())),
        (175, IonValue::Symbol(854)),
    ])]);
    push_entity(854, 164, &ext_cover);
    // Entity 490 book_metadata pointing cover_image -> "e_cover"
    let book_meta = encode_stream(&[IonValue::Struct(vec![(
        491,
        IonValue::List(vec![IonValue::Struct(vec![(
            258,
            IonValue::List(vec![
                IonValue::Struct(vec![
                    (492, IonValue::String("title".into())),
                    (307, IonValue::String("KFX Cover Book".into())),
                ]),
                IonValue::Struct(vec![
                    (492, IonValue::String("cover_image".into())),
                    (307, IonValue::String("e_cover".into())),
                ]),
            ]),
        )])]),
    )])]);
    push_entity(490, 490, &book_meta);

    // Place doc_symbols at offset 18, index table AFTER doc_symbols (NOT at offset 18!),
    // and container_info AFTER the index table.
    let sym_offset = 18usize;
    let idx_offset = sym_offset + doc_symbols.len();
    let idx_len = entries.len() * 24;
    let info_offset = idx_offset + idx_len;
    let container_info = encode_stream(&[IonValue::Struct(vec![
        (413, IonValue::Int(idx_offset as i64)),
        (414, IonValue::Int(idx_len as i64)),
        (415, IonValue::Int(sym_offset as i64)),
        (416, IonValue::Int(doc_symbols.len() as i64)),
    ])]);
    assert!(container_info.starts_with(&ION_BVM));
    let header_len = info_offset + container_info.len();

    let mut out = Vec::new();
    out.extend_from_slice(b"CONT");
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&(header_len as u32).to_le_bytes());
    out.extend_from_slice(&(info_offset as u32).to_le_bytes());
    out.extend_from_slice(&(container_info.len() as u32).to_le_bytes());
    out.extend_from_slice(&doc_symbols);
    for (eid, tid, off, len) in entries {
        out.extend_from_slice(&eid.to_le_bytes());
        out.extend_from_slice(&tid.to_le_bytes());
        out.extend_from_slice(&off.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
    }
    out.extend_from_slice(&container_info);
    out.extend_from_slice(&payload);
    fs::write(&kfx_path, &out).unwrap();

    let meta = read_metadata(&kfx_path).unwrap();
    assert_eq!(meta.title, "KFX Cover Book");
    assert_eq!(
        meta.cover.as_deref(),
        Some(blue_jpg.as_slice()),
        "must resolve explicit cover_image rather than first 417 body image"
    );
}

#[test]
fn fb2_preserves_title_info_attributes_and_namespaces() {
    let dir = tempfile::tempdir().unwrap();
    let fb2 = dir.path().join("ns_ti.fb2");
    // xmlns:l is declared ONLY on <title-info>, not on <FictionBook>.
    let xml = r##"<?xml version="1.0" encoding="utf-8"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0">
  <description>
    <title-info xmlns:l="http://www.w3.org/1999/xlink" xml:lang="en">
      <book-title>Before</book-title>
      <coverpage><image l:href="#c1"/></coverpage>
      <lang>en</lang>
    </title-info>
  </description>
  <body><section><p>Text</p></section></body>
</FictionBook>"##;
    fs::write(&fb2, xml).unwrap();

    edit_metadata(
        &fb2,
        &BTreeMap::from([("title".into(), "After".into())]),
        None,
    )
    .unwrap();

    let after = fs::read_to_string(&fb2).unwrap();
    assert!(after.contains(r#"xmlns:l="http://www.w3.org/1999/xlink""#));
    assert!(after.contains(r#"xml:lang="en""#));
    roxmltree::Document::parse(&after).unwrap();
    assert_eq!(read_metadata(&fb2).unwrap().title, "After");
}

#[test]
fn docx_odt_ampersand_authors_odt_language_name_and_utf16_manifest_comment() {
    let dir = tempfile::tempdir().unwrap();

    // 1. DOCX author containing literal '&'
    let src_txt = dir.path().join("src.txt");
    fs::write(&src_txt, "Hello").unwrap();
    let docx = dir.path().join("amp.docx");
    convert(&src_txt, &docx).unwrap();
    edit_metadata(
        &docx,
        &BTreeMap::from([("authors".into(), "Ada North & Smith && Co.".into())]),
        None,
    )
    .unwrap();
    assert_eq!(
        read_metadata(&docx).unwrap().authors,
        vec!["Ada North", "Smith & Co."]
    );

    // 2. ODT author containing literal '&' + full language name ("French")
    //    + UTF-16LE manifest with trailing comment containing "</fake>" + special version char
    let odt = dir.path().join("amp_utf16.odt");
    let manifest_str = r#"<?xml version="1.0" encoding="utf-16"?><manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.3&quot;x"><manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.text"/></manifest:manifest><!-- </fake> -->"#;
    let mut manifest_utf16 = vec![0xFFu8, 0xFE];
    for u in manifest_str.encode_utf16() {
        manifest_utf16.extend_from_slice(&u.to_le_bytes());
    }
    write_zip(&odt, &[("META-INF/manifest.xml", &manifest_utf16)]);

    edit_metadata(
        &odt,
        &BTreeMap::from([
            ("title".into(), "ODT UTF16".into()),
            ("authors".into(), "Ada North & Smith && Co.".into()),
            ("languages".into(), "French".into()),
        ]),
        None,
    )
    .unwrap();

    let manifest_bytes = read_zip_bytes(&odt, "META-INF/manifest.xml");
    let manifest_decoded =
        bindery_formats::decode_xml_text(&manifest_bytes, "META-INF/manifest.xml").unwrap();
    let mdoc = roxmltree::Document::parse(&manifest_decoded).unwrap();
    assert!(
        mdoc.descendants()
            .any(|n| n.tag_name().name() == "file-entry"
                && n.attribute((
                    "urn:oasis:names:tc:opendocument:xmlns:manifest:1.0",
                    "full-path"
                )) == Some("meta.xml")),
        "{manifest_decoded}"
    );
    assert!(manifest_decoded.contains("<!-- </fake> -->"));

    let meta = read_metadata(&odt).unwrap();
    assert_eq!(meta.title, "ODT UTF16");
    assert_eq!(meta.authors, vec!["Ada North", "Smith & Co."]);
    assert_eq!(meta.languages, vec!["fra"]);
}

#[test]
fn pdf_xmp_empty_subject_attr_series_nul_padded_and_malformed_fallback() {
    let dir = tempfile::tempdir().unwrap();

    // 1. Empty <dc:subject>, attribute-shorthand calibre:series, and trailing NUL padding
    let pdf1 = dir.path().join("xmp_edge.pdf");
    let mut doc = lopdf::Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
    });
    doc.objects.insert(
        pages_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }),
    );
    let mut xmp_bytes = br#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?><x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:calibre="http://calibre-ebook.com/xmp-namespace" xmlns:calibreSI="http://calibre-ebook.com/xmp-namespace-series-index"><rdf:Description rdf:about=""><dc:subject><rdf:Bag/></dc:subject><calibre:series rdf:value="Dune" calibreSI:series_index="3.5"/></rdf:Description></rdf:RDF></x:xmpmeta><?xpacket end="w"?>"#.to_vec();
    xmp_bytes.extend_from_slice(&[0u8; 16]);
    let meta_id = doc.add_object(lopdf::Stream::new(
        dictionary! { "Type" => "Metadata", "Subtype" => "XML" },
        xmp_bytes,
    ));
    let info_id = doc.add_object(dictionary! {
        "Title" => lopdf::Object::string_literal("Original PDF"),
        "Keywords" => lopdf::Object::string_literal("Alpha, Beta"),
    });
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
        "Metadata" => meta_id,
    });
    doc.trailer.set("Root", catalog_id);
    doc.trailer.set("Info", info_id);
    doc.save(&pdf1).unwrap();

    let m1 = read_metadata(&pdf1).unwrap();
    assert_eq!(m1.tags, vec!["Alpha", "Beta"]);
    assert_eq!(m1.series.as_deref(), Some("Dune"));
    assert_eq!(m1.series_index, Some(3.5));

    // Editing NUL-padded XMP succeeds and retains existing series.
    edit_metadata(
        &pdf1,
        &BTreeMap::from([("title".into(), "Edited NUL".into())]),
        None,
    )
    .unwrap();
    let m1_after = read_metadata(&pdf1).unwrap();
    assert_eq!(m1_after.title, "Edited NUL");
    assert_eq!(m1_after.series.as_deref(), Some("Dune"));

    // 2. Malformed existing XMP falls back cleanly to a fresh XMP packet on edit.
    let pdf2 = dir.path().join("xmp_corrupt.pdf");
    let mut doc2 = lopdf::Document::with_version("1.5");
    let pages_id2 = doc2.new_object_id();
    let page_id2 = doc2.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id2,
        "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
    });
    doc2.objects.insert(
        pages_id2,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id2.into()],
            "Count" => 1,
        }),
    );
    let bad_meta = doc2.add_object(lopdf::Stream::new(
        dictionary! { "Type" => "Metadata", "Subtype" => "XML" },
        b"<broken><xmp".to_vec(),
    ));
    let catalog_id2 = doc2.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id2,
        "Metadata" => bad_meta,
    });
    doc2.trailer.set("Root", catalog_id2);
    doc2.save(&pdf2).unwrap();

    edit_metadata(
        &pdf2,
        &BTreeMap::from([("title".into(), "Recovered".into())]),
        None,
    )
    .unwrap();
    assert_eq!(read_metadata(&pdf2).unwrap().title, "Recovered");
}

#[test]
fn extra_css_breakout_sanitized_in_epub_and_oeb_replaces_existing() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src.txt");
    fs::write(&src, "First paragraph.\n\nSecond paragraph.\n").unwrap();
    let epub = dir.path().join("styled.epub");
    let opts = bindery_formats::ConvertOptions {
        extra_css: Some(
            r#"div > p { content: "a & b"; } </STYLE><script>bad()</script> ]]>"#.into(),
        ),
        ..Default::default()
    };
    bindery_formats::convert_with_options(&src, &epub, &opts).unwrap();

    let mut z = ZipArchive::new(fs::File::open(&epub).unwrap()).unwrap();
    let mut checked_xhtml = 0;
    let mut found_style = false;
    for i in 0..z.len() {
        let mut entry = z.by_index(i).unwrap();
        let name = entry.name().unwrap().into_owned();
        if name.ends_with(".xhtml") {
            let mut xml = String::new();
            entry.read_to_string(&mut xml).unwrap();
            roxmltree::Document::parse_with_options(
                &xml,
                roxmltree::ParsingOptions {
                    allow_dtd: true,
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("invalid XHTML in {name}: {e}\n{xml}"));
            assert!(
                !xml.to_ascii_lowercase().contains("</style><script>"),
                "style breakout in {name}: {xml}"
            );
            if xml.contains("div > p") {
                found_style = true;
            }
            checked_xhtml += 1;
        }
    }
    assert!(checked_xhtml > 0);
    assert!(
        found_style,
        "expected sanitized extra_css inside EPUB XHTML"
    );

    // Replacing an existing OEB directory atomically succeeds cleanly.
    let oeb = dir.path().join("out.oeb");
    convert(&src, &oeb).unwrap();
    assert!(oeb.is_dir());
    bindery_formats::convert_with_options(&src, &oeb, &opts).unwrap();
    assert!(oeb.is_dir());
}

#[test]
fn epub3_hybrid_series_index_edit_and_unique_collection_ids() {
    let dir = tempfile::tempdir().unwrap();

    // 1. EPUB 3 with BOTH legacy calibre:series and belongs-to-collection:
    //    readback must not lose group-position, and series_index-only edit must not lose data.
    let hybrid = dir.path().join("hybrid_series.epub");
    let opf_hybrid = r##"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Hybrid</dc:title>
    <dc:identifier id="uid">urn:uuid:hyb1</dc:identifier>
    <meta name="calibre:series" content="Hybrid Saga"/>
    <meta property="belongs-to-collection" id="c1">Hybrid Saga</meta>
    <meta refines="#c1" property="group-position">2.5</meta>
  </metadata>
  <manifest/>
  <spine/>
</package>"##;
    write_zip(
        &hybrid,
        &[
            ("META-INF/container.xml", CONTAINER_XML.as_bytes()),
            ("content.opf", opf_hybrid.as_bytes()),
        ],
    );
    let before = read_metadata(&hybrid).unwrap();
    assert_eq!(before.series.as_deref(), Some("Hybrid Saga"));
    assert_eq!(before.series_index, Some(2.5));

    edit_epub(
        &hybrid,
        &BTreeMap::from([("series_index".into(), "7.5".into())]),
        None,
    )
    .unwrap();
    let opf_after = read_zip_string(&hybrid, "content.opf");
    assert!(
        !opf_after.contains(r#"name="calibre:series""#),
        "redundant legacy calibre:series should be removed on EPUB 3 upgrade: {opf_after}"
    );
    let after = read_metadata(&hybrid).unwrap();
    assert_eq!(after.series.as_deref(), Some("Hybrid Saga"));
    assert_eq!(after.series_index, Some(7.5));

    // Renaming preserves an omitted index. Explicitly clearing it removes the refinement.
    edit_epub(
        &hybrid,
        &BTreeMap::from([("series".into(), "New Saga".into())]),
        None,
    )
    .unwrap();
    assert_eq!(read_metadata(&hybrid).unwrap().series_index, Some(7.5));
    edit_epub(
        &hybrid,
        &BTreeMap::from([("series_index".into(), String::new())]),
        None,
    )
    .unwrap();
    let cleared = read_zip_string(&hybrid, "content.opf");
    assert!(cleared.contains("New Saga"));
    assert!(!cleared.contains("group-position"));

    // 2. Multiple belongs-to-collection nodes lacking id must receive distinct XML IDs.
    let multi = dir.path().join("multi_collection.epub");
    let opf_multi = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Multi</dc:title>
    <dc:identifier id="uid">urn:uuid:multi1</dc:identifier>
    <meta property="belongs-to-collection">First Saga</meta>
    <meta property="belongs-to-collection">Second Saga</meta>
  </metadata>
  <manifest/>
  <spine/>
</package>"#;
    write_zip(
        &multi,
        &[
            ("META-INF/container.xml", CONTAINER_XML.as_bytes()),
            ("content.opf", opf_multi.as_bytes()),
        ],
    );
    edit_epub(
        &multi,
        &BTreeMap::from([("series_index".into(), "4".into())]),
        None,
    )
    .unwrap();
    let multi_opf = read_zip_string(&multi, "content.opf");
    let doc = roxmltree::Document::parse(&multi_opf).unwrap();
    let ids: Vec<_> = doc
        .descendants()
        .filter(|n| n.attribute("property") == Some("belongs-to-collection"))
        .filter_map(|n| n.attribute("id"))
        .collect();
    assert_eq!(ids.len(), 2, "expected 2 collection IDs: {multi_opf}");
    assert_ne!(
        ids[0], ids[1],
        "duplicate XML id emitted on belongs-to-collection: {multi_opf}"
    );
    let refines: Vec<_> = doc
        .descendants()
        .filter(|n| n.attribute("property") == Some("group-position"))
        .filter_map(|n| n.attribute("refines"))
        .collect();
    assert_eq!(
        refines,
        vec![format!("#{}", ids[0]), format!("#{}", ids[1])]
    );
}

#[test]
fn fb2_series_index_only_preserves_sequence_including_publish_info() {
    let dir = tempfile::tempdir().unwrap();

    // 1. Clearing series_index alone preserves <sequence name="..."/>; clearing series deletes it.
    let fb2 = dir.path().join("seq_clear_index.fb2");
    let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0">
  <description>
    <title-info>
      <book-title>Foundation</book-title>
      <sequence name="Foundation Series" number="3"/>
    </title-info>
  </description>
  <body><section><p>Text</p></section></body>
</FictionBook>"#;
    fs::write(&fb2, xml).unwrap();

    edit_metadata(
        &fb2,
        &BTreeMap::from([("series_index".into(), String::new())]),
        None,
    )
    .unwrap();
    let m1 = read_metadata(&fb2).unwrap();
    assert_eq!(m1.series.as_deref(), Some("Foundation Series"));
    assert_eq!(m1.series_index, None);

    edit_metadata(
        &fb2,
        &BTreeMap::from([("series".into(), String::new())]),
        None,
    )
    .unwrap();
    let m2 = read_metadata(&fb2).unwrap();
    assert_eq!(m2.series, None);
    assert_eq!(m2.series_index, None);

    // 2. Existing <sequence> in <publish-info> is preserved on series_index-only edit.
    let fb2_pi = dir.path().join("seq_publish_info.fb2");
    let xml_pi = r#"<?xml version="1.0" encoding="utf-8"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0">
  <description>
    <title-info>
      <book-title>Published Seq</book-title>
    </title-info>
    <publish-info>
      <sequence name="Publish Saga" number="2"/>
    </publish-info>
  </description>
  <body><section><p>Text</p></section></body>
</FictionBook>"#;
    fs::write(&fb2_pi, xml_pi).unwrap();

    edit_metadata(
        &fb2_pi,
        &BTreeMap::from([("series_index".into(), "5".into())]),
        None,
    )
    .unwrap();
    let m_pi = read_metadata(&fb2_pi).unwrap();
    assert_eq!(m_pi.series.as_deref(), Some("Publish Saga"));
    assert_eq!(m_pi.series_index, Some(5.0));
}

#[test]
fn kfx_dynamic_symbol_table_base_and_small_unrelated_entities() {
    use bindery_formats::ebook_rs::kfx::ion::{IonValue, encode_stream};

    let dir = tempfile::tempdir().unwrap();
    let mut red_jpg = Vec::new();
    image::RgbImage::from_pixel(8, 8, image::Rgb([220, 20, 20]))
        .write_to(&mut Cursor::new(&mut red_jpg), image::ImageFormat::Jpeg)
        .unwrap();
    let mut blue_jpg = Vec::new();
    image::RgbImage::from_pixel(12, 16, image::Rgb([20, 60, 230]))
        .write_to(&mut Cursor::new(&mut blue_jpg), image::ImageFormat::Jpeg)
        .unwrap();

    let build_kfx = |sym_table: IonValue, local_start: u32, path: &Path| {
        let doc_symbols = encode_stream(&[sym_table]);
        let enty_hdr = b"ENTY\x01\x00\x0a\x00\x00\x00";
        let mut payload = Vec::new();
        let mut entries: Vec<(u32, u32, u64, u64)> = Vec::new();

        // Add unrelated small entities (< 10 bytes) that must NOT abort parsing.
        let small_off = payload.len() as u64;
        payload.extend_from_slice(b"TINY");
        entries.push((999, 999, small_off, 4));
        entries.push((998, 998, payload.len() as u64, 0));

        let mut push_entity = |entity_id: u32, type_id: u32, body: &[u8]| {
            let off = payload.len() as u64;
            payload.extend_from_slice(enty_hdr);
            payload.extend_from_slice(body);
            entries.push((
                entity_id,
                type_id,
                off,
                (enty_hdr.len() + body.len()) as u64,
            ));
        };

        // Body image first, actual cover second.
        push_entity(local_start + 1, 417, &red_jpg);
        push_entity(local_start + 3, 417, &blue_jpg);
        let ext_cover = encode_stream(&[IonValue::Struct(vec![
            (165, IonValue::String("rsrc_cover".into())),
            (175, IonValue::Symbol((local_start + 2) as u64)),
        ])]);
        push_entity(local_start + 2, 164, &ext_cover);
        let book_meta = encode_stream(&[IonValue::Struct(vec![(
            491,
            IonValue::List(vec![IonValue::Struct(vec![(
                258,
                IonValue::List(vec![
                    IonValue::Struct(vec![
                        (492, IonValue::String("title".into())),
                        (307, IonValue::String("Dynamic Sym KFX".into())),
                    ]),
                    IonValue::Struct(vec![
                        (492, IonValue::String("cover_image".into())),
                        (307, IonValue::String("e_cover".into())),
                    ]),
                ]),
            )])]),
        )])]);
        push_entity(490, 490, &book_meta);

        let sym_offset = 18usize;
        let idx_offset = sym_offset + doc_symbols.len();
        let idx_len = entries.len() * 24;
        let info_offset = idx_offset + idx_len;
        let container_info = encode_stream(&[IonValue::Struct(vec![
            (413, IonValue::Int(idx_offset as i64)),
            (414, IonValue::Int(idx_len as i64)),
            (415, IonValue::Int(sym_offset as i64)),
            (416, IonValue::Int(doc_symbols.len() as i64)),
        ])]);
        let header_len = info_offset + container_info.len();

        let mut out = Vec::new();
        out.extend_from_slice(b"CONT");
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&(header_len as u32).to_le_bytes());
        out.extend_from_slice(&(info_offset as u32).to_le_bytes());
        out.extend_from_slice(&(container_info.len() as u32).to_le_bytes());
        out.extend_from_slice(&doc_symbols);
        for (eid, tid, off, len) in entries {
            out.extend_from_slice(&eid.to_le_bytes());
            out.extend_from_slice(&tid.to_le_bytes());
            out.extend_from_slice(&off.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
        }
        out.extend_from_slice(&container_info);
        out.extend_from_slice(&payload);
        fs::write(path, &out).unwrap();
    };

    // Case 1: imports with max_id = 500 -> base = 9 + 500 = 509, local symbols start at 510.
    let kfx_imports = dir.path().join("imports_v5.kfx");
    build_kfx(
        IonValue::Struct(vec![
            (
                6,
                IonValue::List(vec![IonValue::Struct(vec![
                    (4, IonValue::String("YJ_symbols".into())),
                    (5, IonValue::Int(5)),
                    (8, IonValue::Int(500)),
                ])]),
            ),
            (
                7,
                IonValue::List(vec![
                    IonValue::String("e_body".into()),
                    IonValue::String("rsrc_body".into()),
                    IonValue::String("e_cover".into()),
                    IonValue::String("rsrc_cover".into()),
                ]),
            ),
        ]),
        510,
        &kfx_imports,
    );
    let m_imp = read_metadata(&kfx_imports).unwrap();
    assert_eq!(m_imp.title, "Dynamic Sym KFX");
    assert_eq!(m_imp.cover.as_deref(), Some(blue_jpg.as_slice()));

    // Case 2: top-level max_id = 910 with 4 symbols -> base = 906, local symbols start at 907.
    let kfx_max_id = dir.path().join("top_max_id.kfx");
    build_kfx(
        IonValue::Struct(vec![
            (8, IonValue::Int(910)),
            (
                7,
                IonValue::List(vec![
                    IonValue::String("e_body".into()),
                    IonValue::String("rsrc_body".into()),
                    IonValue::String("e_cover".into()),
                    IonValue::String("rsrc_cover".into()),
                ]),
            ),
        ]),
        907,
        &kfx_max_id,
    );
    let m_top = read_metadata(&kfx_max_id).unwrap();
    assert_eq!(m_top.title, "Dynamic Sym KFX");
    assert_eq!(m_top.cover.as_deref(), Some(blue_jpg.as_slice()));
}

#[test]
fn koreader_lua_utf8_byte_escapes_and_modern_bookmarks() {
    use bindery_formats::annotations::{AnnotationKind, parse_koreader_lua};

    let lua = r#"return {
    ["doc_props"] = {
        ["title"] = "Caf\195\169 d'\xc3\xa9t\u{00e9}\999",
        ["authors"] = "Ren\195\169",
    },
    ["annotations"] = {
        [1] = {
            ["chapter"] = "Ch 3",
            ["datetime"] = "2026-04-03 10:00:00",
            ["page"] = 42,
            ["text"] = "Preview line with \195\169 and \xc3\xa9",
        },
        [2] = {
            ["chapter"] = "Prologue",
            ["datetime"] = "2026-04-03 10:05:00",
            ["pageno"] = 17,
        },
        [3] = {
            ["datetime"] = "2026-04-03 10:06:00",
            ["pageno"] = 23,
        },
        [4] = {
            ["datetime"] = "2026-04-03 10:07:00",
            ["page"] = 10,
            ["note"] = "Standalone note",
        },
    },
}"#;
    let anns = parse_koreader_lua(lua);
    assert_eq!(anns.len(), 4, "all 4 entries should be extracted: {anns:?}");
    assert_eq!(anns[0].book_title.as_deref(), Some("Café d'été"));
    assert_eq!(anns[0].book_author.as_deref(), Some("René"));

    assert_eq!(anns[0].kind, AnnotationKind::Bookmark);
    assert_eq!(anns[0].text, "Preview line with é and é");
    assert_eq!(anns[0].location, "Ch 3 (page:42)");

    assert_eq!(anns[1].kind, AnnotationKind::Bookmark);
    assert_eq!(anns[1].text, "Prologue");
    assert_eq!(anns[1].location, "Prologue (page:17)");

    assert_eq!(anns[2].kind, AnnotationKind::Bookmark);
    assert_eq!(anns[2].text, "page:23");
    assert_eq!(anns[2].location, "page:23");

    assert_eq!(anns[3].kind, AnnotationKind::Note);
    assert_eq!(anns[3].text, "");
    assert_eq!(anns[3].note, "Standalone note");
    assert_eq!(anns[3].location, "page:10");
}

#[test]
fn bounded_zip_decompression_rejects_oversized_fbz_and_odt_manifest() {
    let dir = tempfile::tempdir().unwrap();

    // 1. Oversized .fb2 inside .fbz (> 64 MiB uncompressed, highly compressed zeros).
    let fbz = dir.path().join("bomb.fbz");
    {
        let file = fs::File::create(&fbz).unwrap();
        let mut writer = ZipWriter::new(file);
        writer
            .start_file(
                "book.fb2",
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
            )
            .unwrap();
        let chunk = vec![b' '; 1024 * 1024];
        for _ in 0..65 {
            writer.write_all(&chunk).unwrap();
        }
        writer.finish().unwrap();
    }
    let fbz_err = bindery_formats::searchable_text(&fbz).unwrap_err();
    assert!(
        fbz_err.contains("size limit"),
        "expected size limit error for oversized FBZ, got: {fbz_err}"
    );

    // 2. Oversized META-INF/manifest.xml inside .odt (> 16 MiB uncompressed).
    let odt = dir.path().join("bomb.odt");
    {
        let file = fs::File::create(&odt).unwrap();
        let mut writer = ZipWriter::new(file);
        writer
            .start_file(
                "META-INF/manifest.xml",
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
            )
            .unwrap();
        let chunk = vec![b' '; 1024 * 1024];
        for _ in 0..17 {
            writer.write_all(&chunk).unwrap();
        }
        writer.finish().unwrap();
    }
    let odt_err = edit_metadata(
        &odt,
        &BTreeMap::from([("title".into(), "Nope".into())]),
        None,
    )
    .unwrap_err();
    assert!(
        odt_err.contains("size limit"),
        "expected size limit error for oversized ODT manifest, got: {odt_err}"
    );
}

#[test]
fn dual_mobi_kf8_cover_edit_preserves_kf8_first_image_index() {
    let dir = tempfile::tempdir().unwrap();
    let mobi_path = dir.path().join("dual.mobi");

    let build_mobi_header = |first_image_index: u32, exth_entries: &[(u32, Vec<u8>)]| -> Vec<u8> {
        let mut h = vec![0u8; 16 + 232];
        h[16..20].copy_from_slice(b"MOBI");
        h[20..24].copy_from_slice(&232u32.to_be_bytes()); // header length
        h[28..32].copy_from_slice(&65001u32.to_be_bytes()); // UTF-8
        h[108..112].copy_from_slice(&first_image_index.to_be_bytes());
        h[128..132].copy_from_slice(&0x40u32.to_be_bytes()); // EXTH flag
        let mut exth = Vec::new();
        exth.extend_from_slice(b"EXTH");
        exth.extend_from_slice(&0u32.to_be_bytes()); // len placeholder
        exth.extend_from_slice(&(exth_entries.len() as u32).to_be_bytes());
        for (code, data) in exth_entries {
            exth.extend_from_slice(&code.to_be_bytes());
            exth.extend_from_slice(&((data.len() + 8) as u32).to_be_bytes());
            exth.extend_from_slice(data);
        }
        while exth.len() % 4 != 0 {
            exth.push(0);
        }
        let exth_len = exth.len() as u32;
        exth[4..8].copy_from_slice(&exth_len.to_be_bytes());
        h.extend_from_slice(&exth);
        let title_pos = h.len() as u32;
        let title = b"Dual Book";
        h.extend_from_slice(title);
        h[84..88].copy_from_slice(&title_pos.to_be_bytes());
        h[88..92].copy_from_slice(&(title.len() as u32).to_be_bytes());
        h
    };

    let old_cover = jpeg_bytes(8, 8);
    let mut kf8_body_img = Vec::new();
    image::RgbImage::from_pixel(10, 10, image::Rgb([10, 200, 30]))
        .write_to(
            &mut Cursor::new(&mut kf8_body_img),
            image::ImageFormat::Jpeg,
        )
        .unwrap();
    let new_cover = png_bytes(16, 20);

    // Records:
    // 0: MOBI6 header (first_image_index = 2, EXTH 121 = 5 -> BOUNDARY at 4, KF8 at 5; EXTH 201 = 0)
    // 1: MOBI6 text
    // 2: MOBI6 cover
    // 3: MOBI6 body image
    // 4: BOUNDARY
    // 5: KF8 header (first_image_index = 7, EXTH 201 = 0)
    // 6: KF8 text
    // 7: KF8 cover
    // 8: KF8 body image
    // 9: EOF marker
    let mobi_hdr = build_mobi_header(
        2,
        &[
            (121, 5u32.to_be_bytes().to_vec()),
            (201, 0u32.to_be_bytes().to_vec()),
        ],
    );
    let kf8_hdr = build_mobi_header(7, &[(201, 0u32.to_be_bytes().to_vec())]);
    let records: Vec<Vec<u8>> = vec![
        mobi_hdr,
        b"MOBI6 text".to_vec(),
        old_cover.clone(),
        old_cover.clone(),
        b"BOUNDARY".to_vec(),
        kf8_hdr,
        b"KF8 text".to_vec(),
        old_cover,
        kf8_body_img.clone(),
        vec![0xe9, 0x8e, 0x0d, 0x0a],
    ];

    let mut pdb = vec![0u8; 78 + records.len() * 8];
    pdb[60..68].copy_from_slice(b"BOOKMOBI");
    pdb[76..78].copy_from_slice(&(records.len() as u16).to_be_bytes());
    let mut offset = pdb.len() as u32;
    for (i, rec) in records.iter().enumerate() {
        let entry_at = 78 + i * 8;
        pdb[entry_at..entry_at + 4].copy_from_slice(&offset.to_be_bytes());
        pdb[entry_at + 5..entry_at + 8].copy_from_slice(&((i as u32 + 1).to_be_bytes()[1..4]));
        offset += rec.len() as u32;
    }
    for rec in &records {
        pdb.extend_from_slice(rec);
    }
    fs::write(&mobi_path, &pdb).unwrap();

    edit_metadata(&mobi_path, &BTreeMap::new(), Some(Some(&new_cover))).unwrap();

    // Parse updated PDB directory and verify KF8 first_image_index & records.
    let updated = fs::read(&mobi_path).unwrap();
    let rec_count = u16::from_be_bytes([updated[76], updated[77]]) as usize;
    assert_eq!(rec_count, 10);
    let rec_slice = |idx: usize| -> &[u8] {
        let start =
            u32::from_be_bytes(updated[78 + idx * 8..82 + idx * 8].try_into().unwrap()) as usize;
        let end = if idx + 1 < rec_count {
            u32::from_be_bytes(
                updated[78 + (idx + 1) * 8..82 + (idx + 1) * 8]
                    .try_into()
                    .unwrap(),
            ) as usize
        } else {
            updated.len()
        };
        &updated[start..end]
    };
    let mobi_hdr_after = rec_slice(0);
    let kf8_hdr_after = rec_slice(5);
    let mobi_base_after = u32::from_be_bytes(mobi_hdr_after[108..112].try_into().unwrap());
    let kf8_base_after = u32::from_be_bytes(kf8_hdr_after[108..112].try_into().unwrap());
    assert_eq!(mobi_base_after, 2, "MOBI6 first_image_index changed");
    assert_eq!(
        kf8_base_after, 7,
        "KF8 first_image_index must NOT be lowered to MOBI6 slot 2"
    );
    assert_eq!(rec_slice(2), new_cover.as_slice(), "MOBI6 cover updated");
    assert_eq!(rec_slice(7), new_cover.as_slice(), "KF8 cover updated");
    assert_eq!(
        rec_slice(8),
        kf8_body_img.as_slice(),
        "KF8 kindle:embed body image preserved"
    );
}

#[test]
fn language_normalization_bibliographic_codes_case_and_regions() {
    use bindery_formats::languages;

    // 1. All 20 ISO 639-2/B bibliographic codes canonicalize to ISO 639-3/T.
    for (bib, term) in [
        ("fre", "fra"),
        ("ger", "deu"),
        ("dut", "nld"),
        ("chi", "zho"),
        ("cze", "ces"),
        ("gre", "ell"),
        ("rum", "ron"),
        ("slo", "slk"),
        ("per", "fas"),
        ("wel", "cym"),
        ("ice", "isl"),
        ("tib", "bod"),
        ("arm", "hye"),
        ("baq", "eus"),
        ("bur", "mya"),
        ("geo", "kat"),
        ("mac", "mkd"),
        ("mao", "mri"),
        ("may", "msa"),
        ("alb", "sqi"),
    ] {
        assert_eq!(
            languages::canonical(bib),
            Some(term),
            "bibliographic code {bib}"
        );
        assert_eq!(
            languages::canonical(&bib.to_uppercase()),
            Some(term),
            "uppercase bibliographic code {bib}"
        );
    }

    let dir = tempfile::tempdir().unwrap();

    // 2. OPF readback trims whitespace and normalizes case, names, and ISO 639-2/B codes.
    let opf_path = dir.path().join("langs.opf");
    fs::write(
        &opf_path,
        r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Langs</dc:title>
    <dc:identifier id="u">urn:uuid:l1</dc:identifier>
    <dc:language>  FRE-CA  </dc:language>
    <dc:language>ger</dc:language>
    <dc:language>english</dc:language>
  </metadata>
  <manifest/>
  <spine/>
</package>"#,
    )
    .unwrap();
    let opf_meta = read_metadata(&opf_path).unwrap();
    assert_eq!(opf_meta.languages, vec!["fra", "deu", "eng"]);

    // 3. Kindle locale (offset 92) and EXTH 524 normalize uppercase & region-tagged ISO 639-3/2B.
    let src_txt = dir.path().join("src.txt");
    fs::write(&src_txt, "Language test.\n").unwrap();
    let mobi = dir.path().join("lang.mobi");
    convert(&src_txt, &mobi).unwrap();

    for (input, expected_locale, expected_lang) in [
        ("eng-US", 0x0409u32, "eng"),
        ("ENG", 0x0009u32, "eng"),
        ("fre-CA", 0x0c0cu32, "fra"),
        ("ger-AT", 0x0c07u32, "deu"),
    ] {
        edit_metadata(
            &mobi,
            &BTreeMap::from([("languages".into(), input.into())]),
            None,
        )
        .unwrap();
        let raw = fs::read(&mobi).unwrap();
        let rec0_off = u32::from_be_bytes(raw[78..82].try_into().unwrap()) as usize;
        let locale_val = u32::from_be_bytes(raw[rec0_off + 92..rec0_off + 96].try_into().unwrap());
        assert_eq!(
            locale_val, expected_locale,
            "MOBI header locale for {input}"
        );
        assert_eq!(
            read_metadata(&mobi).unwrap().languages,
            vec![expected_lang],
            "MOBI readback language for {input}"
        );
    }

    // 4. DOCX dc:language normalizes uppercase & region-tagged ISO 639-3/2B codes.
    let docx = dir.path().join("lang.docx");
    convert(&src_txt, &docx).unwrap();
    for (input, expected_xml, expected_readback) in [
        ("ENG", "en", "eng"),
        ("eng-US", "en-US", "eng"),
        ("fre-CA", "fr-CA", "fra"),
    ] {
        edit_metadata(
            &docx,
            &BTreeMap::from([("languages".into(), input.into())]),
            None,
        )
        .unwrap();
        let core_xml = read_zip_string(&docx, "docProps/core.xml");
        assert!(
            core_xml.contains(&format!(">{expected_xml}<")),
            "expected {expected_xml} in core.xml for {input}: {core_xml}"
        );
        assert_eq!(
            read_metadata(&docx).unwrap().languages,
            vec![expected_readback],
            "DOCX readback language for {input}"
        );
    }
}

#[test]
fn epub3_series_only_odt_pubdate_trim_and_pdf_xmp_series_validation() {
    let dir = tempfile::tempdir().unwrap();

    // 1. EPUB 3 series-only edit carries over legacy calibre:series_index.
    let epub = dir.path().join("legacy_idx.epub");
    let opf = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="uid">urn:uuid:11111111-1111-1111-1111-111111111111</dc:identifier>
    <dc:title>Book</dc:title>
    <dc:language>en</dc:language>
    <meta property="dcterms:modified">2024-01-01T00:00:00Z</meta>
    <meta name="calibre:series" content="Old Saga"/>
    <meta name="calibre:series_index" content="3"/>
  </metadata>
  <manifest><item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="c1"/></spine>
</package>"#;
    write_zip(
        &epub,
        &[
            ("mimetype", b"application/epub+zip"),
            (
                "META-INF/container.xml",
                br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            ),
            ("content.opf", opf.as_bytes()),
            ("c1.xhtml", b"<html xmlns=\"http://www.w3.org/1999/xhtml\"><body/></html>"),
        ],
    );
    edit_metadata(
        &epub,
        &BTreeMap::from([("series".into(), "New Saga".into())]),
        None,
    )
    .unwrap();
    let m = read_metadata(&epub).unwrap();
    assert_eq!(m.series.as_deref(), Some("New Saga"));
    assert_eq!(m.series_index, Some(3.0));

    // 2. ODT pubdate with leading space is trimmed instead of erased.
    let odt = dir.path().join("space_pubdate.odt");
    let txt = dir.path().join("src.txt");
    fs::write(&txt, "Body").unwrap();
    convert(&txt, &odt).unwrap();
    edit_metadata(
        &odt,
        &BTreeMap::from([("pubdate".into(), " 2024-05-01T00:00:00Z ".into())]),
        None,
    )
    .unwrap();
    assert_eq!(
        read_metadata(&odt).unwrap().pubdate.as_deref(),
        Some("2024-05-01")
    );

    // 3. PDF XMP trims series & series_index and ignores non-finite values.
    let pdf = dir.path().join("xmp_trim.pdf");
    convert(&txt, &pdf).unwrap();
    edit_metadata(
        &pdf,
        &BTreeMap::from([
            ("series".into(), "  Cycle  ".into()),
            ("series_index".into(), " 3.5 ".into()),
        ]),
        None,
    )
    .unwrap();
    let pm = read_metadata(&pdf).unwrap();
    assert_eq!(pm.series.as_deref(), Some("Cycle"));
    assert_eq!(pm.series_index, Some(3.5));
    edit_metadata(
        &pdf,
        &BTreeMap::from([("series_index".into(), "NaN".into())]),
        None,
    )
    .unwrap();
    assert_eq!(read_metadata(&pdf).unwrap().series_index, Some(3.5));
    edit_metadata(
        &pdf,
        &BTreeMap::from([("series".into(), "   ".into())]),
        None,
    )
    .unwrap();
    assert_eq!(read_metadata(&pdf).unwrap().series, None);
}

#[test]
fn kfx_writer_preserves_alt_encoding_syncs_258_updates_sha1_and_transcodes_webp() {
    use bindery_formats::ebook_rs::kfx::ion::{IonValue, decode_stream, encode_stream};
    use sha1::{Digest, Sha1};

    let dir = tempfile::tempdir().unwrap();

    // 1. Verify kfxgen_payload_sha1 is updated and WebP cover is transcoded to JPEG.
    let txt = dir.path().join("source.txt");
    fs::write(&txt, "First chapter of KFX SHA1 parity test.").unwrap();
    let kfx = dir.path().join("sha1_webp.kfx");
    convert(&txt, &kfx).unwrap();

    let sha1_re = regex::Regex::new(
        r#"key\s*:\s*"kfxgen_payload_sha1"\s*,\s*value\s*:\s*"([0-9a-fA-F]{40})""#,
    )
    .unwrap();
    let raw_before = fs::read(&kfx).unwrap();
    let header_len_before = u32::from_le_bytes(raw_before[6..10].try_into().unwrap()) as usize;
    let header_before = String::from_utf8_lossy(&raw_before[..header_len_before]);
    let orig_sha1 = sha1_re
        .captures(&header_before)
        .expect("expected pre-edit kfxgen_payload_sha1 40-hex digest")[1]
        .to_ascii_lowercase();

    let mut webp = Vec::new();
    image::RgbaImage::from_pixel(16, 20, image::Rgba([40, 180, 90, 255]))
        .write_to(&mut Cursor::new(&mut webp), image::ImageFormat::WebP)
        .unwrap();

    edit_metadata(
        &kfx,
        &BTreeMap::from([
            ("title".into(), "WebP KFX".into()),
            ("authors".into(), "First Author & Second Author".into()),
            ("identifiers".into(), "asin:B0WEBP1234".into()),
        ]),
        Some(Some(&webp)),
    )
    .unwrap();

    let meta = read_metadata(&kfx).unwrap();
    assert_eq!(meta.title, "WebP KFX");
    assert_eq!(meta.authors, vec!["First Author", "Second Author"]);
    assert_eq!(meta.author_sort, None);
    assert_eq!(
        meta.identifiers.get("mobi-asin").map(String::as_str),
        Some("B0WEBP1234")
    );
    let cov = meta.cover.expect("transcoded JPEG cover");
    assert_eq!(
        image::guess_format(&cov).unwrap(),
        image::ImageFormat::Jpeg,
        "WebP cover must be transcoded to JPEG for Kindle compatibility"
    );

    // Check kfxgen_payload_sha1 trailer was recomputed to match the edited payload digest.
    let raw_after = fs::read(&kfx).unwrap();
    let header_len = u32::from_le_bytes(raw_after[6..10].try_into().unwrap()) as usize;
    let header_str = String::from_utf8_lossy(&raw_after[..header_len]);
    let expected_sha1 = format!("{:x}", Sha1::digest(&raw_after[header_len..]));
    assert_eq!(expected_sha1.len(), 40);
    assert_ne!(
        expected_sha1, orig_sha1,
        "expected kfxgen_payload_sha1 digest to change after edit"
    );
    let actual_sha1 = sha1_re
        .captures(&header_str)
        .expect("expected post-edit kfxgen_payload_sha1 40-hex digest")[1]
        .to_owned();
    assert_eq!(actual_sha1, expected_sha1);
    assert!(
        header_str.contains(&expected_sha1),
        "expected recomputed SHA-1 {expected_sha1} in header trailer"
    );

    // 2. Container with alt 492/493/494 encoding in 490 AND legacy 258 entity.
    let alt_kfx = dir.path().join("alt_492_and_258.kfx");
    let enty_hdr = b"ENTY\x01\x00\x0a\x00\x00\x00";
    let mut payload = Vec::new();
    let mut entries: Vec<(u32, u32, u64, u64)> = Vec::new();
    let mut push_entity = |eid: u32, tid: u32, body: &[u8]| {
        let off = payload.len() as u64;
        payload.extend_from_slice(enty_hdr);
        payload.extend_from_slice(body);
        entries.push((eid, tid, off, (enty_hdr.len() + body.len()) as u64));
    };

    let meta_490 = encode_stream(&[IonValue::Struct(vec![(
        491,
        IonValue::List(vec![
            IonValue::Struct(vec![
                (495, IonValue::String("kindle_audit_metadata".into())),
                (
                    492,
                    IonValue::List(vec![IonValue::Struct(vec![
                        (493, IonValue::String("file_creator".into())),
                        (494, IonValue::String("TEST".into())),
                    ])]),
                ),
            ]),
            IonValue::Struct(vec![
                (495, IonValue::String("kindle_title_metadata".into())),
                (
                    492,
                    IonValue::List(vec![
                        IonValue::Struct(vec![
                            (493, IonValue::String("title".into())),
                            (494, IonValue::String("Old Alt Title".into())),
                        ]),
                        IonValue::Struct(vec![
                            (493, IonValue::String("asset_id".into())),
                            (494, IonValue::String("KEEP-ASSET-ID".into())),
                        ]),
                    ]),
                ),
            ]),
        ]),
    )])]);
    let legacy_258 = encode_stream(&[IonValue::Struct(vec![
        (153, IonValue::String("Old Legacy Title".into())),
        (222, IonValue::String("Old Legacy Author".into())),
        (232, IonValue::String("Old Pub".into())),
        (10, IonValue::String("en".into())),
    ])]);
    push_entity(348, 490, &meta_490);
    push_entity(348, 258, &legacy_258);

    // Build as legacy offset-18 container (no container_info).
    let header_len = 18 + entries.len() * 24;
    let mut out = Vec::new();
    out.extend_from_slice(b"CONT");
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&(header_len as u32).to_le_bytes());
    out.extend_from_slice(&18u32.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    for (eid, tid, off, len) in entries {
        out.extend_from_slice(&eid.to_le_bytes());
        out.extend_from_slice(&tid.to_le_bytes());
        out.extend_from_slice(&off.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
    }
    out.extend_from_slice(&payload);
    fs::write(&alt_kfx, &out).unwrap();

    edit_metadata(
        &alt_kfx,
        &BTreeMap::from([
            ("title".into(), "New Alt Title".into()),
            ("authors".into(), "New Author".into()),
            ("publisher".into(), "New Pub".into()),
            ("languages".into(), "deu".into()),
        ]),
        None,
    )
    .unwrap();

    let alt_meta = read_metadata(&alt_kfx).unwrap();
    assert_eq!(alt_meta.title, "New Alt Title");
    assert_eq!(alt_meta.authors, vec!["New Author"]);
    assert_eq!(alt_meta.publisher.as_deref(), Some("New Pub"));
    assert_eq!(alt_meta.languages, vec!["deu"]);

    // Verify 490 kept 492/493/494 encoding, non-title group, and asset_id, AND 258 stayed in sync.
    let edited = fs::read(&alt_kfx).unwrap();
    let hdr_len = u32::from_le_bytes(edited[6..10].try_into().unwrap()) as usize;
    let mut saw_490 = false;
    let mut saw_258 = false;
    for i in 0..2 {
        let p = 18 + i * 24;
        let tid = u32::from_le_bytes(edited[p + 4..p + 8].try_into().unwrap());
        let off = u64::from_le_bytes(edited[p + 8..p + 16].try_into().unwrap()) as usize;
        let len = u64::from_le_bytes(edited[p + 16..p + 24].try_into().unwrap()) as usize;
        let raw_ent = &edited[hdr_len + off..hdr_len + off + len];
        let skip = u32::from_le_bytes(raw_ent[6..10].try_into().unwrap()) as usize;
        let vals = decode_stream(&raw_ent[skip..]).unwrap();
        if tid == 490 {
            saw_490 = true;
            let groups = vals[0].get_field(491).unwrap().as_list().unwrap();
            assert_eq!(groups.len(), 2);
            assert_eq!(
                groups[0].get_field(495).and_then(|v| v.as_str()),
                Some("kindle_audit_metadata")
            );
            let title_pairs = groups[1].get_field(492).unwrap().as_list().unwrap();
            assert!(
                title_pairs.iter().any(|p| {
                    p.get_field(493).and_then(|v| v.as_str()) == Some("asset_id")
                        && p.get_field(494).and_then(|v| v.as_str()) == Some("KEEP-ASSET-ID")
                }),
                "must preserve non-edited pair and 492/493/494 encoding"
            );
        } else if tid == 258 {
            saw_258 = true;
            assert_eq!(
                vals[0].get_field(153).and_then(|v| v.as_str()),
                Some("New Alt Title")
            );
            assert_eq!(
                vals[0].get_field(222).and_then(|v| v.as_str()),
                Some("New Author")
            );
            assert_eq!(
                vals[0].get_field(232).and_then(|v| v.as_str()),
                Some("New Pub")
            );
            assert_eq!(vals[0].get_field(10).and_then(|v| v.as_str()), Some("de"));
        }
    }
    assert!(saw_490 && saw_258);
}

#[test]
fn mobi_and_azw3_emit_one_exth_105_record_per_tag() {
    let dir = tempfile::tempdir().unwrap();
    let txt = dir.path().join("tags.txt");
    fs::write(&txt, "Chapter 1\n\nSome prose about space.").unwrap();

    for ext in ["mobi", "azw3"] {
        let path = dir.path().join(format!("tags.{ext}"));
        convert(&txt, &path).unwrap();
        edit_metadata(
            &path,
            &BTreeMap::from([("tags".into(), "Sci-Fi, Space Opera, Classics".into())]),
            None,
        )
        .unwrap();

        let meta = read_metadata(&path).unwrap();
        assert_eq!(
            meta.tags,
            vec!["Sci-Fi", "Space Opera", "Classics"],
            "{ext} tags roundtrip"
        );

        // Inspect record 0 EXTH block directly to confirm 3 distinct EXTH 105 records.
        let bytes = fs::read(&path).unwrap();
        let rec0_off = u32::from_be_bytes(bytes[78..82].try_into().unwrap()) as usize;
        let rec1_off = u32::from_be_bytes(bytes[86..90].try_into().unwrap()) as usize;
        let rec0 = &bytes[rec0_off..rec1_off];
        let mobi_len = u32::from_be_bytes(rec0[20..24].try_into().unwrap()) as usize;
        let exth_start = 16 + mobi_len;
        assert_eq!(&rec0[exth_start..exth_start + 4], b"EXTH");
        let count =
            u32::from_be_bytes(rec0[exth_start + 8..exth_start + 12].try_into().unwrap()) as usize;
        let mut p = exth_start + 12;
        let mut exth_105 = Vec::new();
        for _ in 0..count {
            let id = u32::from_be_bytes(rec0[p..p + 4].try_into().unwrap());
            let len = u32::from_be_bytes(rec0[p + 4..p + 8].try_into().unwrap()) as usize;
            if id == 105 {
                exth_105.push(String::from_utf8(rec0[p + 8..p + len].to_vec()).unwrap());
            }
            p += len;
        }
        assert_eq!(
            exth_105,
            vec!["Sci-Fi", "Space Opera", "Classics"],
            "{ext} must emit one EXTH 105 record per tag"
        );
    }
}

#[test]
fn epub2_user_metadata_preserves_is_multiple2_while_epub3_keeps_dict() {
    let dir = tempfile::tempdir().unwrap();
    let user_meta = r##"{
        "#shelf": {
            "datatype": "text",
            "name": "Shelf",
            "is_multiple": {"cache_to_list": "|", "ui_to_list": ",", "list_to_ui": ", "},
            "#value#": ["Sci-Fi", "Favorites"]
        },
        "#notes": {
            "datatype": "text",
            "name": "Notes",
            "is_multiple": {},
            "#value#": "Great read"
        }
    }"##;

    let epub2 = dir.path().join("um2_mult.epub");
    let opf2 = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>UM2 Mult</dc:title>
    <dc:identifier id="uid">urn:uuid:3333</dc:identifier>
  </metadata>
  <manifest/>
  <spine/>
</package>"#;
    write_zip(
        &epub2,
        &[
            ("META-INF/container.xml", CONTAINER_XML.as_bytes()),
            ("content.opf", opf2.as_bytes()),
        ],
    );
    edit_epub(
        &epub2,
        &BTreeMap::from([("user_metadata".into(), user_meta.into())]),
        None,
    )
    .unwrap();
    let opf2_after = read_zip_string(&epub2, "content.opf");
    let doc2 = bindery_formats::xml::Document::parse(&opf2_after).unwrap();
    let shelf_json: serde_json::Value = serde_json::from_str(
        doc2.descendants()
            .find(|n| n.attribute("name") == Some("calibre:user_metadata:#shelf"))
            .unwrap()
            .attribute("content")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(shelf_json["is_multiple"], "|");
    assert_eq!(shelf_json["is_multiple2"]["cache_to_list"], "|");
    assert_eq!(shelf_json["is_multiple2"]["ui_to_list"], ",");

    let notes_json: serde_json::Value = serde_json::from_str(
        doc2.descendants()
            .find(|n| n.attribute("name") == Some("calibre:user_metadata:#notes"))
            .unwrap()
            .attribute("content")
            .unwrap(),
    )
    .unwrap();
    assert!(notes_json["is_multiple"].is_null());
    assert_eq!(notes_json["is_multiple2"], serde_json::json!({}));

    // EPUB 3 keeps is_multiple as a dict without rewriting to is_multiple2.
    let epub3 = dir.path().join("um3_mult.epub");
    let opf3 = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>UM3 Mult</dc:title>
    <dc:identifier id="uid">urn:uuid:4444</dc:identifier>
  </metadata>
  <manifest/>
  <spine/>
</package>"#;
    write_zip(
        &epub3,
        &[
            ("META-INF/container.xml", CONTAINER_XML.as_bytes()),
            ("content.opf", opf3.as_bytes()),
        ],
    );
    edit_epub(
        &epub3,
        &BTreeMap::from([("user_metadata".into(), user_meta.into())]),
        None,
    )
    .unwrap();
    let opf3_after = read_zip_string(&epub3, "content.opf");
    let doc3 = bindery_formats::xml::Document::parse(&opf3_after).unwrap();
    let meta3_text = doc3
        .descendants()
        .find(|n| n.attribute("property") == Some("calibre:user_metadata"))
        .unwrap()
        .text()
        .unwrap();
    let um3_json: serde_json::Value = serde_json::from_str(meta3_text).unwrap();
    assert_eq!(um3_json["#shelf"]["is_multiple"]["cache_to_list"], "|");
    assert!(um3_json["#shelf"].get("is_multiple2").is_none());
}

#[test]
fn xml_metadata_writers_strip_invalid_xml10_control_chars() {
    let dir = tempfile::tempdir().unwrap();
    let src_txt = dir.path().join("src.txt");
    fs::write(&src_txt, "Hello world.\n").unwrap();
    let dirty_title = "Clean\0\x08\x0b\x0c\x1f\u{fffe}\u{ffff} Title";
    let dirty_comments = "Line1\x0cLine2\x07\t\nEnd";

    for ext in ["epub", "docx", "fb2", "odt", "pdf"] {
        let book = dir.path().join(format!("ctrl.{ext}"));
        convert(&src_txt, &book).unwrap();
        let fields = BTreeMap::from([
            ("title".into(), dirty_title.into()),
            ("comments".into(), dirty_comments.into()),
        ]);
        edit_metadata(&book, &fields, None).unwrap_or_else(|e| {
            panic!("{ext} failed to edit metadata with XML control chars: {e}")
        });
        let after = read_metadata(&book).unwrap();
        assert_eq!(after.title, "Clean Title", "{ext} title mismatch");
        assert!(
            after
                .comments
                .as_deref()
                .is_some_and(|c| c.contains("Line1Line2") && c.contains("End")),
            "{ext} comments mismatch: {:?}",
            after.comments
        );
    }
}

#[test]
fn kfx_multi_group_metadata_and_asin_clearing() {
    use bindery_formats::ebook_rs::kfx::ion::{IonValue, encode_stream};

    let dir = tempfile::tempdir().unwrap();
    let kfx_path = dir.path().join("multigroup.kfx");

    // Build a KFX v2 container where kindle_ebook_metadata precedes kindle_title_metadata
    // and holds stale ASIN, content_id, and cover_image entries.
    let img_bytes = jpeg_bytes(4, 4);
    let sym_table = encode_stream(&[IonValue::Annotated(
        vec![3],
        Box::new(IonValue::Struct(vec![
            (8, IonValue::Int(853)),
            (
                6,
                IonValue::List(vec![IonValue::Struct(vec![
                    (4, IonValue::String("YJ_symbols".into())),
                    (5, IonValue::Int(10)),
                    (8, IonValue::Int(842)),
                ])]),
            ),
            (
                7,
                IonValue::List(vec![
                    IonValue::String("e_cov".into()),
                    IonValue::String("rsrc_cov".into()),
                ]),
            ),
        ])),
    )]);
    let ent_164_body = encode_stream(&[IonValue::Struct(vec![
        (161, IonValue::Symbol(285)),
        (162, IonValue::String("image/jpeg".into())),
        (165, IonValue::String("rsrc_cov".into())),
        (175, IonValue::Symbol(852)),
    ])]);
    let ent_490_body = encode_stream(&[IonValue::Struct(vec![(
        491,
        IonValue::List(vec![
            IonValue::Struct(vec![
                (495, IonValue::String("kindle_ebook_metadata".into())),
                (
                    258,
                    IonValue::List(vec![
                        IonValue::Struct(vec![
                            (492, IonValue::String("ASIN".into())),
                            (307, IonValue::String("B00OLDASIN".into())),
                        ]),
                        IonValue::Struct(vec![
                            (492, IonValue::String("content_id".into())),
                            (307, IonValue::String("B00OLDASIN".into())),
                        ]),
                        IonValue::Struct(vec![
                            (492, IonValue::String("cover_image".into())),
                            (307, IonValue::String("e_cov".into())),
                        ]),
                    ]),
                ),
            ]),
            IonValue::Struct(vec![
                (495, IonValue::String("kindle_title_metadata".into())),
                (
                    258,
                    IonValue::List(vec![IonValue::Struct(vec![
                        (492, IonValue::String("title".into())),
                        (307, IonValue::String("Initial".into())),
                    ])]),
                ),
            ]),
        ]),
    )])]);

    let preamble = b"ENTY\x01\x00\x15\x00\x00\x00\xe0\x01\x00\xea\xd6\x03\x9a\x20\x03\x9b\x20";
    let mut e164 = preamble.to_vec();
    e164.extend_from_slice(&ent_164_body);
    let mut e417 = preamble.to_vec();
    e417.extend_from_slice(&img_bytes);
    let mut e490 = preamble.to_vec();
    e490.extend_from_slice(&ent_490_body);

    let entities: Vec<(u32, u32, &[u8])> =
        vec![(852, 164, &e164), (853, 417, &e417), (348, 490, &e490)];
    let idx_off = 18usize;
    let idx_len = entities.len() * 24;
    let sym_off = idx_off + idx_len;
    let info_off = sym_off + sym_table.len();
    let info_bytes = encode_stream(&[IonValue::Struct(vec![
        (413, IonValue::Int(idx_off as i64)),
        (414, IonValue::Int(idx_len as i64)),
        (415, IonValue::Int(sym_off as i64)),
        (416, IonValue::Int(sym_table.len() as i64)),
    ])]);
    let header_len = info_off + info_bytes.len();
    let mut buf = Vec::new();
    buf.extend_from_slice(b"CONT");
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&(header_len as u32).to_le_bytes());
    buf.extend_from_slice(&(info_off as u32).to_le_bytes());
    buf.extend_from_slice(&(info_bytes.len() as u32).to_le_bytes());
    let mut payload = Vec::new();
    for (eid, tid, raw) in &entities {
        let off = payload.len() as u64;
        payload.extend_from_slice(raw);
        buf.extend_from_slice(&eid.to_le_bytes());
        buf.extend_from_slice(&tid.to_le_bytes());
        buf.extend_from_slice(&off.to_le_bytes());
        buf.extend_from_slice(&(raw.len() as u64).to_le_bytes());
    }
    buf.extend_from_slice(&sym_table);
    buf.extend_from_slice(&info_bytes);
    buf.extend_from_slice(&payload);
    fs::write(&kfx_path, &buf).unwrap();

    let before = read_metadata(&kfx_path).unwrap();
    assert_eq!(
        before.identifiers.get("mobi-asin").map(String::as_str),
        Some("B00OLDASIN")
    );
    assert!(before.cover.is_some());

    // Update ASIN and remove cover: stale entries in kindle_ebook_metadata must not shadow edits.
    edit_metadata(
        &kfx_path,
        &BTreeMap::from([
            ("title".into(), "Updated".into()),
            ("identifiers".into(), "mobi-asin:B00NEWASIN".into()),
        ]),
        Some(None),
    )
    .unwrap();
    let mid = read_metadata(&kfx_path).unwrap();
    assert_eq!(mid.title, "Updated");
    assert_eq!(
        mid.identifiers.get("mobi-asin").map(String::as_str),
        Some("B00NEWASIN")
    );
    assert!(mid.cover.is_none());

    // Passing only isbn preserves existing ASIN (matching Kindle MOBI/AZW3 parity).
    edit_metadata(
        &kfx_path,
        &BTreeMap::from([("identifiers".into(), "isbn:9780140449136".into())]),
        None,
    )
    .unwrap();
    let kept = read_metadata(&kfx_path).unwrap();
    assert_eq!(
        kept.identifiers.get("mobi-asin").map(String::as_str),
        Some("B00NEWASIN")
    );

    // Clearing identifiers clears ASIN/content_id.
    edit_metadata(
        &kfx_path,
        &BTreeMap::from([("identifiers".into(), String::new())]),
        None,
    )
    .unwrap();
    let cleared = read_metadata(&kfx_path).unwrap();
    assert!(!cleared.identifiers.contains_key("mobi-asin"));
}

#[test]
fn kindle_explicit_asin_clear_vs_device_send_preserves_asin() {
    let dir = tempfile::tempdir().unwrap();
    let src_txt = dir.path().join("src.txt");
    fs::write(&src_txt, "Kindle ASIN test.\n").unwrap();
    let mobi = dir.path().join("asin.mobi");
    convert(&src_txt, &mobi).unwrap();

    edit_metadata(
        &mobi,
        &BTreeMap::from([(
            "identifiers".into(),
            "mobi-asin:B00KEEPME,isbn:9780140449136".into(),
        )]),
        None,
    )
    .unwrap();
    assert_eq!(
        read_metadata(&mobi)
            .unwrap()
            .identifiers
            .get("mobi-asin")
            .map(String::as_str),
        Some("B00KEEPME")
    );

    // Device send with isbn only preserves existing ASIN.
    edit_library_metadata(
        &mobi,
        BTreeMap::from([("identifiers".into(), "isbn:9780000000009".into())]),
        None,
        MetadataTarget::Device,
    )
    .unwrap();
    assert_eq!(
        read_metadata(&mobi)
            .unwrap()
            .identifiers
            .get("mobi-asin")
            .map(String::as_str),
        Some("B00KEEPME")
    );

    // Explicit empty mobi-asin clears EXTH 113/504.
    edit_metadata(
        &mobi,
        &BTreeMap::from([("identifiers".into(), "mobi-asin:".into())]),
        None,
    )
    .unwrap();
    assert!(
        !read_metadata(&mobi)
            .unwrap()
            .identifiers
            .contains_key("mobi-asin")
    );
}

#[test]
fn epub2_apply_file_as_empty_and_multinode_and_urn_no_doubling() {
    let dir = tempfile::tempdir().unwrap();
    let epub = dir.path().join("file_as_urn.epub");
    let opf = r##"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:title>Refinement Test</dc:title>
    <dc:creator id="a1">Ada Lovelace</dc:creator>
    <meta refines="#a1" property="file-as"/>
    <dc:identifier id="uid">urn:uuid:1111</dc:identifier>
    <dc:identifier id="isbn1">urn:isbn:1111111111</dc:identifier>
  </metadata>
  <manifest/>
  <spine/>
</package>"##;
    write_zip(
        &epub,
        &[
            ("META-INF/container.xml", CONTAINER_XML.as_bytes()),
            ("content.opf", opf.as_bytes()),
        ],
    );
    edit_epub(
        &epub,
        &BTreeMap::from([
            ("author_sort".into(), "Lovelace, Ada".into()),
            ("identifiers".into(), "isbn:urn:isbn:9780140449136".into()),
        ]),
        None,
    )
    .unwrap();
    let opf_after = read_zip_string(&epub, "content.opf");
    assert!(
        opf_after.contains(">Lovelace, Ada</meta>"),
        "self-closing file-as refinement should be populated: {opf_after}"
    );
    assert!(
        opf_after.contains(">urn:isbn:9780140449136</dc:identifier>"),
        "URN prefix must not be doubled: {opf_after}"
    );
    assert!(!opf_after.contains("urn:isbn:urn:isbn:"));

    // Now test multi-node refinement (text + comment + text).
    let epub_multi = dir.path().join("file_as_multi.epub");
    let opf_multi = r##"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:title>Multi Node</dc:title>
    <dc:creator id="a1">Ada Lovelace</dc:creator>
    <meta refines="#a1" property="file-as">Old<!-- c -->Sort</meta>
    <dc:identifier id="uid">urn:uuid:2222</dc:identifier>
  </metadata>
  <manifest/>
  <spine/>
</package>"##;
    write_zip(
        &epub_multi,
        &[
            ("META-INF/container.xml", CONTAINER_XML.as_bytes()),
            ("content.opf", opf_multi.as_bytes()),
        ],
    );
    edit_epub(
        &epub_multi,
        &BTreeMap::from([("author_sort".into(), "Lovelace, Ada".into())]),
        None,
    )
    .unwrap();
    let opf_multi_after = read_zip_string(&epub_multi, "content.opf");
    assert!(
        opf_multi_after.contains(">Lovelace, Ada</meta>"),
        "multi-node file-as refinement should be fully replaced: {opf_multi_after}"
    );
    assert!(!opf_multi_after.contains("Sort"));
}

#[test]
fn odt_oversized_meta_malformed_manifest_and_empty_edit_noop() {
    let dir = tempfile::tempdir().unwrap();

    // 1. Oversized (>16 MiB) meta.xml must return a size-limit error on read.
    let big_odt = dir.path().join("big.odt");
    {
        let f = fs::File::create(&big_odt).unwrap();
        let mut w = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        w.start_file("meta.xml", opts).unwrap();
        let prefix = b"<?xml version=\"1.0\"?><office:document-meta xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\"><office:meta>";
        w.write_all(prefix).unwrap();
        let spaces = vec![b' '; 1024 * 1024];
        for _ in 0..17 {
            w.write_all(&spaces).unwrap();
        }
        w.write_all(b"</office:meta></office:document-meta>")
            .unwrap();
        w.finish().unwrap();
    }
    let err = read_metadata(&big_odt).unwrap_err();
    assert!(err.contains("size limit"), "unexpected error: {err}");

    // 2. Malformed META-INF/manifest.xml without meta.xml must error instead of silently succeeding.
    let bad_manifest = dir.path().join("bad_manifest.odt");
    write_zip(
        &bad_manifest,
        &[("META-INF/manifest.xml", b"<manifest:manifest><broken")],
    );
    let err = edit_metadata(
        &bad_manifest,
        &BTreeMap::from([("title".into(), "Test".into())]),
        None,
    )
    .unwrap_err();
    assert!(
        err.contains("manifest.xml"),
        "expected manifest error, got: {err}"
    );

    // 3. Empty edit is a no-op (does not rewrite the archive), and non-empty edit preserves entries via by_index.
    let clean_odt = dir.path().join("noop.odt");
    write_zip(
        &clean_odt,
        &[
            ("mimetype", b"application/vnd.oasis.opendocument.text"),
            ("extra.txt", b"preserved"),
        ],
    );
    let orig_bytes = fs::read(&clean_odt).unwrap();
    edit_metadata(&clean_odt, &BTreeMap::new(), None).unwrap();
    assert_eq!(fs::read(&clean_odt).unwrap(), orig_bytes);

    edit_metadata(
        &clean_odt,
        &BTreeMap::from([("title".into(), "Updated Title".into())]),
        None,
    )
    .unwrap();
    assert_eq!(read_metadata(&clean_odt).unwrap().title, "Updated Title");
    assert_eq!(read_zip_string(&clean_odt, "extra.txt"), "preserved");
}

#[test]
fn kindle_clears_mobi_asin_on_empty_or_library_clear_and_preserves_otherwise() {
    let dir = tempfile::tempdir().unwrap();
    let src_txt = dir.path().join("src.txt");
    fs::write(&src_txt, "Kindle ASIN clearing test.\n").unwrap();
    let mobi = dir.path().join("asin_clear.mobi");
    convert(&src_txt, &mobi).unwrap();

    // Seed both isbn and mobi-asin.
    edit_metadata(
        &mobi,
        &BTreeMap::from([(
            "identifiers".into(),
            "mobi-asin:B00CLEARME,isbn:9780140449136".into(),
        )]),
        None,
    )
    .unwrap();
    let seeded = read_metadata(&mobi).unwrap();
    assert_eq!(
        seeded.identifiers.get("mobi-asin").map(String::as_str),
        Some("B00CLEARME")
    );
    assert_eq!(
        seeded.identifiers.get("isbn").map(String::as_str),
        Some("9780140449136")
    );

    // Unsupported-only library identifier clears isbn but preserves existing mobi-asin.
    edit_library_metadata(
        &mobi,
        BTreeMap::from([("identifiers".into(), "goodreads:999".into())]),
        None,
        MetadataTarget::Library,
    )
    .unwrap();
    let after_other = read_metadata(&mobi).unwrap();
    assert_eq!(
        after_other.identifiers.get("mobi-asin").map(String::as_str),
        Some("B00CLEARME")
    );
    assert!(!after_other.identifiers.contains_key("isbn"));

    // Explicit empty mobi-asin alongside isbn via edit_library_metadata(Library) sets isbn and clears mobi-asin.
    edit_library_metadata(
        &mobi,
        BTreeMap::from([("identifiers".into(), "isbn:9780000000011,mobi-asin:".into())]),
        None,
        MetadataTarget::Library,
    )
    .unwrap();
    let after_explicit = read_metadata(&mobi).unwrap();
    assert!(!after_explicit.identifiers.contains_key("mobi-asin"));
    assert_eq!(
        after_explicit.identifiers.get("isbn").map(String::as_str),
        Some("9780000000011")
    );

    // Re-seed mobi-asin, then clear all identifiers via edit_library_metadata(Library) with "".
    edit_metadata(
        &mobi,
        &BTreeMap::from([("identifiers".into(), "mobi-asin:B00CLEAR2".into())]),
        None,
    )
    .unwrap();
    assert_eq!(
        read_metadata(&mobi)
            .unwrap()
            .identifiers
            .get("mobi-asin")
            .map(String::as_str),
        Some("B00CLEAR2")
    );
    edit_library_metadata(
        &mobi,
        BTreeMap::from([("identifiers".into(), String::new())]),
        None,
        MetadataTarget::Library,
    )
    .unwrap();
    let after_empty_lib = read_metadata(&mobi).unwrap();
    assert!(!after_empty_lib.identifiers.contains_key("mobi-asin"));
    assert!(!after_empty_lib.identifiers.contains_key("isbn"));

    // Re-seed mobi-asin, then clear via direct edit_metadata with "".
    edit_metadata(
        &mobi,
        &BTreeMap::from([("identifiers".into(), "mobi-asin:B00CLEAR3".into())]),
        None,
    )
    .unwrap();
    edit_metadata(
        &mobi,
        &BTreeMap::from([("identifiers".into(), String::new())]),
        None,
    )
    .unwrap();
    assert!(
        !read_metadata(&mobi)
            .unwrap()
            .identifiers
            .contains_key("mobi-asin")
    );
}

#[test]
fn pdf_xmp_clears_whitespace_only_calibre_fields() {
    let dir = tempfile::tempdir().unwrap();
    let src_txt = dir.path().join("src.txt");
    fs::write(&src_txt, "PDF XMP whitespace test.\n").unwrap();
    let pdf = dir.path().join("xmp_ws.pdf");
    convert(&src_txt, &pdf).unwrap();

    edit_metadata(
        &pdf,
        &BTreeMap::from([
            ("rating".into(), "8".into()),
            ("title_sort".into(), "Sort, Title".into()),
            ("author_sort".into(), "Sort, Author".into()),
        ]),
        None,
    )
    .unwrap();
    let before = read_metadata(&pdf).unwrap();
    assert_eq!(before.rating, Some(8.0));
    assert_eq!(before.title_sort.as_deref(), Some("Sort, Title"));
    assert_eq!(before.author_sort.as_deref(), Some("Sort, Author"));

    // Whitespace-only values must clear the elements rather than writing blank tags.
    edit_metadata(
        &pdf,
        &BTreeMap::from([
            ("rating".into(), "   ".into()),
            ("title_sort".into(), " \t ".into()),
            ("author_sort".into(), "   ".into()),
        ]),
        None,
    )
    .unwrap();
    let after = read_metadata(&pdf).unwrap();
    assert_eq!(after.rating, None);
    assert_eq!(after.title_sort, None);
    assert_eq!(after.author_sort, None);

    // Verify no blank <calibre:rating>, <calibre:title_sort>, or <calibre:author_sort> tags remain in XMP.
    let raw_pdf = fs::read(&pdf).unwrap();
    let doc = lopdf::Document::load_mem(&raw_pdf).unwrap();
    let meta_ref = doc.catalog().unwrap().get(b"Metadata").unwrap();
    let xmp_bytes = doc
        .dereference(meta_ref)
        .unwrap()
        .1
        .as_stream()
        .unwrap()
        .get_plain_content()
        .unwrap();
    let xmp_str = String::from_utf8_lossy(&xmp_bytes);
    assert!(!xmp_str.contains("calibre:rating"), "xmp: {xmp_str}");
    assert!(!xmp_str.contains("calibre:title_sort"), "xmp: {xmp_str}");
    assert!(!xmp_str.contains("calibre:author_sort"), "xmp: {xmp_str}");
}

#[test]
fn oeb_export_keeps_source_and_unrelated_directories_intact() {
    let dir = tempfile::tempdir().unwrap();
    let dst = dir.path().join("library.oeb");
    fs::create_dir(&dst).unwrap();
    let sentinel = dst.join("metadata.db");
    fs::write(&sentinel, b"keep this").unwrap();
    let source = dir.path().join("outside.txt");
    fs::write(&source, "First paragraph.\n").unwrap();
    let result = convert(&source, &dst);
    assert!(sentinel.is_file(), "conversion deleted the library");
    assert!(result.is_err());

    let existing = dir.path().join("book.oeb");
    convert(&source, &existing).unwrap();
    let inside = existing.join("source.txt");
    fs::copy(&source, &inside).unwrap();
    let result = bindery_formats::convert_with_options(&inside, &existing, &Default::default());
    assert!(inside.is_file(), "conversion deleted its own input");
    assert!(result.is_err());

    // A previous export may now contain the reader's own files.
    let result = convert(&source, &existing);
    assert_eq!(fs::read(&inside).unwrap(), fs::read(&source).unwrap());
    assert!(result.is_err());
}

#[test]
fn kindle_import_preserves_inverted_names_as_sort_keys() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("source.txt");
    fs::write(&src, "An author test.").unwrap();
    let mut multi_by_ext = BTreeMap::new();
    for ext in ["mobi", "azw3", "kfx"] {
        let dst = dir.path().join(format!("book.{ext}"));
        convert(&src, &dst).unwrap();

        // Normal (non-inverted) authors must leave author_sort unset.
        edit_metadata(
            &dst,
            &BTreeMap::from([("authors".into(), "Ada Lovelace & Grace Hopper".into())]),
            None,
        )
        .unwrap();
        let normal = read_metadata(&dst).unwrap();
        assert_eq!(
            normal.authors,
            vec!["Ada Lovelace", "Grace Hopper"],
            "{ext}"
        );
        assert_eq!(normal.author_sort, None, "{ext}");

        // Single inverted + non-inverted co-author.
        edit_metadata(
            &dst,
            &BTreeMap::from([("authors".into(), "Doe, Jane & Noël".into())]),
            None,
        )
        .unwrap();
        let m = read_metadata(&dst).unwrap();
        assert_eq!(m.author_sort.as_deref(), Some("Doe, Jane"), "{ext}");
        assert_eq!(m.authors[1], "Noël", "{ext}");

        // Non-inverted first + inverted second author.
        edit_metadata(
            &dst,
            &BTreeMap::from([("authors".into(), "Noël & Doe, Jane".into())]),
            None,
        )
        .unwrap();
        let second_inv = read_metadata(&dst).unwrap();
        assert_eq!(second_inv.authors[0], "Noël", "{ext}");
        assert_eq!(
            second_inv.author_sort.as_deref(),
            Some("Doe, Jane"),
            "{ext}"
        );

        // Multiple inverted authors join all sort keys with " & ".
        edit_metadata(
            &dst,
            &BTreeMap::from([("authors".into(), "Doe, Jane & Smith, John".into())]),
            None,
        )
        .unwrap();
        let multi = read_metadata(&dst).unwrap();
        assert_eq!(
            multi.author_sort.as_deref(),
            Some("Doe, Jane & Smith, John"),
            "{ext}"
        );
        assert_eq!(multi.authors.len(), 2, "{ext}");
        multi_by_ext.insert(ext, (multi.authors, multi.author_sort));
    }
    assert_eq!(multi_by_ext["kfx"], multi_by_ext["mobi"]);
    assert_eq!(multi_by_ext["azw3"], multi_by_ext["mobi"]);
}

#[test]
fn kfx_device_send_preserves_asin_and_embedded_fields_when_library_values_empty() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src.txt");
    fs::write(&src, "KFX device send test.").unwrap();
    let kfx = dir.path().join("book.kfx");
    convert(&src, &kfx).unwrap();

    edit_metadata(
        &kfx,
        &BTreeMap::from([
            ("title".into(), "Original KFX".into()),
            ("publisher".into(), "Embedded Press".into()),
            ("comments".into(), "Embedded blurb".into()),
            ("identifiers".into(), "mobi-asin:B0DEVKEEP1".into()),
        ]),
        None,
    )
    .unwrap();

    edit_library_metadata(
        &kfx,
        BTreeMap::from([
            ("title".into(), "Updated On Send".into()),
            ("publisher".into(), String::new()),
            ("comments".into(), "   ".into()),
            ("identifiers".into(), String::new()),
        ]),
        None,
        MetadataTarget::Device,
    )
    .unwrap();

    let after = read_metadata(&kfx).unwrap();
    assert_eq!(after.title, "Updated On Send");
    assert_eq!(after.publisher.as_deref(), Some("Embedded Press"));
    assert_eq!(after.comments.as_deref(), Some("Embedded blurb"));
    assert_eq!(
        after.identifiers.get("mobi-asin").map(String::as_str),
        Some("B0DEVKEEP1")
    );
    assert_eq!(
        bindery_formats::kfx_metadata::cover_key(&kfx)
            .map(|(id, _)| id)
            .as_deref(),
        Some("B0DEVKEEP1")
    );
}

#[test]
fn epub_xml_id_comment_nodes_and_tab_prefix_and_docx_odt_pdf_rtf_fb2_edge_cases() {
    let dir = tempfile::tempdir().unwrap();

    // 1. EPUB 3: xml:id on <dc:title> is not overwritten by title_sort id allocation;
    //    comment-split <dc:identifier> and <dc:creator> are read/updated cleanly;
    //    tab-separated prefix="marc:\t..." is stripped on author edit.
    let epub = dir.path().join("edge3.epub");
    let opf = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid" prefix="marc:	http://id.loc.gov/vocabulary/">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title xml:id="x1">The Lantern</dc:title>
    <dc:creator><!-- lead -->Ada Lovelace</dc:creator>
    <dc:identifier id="uid">urn:uuid:1234</dc:identifier>
    <dc:identifier><!-- isbn -->urn:isbn:1111111111</dc:identifier>
  </metadata>
  <manifest/>
  <spine/>
</package>"#;
    write_zip(
        &epub,
        &[
            ("META-INF/container.xml", CONTAINER_XML.as_bytes()),
            ("content.opf", opf.as_bytes()),
        ],
    );
    assert_eq!(read_metadata(&epub).unwrap().authors, vec!["Ada Lovelace"]);
    edit_epub(
        &epub,
        &BTreeMap::from([
            ("title_sort".into(), "Lantern, The".into()),
            ("authors".into(), "Grace Hopper".into()),
            ("identifiers".into(), "isbn:9780140449136".into()),
        ]),
        None,
    )
    .unwrap();
    let opf_after = read_zip_string(&epub, "content.opf");
    assert!(opf_after.contains(r#"xml:id="x1""#), "{opf_after}");
    assert!(!opf_after.contains("marc:\t"), "{opf_after}");
    let epub_meta = read_metadata(&epub).unwrap();
    assert_eq!(epub_meta.title_sort.as_deref(), Some("Lantern, The"));
    assert_eq!(epub_meta.authors, vec!["Grace Hopper"]);
    assert_eq!(
        epub_meta.identifiers.get("isbn").map(String::as_str),
        Some("9780140449136")
    );

    // 2. DOCX: <!DOCTYPE>, whitespace-only <Company>, comment-split <dc:title>, leading-comma languages.
    let docx = dir.path().join("edge.docx");
    let rels = r#"<?xml version="1.0"?><!DOCTYPE Relationships><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="r1" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/><Relationship Id="r2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties" Target="docProps/app.xml"/></Relationships>"#;
    let types = r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#;
    let core = r#"<?xml version="1.0"?><!DOCTYPE coreProperties><cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Split<!-- c --> Title</dc:title></cp:coreProperties>"#;
    let app = r#"<?xml version="1.0"?><Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties"><Company>   </Company></Properties>"#;
    write_zip(
        &docx,
        &[
            ("_rels/.rels", rels.as_bytes()),
            ("[Content_Types].xml", types.as_bytes()),
            ("docProps/core.xml", core.as_bytes()),
            ("docProps/app.xml", app.as_bytes()),
        ],
    );
    let docx_meta = read_metadata(&docx).unwrap();
    assert_eq!(docx_meta.title, "Split Title");
    assert_eq!(docx_meta.publisher, None);
    edit_metadata(
        &docx,
        &BTreeMap::from([("languages".into(), ", fra".into())]),
        None,
    )
    .unwrap();
    assert_eq!(read_metadata(&docx).unwrap().languages, vec!["fra"]);

    // 3. ODT: preserves newlines in comments, ignores out-of-range rating > 10, reads comment-split title.
    let odt = dir.path().join("edge.odt");
    let odt_meta_xml = r#"<?xml version="1.0" encoding="utf-8"?>
<office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0" xmlns:dc="http://purl.org/dc/elements/1.1/" office:version="1.3">
  <office:meta><dc:title>ODT<!-- c --> Book</dc:title></office:meta>
</office:document-meta>"#;
    write_zip(&odt, &[("meta.xml", odt_meta_xml.as_bytes())]);
    assert_eq!(read_metadata(&odt).unwrap().title, "ODT Book");
    edit_metadata(
        &odt,
        &BTreeMap::from([
            ("comments".into(), "Line 1\nLine 2".into()),
            ("rating".into(), "15".into()),
        ]),
        None,
    )
    .unwrap();
    let odt_after = read_metadata(&odt).unwrap();
    assert_eq!(odt_after.comments.as_deref(), Some("Line 1\nLine 2"));
    assert_eq!(odt_after.rating, None);
    assert!(!read_zip_string(&odt, "meta.xml").contains("opf.rating"));

    // 4. PDF: separator-only tags/authors clear Info keys; non-finite/out-of-range rating ignored;
    //    nested <rdf:Description> inside unrelated XMP is not pruned.
    let pdf = dir.path().join("edge.pdf");
    let mut doc = lopdf::Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
    });
    doc.objects.insert(
        pages_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }),
    );
    let xmp_nested = br#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?><x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:ext="urn:example:ext"><rdf:Description rdf:about=""><ext:wrap><rdf:Description rdf:about=""/></ext:wrap></rdf:Description></rdf:RDF></x:xmpmeta><?xpacket end="w"?>"#;
    let meta_id = doc.add_object(lopdf::Stream::new(
        dictionary! { "Type" => "Metadata", "Subtype" => "XML" },
        xmp_nested.to_vec(),
    ));
    let info_id = doc.add_object(dictionary! {
        "Author" => lopdf::Object::string_literal("Old Author"),
        "Keywords" => lopdf::Object::string_literal("OldTag"),
    });
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
        "Metadata" => meta_id,
    });
    doc.trailer.set("Root", catalog_id);
    doc.trailer.set("Info", info_id);
    doc.save(&pdf).unwrap();
    edit_metadata(
        &pdf,
        &BTreeMap::from([
            ("authors".into(), " & ".into()),
            ("tags".into(), ", , ".into()),
            ("rating".into(), "NaN".into()),
        ]),
        None,
    )
    .unwrap();
    let pdf_doc = lopdf::Document::load(&pdf).unwrap();
    let info_ref = pdf_doc.trailer.get(b"Info").unwrap();
    let info_dict = pdf_doc.dereference(info_ref).unwrap().1.as_dict().unwrap();
    assert!(!info_dict.has(b"Author"));
    assert!(!info_dict.has(b"Keywords"));
    let xmp_ref = pdf_doc.catalog().unwrap().get(b"Metadata").unwrap();
    let xmp_plain = pdf_doc
        .dereference(xmp_ref)
        .unwrap()
        .1
        .as_stream()
        .unwrap()
        .get_plain_content()
        .unwrap();
    let xmp_text = String::from_utf8_lossy(&xmp_plain);
    assert!(!xmp_text.contains("calibre:rating"), "{xmp_text}");
    assert!(
        xmp_text.contains("<ext:wrap><rdf:Description"),
        "{xmp_text}"
    );

    // 5. RTF: 7-digit Unicode scalar value (\u1048576? = U+100000).
    let rtf = dir.path().join("scalar7.rtf");
    fs::write(&rtf, br"{\rtf1\ansi{\info{\title A\u1048576?B}}Body}").unwrap();
    assert_eq!(read_metadata(&rtf).unwrap().title, "A\u{100000}B");

    // 6. FB2: empty <sequence name=""/> reads as None.
    let fb2 = dir.path().join("empty_seq.fb2");
    fs::write(
        &fb2,
        r#"<?xml version="1.0" encoding="utf-8"?><FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0"><description><title-info><book-title>Seq</book-title><sequence name="   "/></title-info></description><body><section><p>x</p></section></body></FictionBook>"#,
    )
    .unwrap();
    assert_eq!(read_metadata(&fb2).unwrap().series, None);

    // 7. Kindle: unknown language preserves offset 92 locale; empty edit is no-op;
    //    PDB empty edit is no-op.
    let txt = dir.path().join("src.txt");
    fs::write(&txt, "Body text.").unwrap();
    let mobi = dir.path().join("locale_keep.mobi");
    convert(&txt, &mobi).unwrap();
    edit_metadata(
        &mobi,
        &BTreeMap::from([("languages".into(), "fra".into())]),
        None,
    )
    .unwrap();
    edit_metadata(
        &mobi,
        &BTreeMap::from([("languages".into(), "not_a_real_lang".into())]),
        None,
    )
    .unwrap();
    let mobi_raw = fs::read(&mobi).unwrap();
    let rec0_off = u32::from_be_bytes(mobi_raw[78..82].try_into().unwrap()) as usize;
    let loc = u32::from_be_bytes(mobi_raw[rec0_off + 92..rec0_off + 96].try_into().unwrap());
    assert_eq!(loc, 12, "French locale 12 must not be clobbered to 0");
    edit_metadata(&mobi, &BTreeMap::new(), None).unwrap();
    assert_eq!(fs::read(&mobi).unwrap(), mobi_raw);

    let pdb = dir.path().join("noop.pdb");
    convert(&txt, &pdb).unwrap();
    let pdb_raw = fs::read(&pdb).unwrap();
    edit_metadata(&pdb, &BTreeMap::new(), None).unwrap();
    assert_eq!(fs::read(&pdb).unwrap(), pdb_raw);

    // 8. languages::for_opf handles @ modifier (e.g. en_US@euro).
    assert_eq!(
        bindery_formats::languages::for_opf(std::iter::empty(), "en_US@euro"),
        vec!["en-US"]
    );
}

#[test]
fn kindle_short_encrypted_header_dual_thumbs_and_cover_removal_edge_cases() {
    let dir = tempfile::tempdir().unwrap();

    let build_mobi_header = |mobi_len: u32,
                             encryption: u16,
                             first_image_index: u32,
                             exth_entries: &[(u32, Vec<u8>)]|
     -> Vec<u8> {
        let mut h = vec![0u8; 16 + mobi_len as usize];
        h[12..14].copy_from_slice(&encryption.to_be_bytes());
        h[16..20].copy_from_slice(b"MOBI");
        h[20..24].copy_from_slice(&mobi_len.to_be_bytes());
        h[28..32].copy_from_slice(&65001u32.to_be_bytes());
        h[108..112].copy_from_slice(&first_image_index.to_be_bytes());
        h[128..132].copy_from_slice(&0x40u32.to_be_bytes());
        let mut exth = Vec::new();
        exth.extend_from_slice(b"EXTH");
        exth.extend_from_slice(&0u32.to_be_bytes());
        exth.extend_from_slice(&(exth_entries.len() as u32).to_be_bytes());
        for (code, data) in exth_entries {
            exth.extend_from_slice(&code.to_be_bytes());
            exth.extend_from_slice(&((data.len() + 8) as u32).to_be_bytes());
            exth.extend_from_slice(data);
        }
        while !exth.len().is_multiple_of(4) {
            exth.push(0);
        }
        let exth_len = exth.len() as u32;
        exth[4..8].copy_from_slice(&exth_len.to_be_bytes());
        h.extend_from_slice(&exth);
        let title_pos = h.len() as u32;
        let title = b"Kindle Edge";
        h.extend_from_slice(title);
        h[84..88].copy_from_slice(&title_pos.to_be_bytes());
        h[88..92].copy_from_slice(&(title.len() as u32).to_be_bytes());
        h
    };

    let build_pdb = |records: &[Vec<u8>]| -> Vec<u8> {
        let mut pdb = vec![0u8; 78 + records.len() * 8];
        pdb[60..68].copy_from_slice(b"BOOKMOBI");
        pdb[76..78].copy_from_slice(&(records.len() as u16).to_be_bytes());
        let mut offset = pdb.len() as u32;
        for (i, rec) in records.iter().enumerate() {
            let entry_at = 78 + i * 8;
            pdb[entry_at..entry_at + 4].copy_from_slice(&offset.to_be_bytes());
            pdb[entry_at + 5..entry_at + 8].copy_from_slice(&((i as u32 + 1).to_be_bytes()[1..4]));
            offset += rec.len() as u32;
        }
        for rec in records {
            pdb.extend_from_slice(rec);
        }
        pdb
    };

    let rec_slice = |pdb: &[u8], idx: usize| -> Vec<u8> {
        let rec_count = u16::from_be_bytes([pdb[76], pdb[77]]) as usize;
        let start =
            u32::from_be_bytes(pdb[78 + idx * 8..82 + idx * 8].try_into().unwrap()) as usize;
        let end = if idx + 1 < rec_count {
            u32::from_be_bytes(
                pdb[78 + (idx + 1) * 8..82 + (idx + 1) * 8]
                    .try_into()
                    .unwrap(),
            ) as usize
        } else {
            pdb.len()
        };
        pdb[start..end].to_vec()
    };

    // 1. Encrypted MOBI with short header (start = 148 < 0xb0) must be rejected without
    //    reading EXTH bytes at 0xa8..0xb0 as DRM table metadata.
    let short_enc_hdr = build_mobi_header(
        132,
        2,
        u32::MAX,
        &[
            (201, 0u32.to_be_bytes().to_vec()),
            (0, 0u32.to_be_bytes().to_vec()),
        ],
    );
    assert!(short_enc_hdr.len() >= 0xb0);
    let short_enc_pdb = build_pdb(&[short_enc_hdr, b"body".to_vec()]);
    let short_enc_path = dir.path().join("short_encrypted.mobi");
    fs::write(&short_enc_path, &short_enc_pdb).unwrap();
    assert!(
        edit_metadata(
            &short_enc_path,
            &BTreeMap::from([("title".into(), "Updated".into())]),
            None,
        )
        .is_err()
    );
    assert_eq!(fs::read(&short_enc_path).unwrap(), short_enc_pdb);

    // 2. Dual MOBI6+KF8 cover write updates KF8 EXTH 202 thumbnail even when h_base <= slot.
    let old_cover = jpeg_bytes(8, 8);
    let old_mobi_thumb = jpeg_bytes(4, 4);
    let old_kf8_thumb = jpeg_bytes(6, 6);
    let new_cover = png_bytes(16, 20);
    let dual_thumb_pdb = build_pdb(&[
        build_mobi_header(
            232,
            0,
            2,
            &[
                (121, 6u32.to_be_bytes().to_vec()),
                (201, 0u32.to_be_bytes().to_vec()),
                (202, 1u32.to_be_bytes().to_vec()),
            ],
        ),
        b"MOBI6 text".to_vec(),
        old_cover.clone(),
        old_mobi_thumb.clone(),
        old_kf8_thumb.clone(),
        b"BOUNDARY".to_vec(),
        build_mobi_header(
            232,
            0,
            2,
            &[
                (201, 0u32.to_be_bytes().to_vec()),
                (202, 2u32.to_be_bytes().to_vec()),
            ],
        ),
        b"KF8 text".to_vec(),
        vec![0xe9, 0x8e, 0x0d, 0x0a],
    ]);
    let dual_thumb_path = dir.path().join("dual_thumbs.mobi");
    fs::write(&dual_thumb_path, &dual_thumb_pdb).unwrap();
    edit_metadata(&dual_thumb_path, &BTreeMap::new(), Some(Some(&new_cover))).unwrap();
    let updated_dual = fs::read(&dual_thumb_path).unwrap();
    assert_eq!(rec_slice(&updated_dual, 2), new_cover);
    let new_mobi_thumb = rec_slice(&updated_dual, 3);
    let new_kf8_thumb = rec_slice(&updated_dual, 4);
    assert_ne!(new_mobi_thumb, old_mobi_thumb, "MOBI6 thumb must update");
    assert_ne!(new_kf8_thumb, old_kf8_thumb, "KF8 thumb must update");
    assert_eq!(
        image::guess_format(&new_mobi_thumb).unwrap(),
        image::ImageFormat::Jpeg
    );
    assert_eq!(
        image::guess_format(&new_kf8_thumb).unwrap(),
        image::ImageFormat::Jpeg
    );

    // 3. EOF-less imageless MOBI book allows adding and removing a terminal cover
    //    (image_base + 2 == db.offsets.len()).
    let no_eof_pdb = build_pdb(&[
        build_mobi_header(232, 0, u32::MAX, &[]),
        b"body".to_vec(),
        b"FLIS\0\0\0\x08".to_vec(),
    ]);
    let no_eof_path = dir.path().join("no_eof.mobi");
    fs::write(&no_eof_path, &no_eof_pdb).unwrap();
    edit_metadata(&no_eof_path, &BTreeMap::new(), Some(Some(&new_cover))).unwrap();
    assert_eq!(
        read_metadata(&no_eof_path).unwrap().cover.as_deref(),
        Some(new_cover.as_slice())
    );
    edit_metadata(&no_eof_path, &BTreeMap::new(), Some(None)).unwrap();
    assert!(read_metadata(&no_eof_path).unwrap().cover.is_none());

    // 4. Dual MOBI6+KF8 with KF8-only images must reject cover removal (checking all headers).
    let kf8_only_pdb = build_pdb(&[
        build_mobi_header(232, 0, u32::MAX, &[(121, 3u32.to_be_bytes().to_vec())]),
        b"MOBI6 text".to_vec(),
        b"BOUNDARY".to_vec(),
        build_mobi_header(232, 0, 4, &[(201, 0u32.to_be_bytes().to_vec())]),
        old_cover,
        vec![0xe9, 0x8e, 0x0d, 0x0a],
    ]);
    let kf8_only_path = dir.path().join("kf8_only_img.mobi");
    fs::write(&kf8_only_path, &kf8_only_pdb).unwrap();
    assert!(edit_metadata(&kf8_only_path, &BTreeMap::new(), Some(None)).is_err());
    assert_eq!(fs::read(&kf8_only_path).unwrap(), kf8_only_pdb);
}

#[test]
fn epub2_empty_role_and_event_attributes_read_and_edit_without_duplicating() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("blank_role_event.epub");
    let container = br#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#;
    let opf = br#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:identifier id="uid">urn:uuid:11111111-2222-3333-4444-555555555555</dc:identifier>
    <dc:title>Book</dc:title>
    <dc:creator opf:role="">Ada Lovelace</dc:creator>
    <dc:creator opf:role="   ">Grace Hopper</dc:creator>
    <dc:creator opf:role="edt">Editor Person</dc:creator>
    <dc:date opf:event="modification">2025-01-01</dc:date>
    <dc:date opf:event="">2024-06-15</dc:date>
  </metadata>
  <manifest><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="c1"/></spine>
</package>"#;
    write_zip(
        &path,
        &[
            ("META-INF/container.xml", container),
            ("content.opf", opf),
            (
                "ch1.xhtml",
                b"<html xmlns=\"http://www.w3.org/1999/xhtml\"><body><p>Hi</p></body></html>",
            ),
        ],
    );

    let before = read_metadata(&path).unwrap();
    assert_eq!(before.authors, vec!["Ada Lovelace", "Grace Hopper"]);
    assert_eq!(before.pubdate.as_deref(), Some("2024-06-15"));

    edit_epub(
        &path,
        &BTreeMap::from([
            ("authors".into(), "Margaret Hamilton".into()),
            ("pubdate".into(), "2026-03-01".into()),
        ]),
        None,
    )
    .unwrap();
    let after = read_metadata(&path).unwrap();
    assert_eq!(after.authors, vec!["Margaret Hamilton"]);
    assert_eq!(after.pubdate.as_deref(), Some("2026-03-01"));

    let updated_opf = read_zip_string(&path, "content.opf");
    assert!(!updated_opf.contains("Ada Lovelace"));
    assert!(!updated_opf.contains("Grace Hopper"));
    assert!(updated_opf.contains("Editor Person"));
    assert!(updated_opf.contains("2025-01-01"));
    assert!(!updated_opf.contains("2024-06-15"));
}
