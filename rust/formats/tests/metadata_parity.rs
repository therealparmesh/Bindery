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
    assert!(updated.contains("<opf:item id=\"rune-cover\""));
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
    assert!(
        updated_manifest.contains(r#"<file-entry full-path="meta.xml" media-type="text/xml"/>"#),
        "{updated_manifest}"
    );
    assert!(
        mdoc.descendants()
            .any(|n| n.tag_name().name() == "file-entry"
                && n.attribute("full-path") == Some("meta.xml")),
        "{updated_manifest}"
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
    use bindery_formats::kfx_ion::{ION_BVM, IonValue, encode_stream};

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
