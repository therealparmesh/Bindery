use bindery_formats::{
    DocxNotes, EpubOptions, EpubVersion, FlowOptions, INPUT_FORMATS, ImageSize, KepubOptions,
    MetadataTarget, OUTPUT_FORMATS, TextFormatting, TextOptions, WRITABLE_METADATA, convert,
    convert_docx, convert_epub, convert_epub_flow, convert_kepub, convert_text, cover,
    decode_xml_text, edit_epub, edit_library_metadata, edit_metadata, extract_book, kepubify_epub,
    languages, read_metadata, searchable_text, split_authors,
};
use std::{collections::BTreeMap, fs, io::Write, path::Path};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

fn sample_epub(path: &Path) {
    let f = fs::File::create(path).unwrap();
    let mut z = ZipWriter::new(f);
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let defl = SimpleFileOptions::default();
    z.start_file("mimetype", stored).unwrap();
    z.write_all(b"application/epub+zip").unwrap();
    z.start_file("META-INF/container.xml", defl).unwrap();
    z.write_all(br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="package.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
    z.start_file("package.opf", defl).unwrap();
    z.write_all(br#"<?xml version="1.0" encoding="utf-8"?><package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="uid">urn:uuid:11111111-2222-3333-4444-555555555555</dc:identifier><dc:title>Harbour Lantern</dc:title><dc:creator>Ana Garcia</dc:creator><dc:language>en</dc:language></metadata><manifest><item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/><item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/></manifest><spine toc="ncx"><itemref idref="ch1"/></spine></package>"#).unwrap();
    z.start_file("toc.ncx", defl).unwrap();
    z.write_all(br#"<?xml version="1.0"?><ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1"><head/><docTitle><text>Harbour Lantern</text></docTitle><navMap><navPoint id="n1" playOrder="1"><navLabel><text>Chapter 1</text></navLabel><content src="ch1.xhtml"/></navPoint></navMap></ncx>"#).unwrap();
    z.start_file("ch1.xhtml", defl).unwrap();
    z.write_all(br#"<?xml version="1.0" encoding="utf-8"?><html xmlns="http://www.w3.org/1999/xhtml"><head><title>Chapter 1</title></head><body><h1>Chapter One</h1><p>A brass lantern glowed above the harbour pier.</p><p>Second paragraph with cafe accents.</p></body></html>"#).unwrap();
    z.finish().unwrap();
}

fn fields(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

#[test]
fn registries_exclude_legacy_lrf_topaz_and_pdf_conversion_and_include_all_18_outputs() {
    assert_eq!(OUTPUT_FORMATS.len(), 18);
    for excluded in ["lrf", "lrx", "tpz", "azw1"] {
        assert!(!OUTPUT_FORMATS.contains(&excluded), "output {excluded}");
        assert!(!INPUT_FORMATS.contains(&excluded), "input {excluded}");
        assert!(!WRITABLE_METADATA.contains(&excluded), "meta {excluded}");
    }
    assert!(!OUTPUT_FORMATS.contains(&"pdf"));
    assert!(!INPUT_FORMATS.contains(&"pdf"));
    assert!(WRITABLE_METADATA.contains(&"pdf"));
}

#[test]
fn convert_rejects_excluded_and_unknown_extensions() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("book.epub");
    sample_epub(&src);
    assert!(convert(&src, &dir.path().join("out.lrf")).is_err());
    assert!(convert(&src, &dir.path().join("out.tpz")).is_err());
    assert!(convert(&src, &dir.path().join("out.pdf")).is_err());
    assert!(convert(&src, &dir.path().join("out.unknown")).is_err());
    assert!(convert(&src, &dir.path().join("noext")).is_err());
    let tpz = dir.path().join("book.tpz");
    fs::write(&tpz, b"TPZ0").unwrap();
    assert!(convert(&tpz, &dir.path().join("out.epub")).is_err());
}

#[test]
fn convert_writes_every_retained_output_format() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("source.epub");
    sample_epub(&src);
    for ext in OUTPUT_FORMATS {
        let dest = dir.path().join(format!("out.{ext}"));
        convert(&src, &dest).unwrap_or_else(|e| panic!("failed {ext}: {e}"));
        assert!(dest.exists(), "missing output for {ext}");
        if *ext != "oeb" {
            assert!(fs::metadata(&dest).unwrap().len() > 0, "empty {ext}");
        }
    }
}

fn tiny_jpeg(title: &str, authors: &str) -> Vec<u8> {
    let img = cover::generate(title, authors).unwrap();
    let mut out = Vec::new();
    let mut cur = std::io::Cursor::new(&mut out);
    img.write_to(&mut cur, image::ImageFormat::Jpeg).unwrap();
    out
}

#[test]
fn epub_metadata_roundtrip_updates_fields_and_cover() {
    let dir = tempfile::tempdir().unwrap();
    let epub = dir.path().join("book.epub");
    sample_epub(&epub);
    let art = tiny_jpeg("New Title", "Jane Doe");
    edit_epub(
        &epub,
        &fields(&[
            ("title", "New Title"),
            ("authors", "Jane Doe & John Smith"),
            ("publisher", "North Press"),
            ("tags", "Fiction, Sea"),
            ("languages", "fra"),
            ("series", "Harbour Chronicles"),
            ("series_index", "2.5"),
            ("identifiers", "isbn:9780156030304"),
        ]),
        Some(Some(&art)),
    )
    .unwrap();
    let meta = read_metadata(&epub).unwrap();
    assert_eq!(meta.title, "New Title");
    assert_eq!(meta.authors, vec!["Jane Doe", "John Smith"]);
    assert_eq!(meta.publisher.as_deref(), Some("North Press"));
    assert_eq!(meta.tags, vec!["Fiction", "Sea"]);
    assert_eq!(meta.series.as_deref(), Some("Harbour Chronicles"));
    assert_eq!(meta.series_index, Some(2.5));
    assert_eq!(meta.cover.as_deref(), Some(art.as_slice()));
}

#[test]
fn kepub_conversion_and_clean_epub_export_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("book.epub");
    let kepub = dir.path().join("book.kepub");
    let clean = dir.path().join("clean.epub");
    sample_epub(&src);
    convert_kepub(&src, &kepub, &KepubOptions::default()).unwrap();
    let mut z = ZipArchive::new(fs::File::open(&kepub).unwrap()).unwrap();
    let mut ch = String::new();
    std::io::Read::read_to_string(&mut z.by_name("ch1.xhtml").unwrap(), &mut ch).unwrap();
    assert!(ch.contains("koboSpan"));

    convert(&kepub, &clean).unwrap();
    let mut z2 = ZipArchive::new(fs::File::open(&clean).unwrap()).unwrap();
    let mut ch2 = String::new();
    std::io::Read::read_to_string(&mut z2.by_name("ch1.xhtml").unwrap(), &mut ch2).unwrap();
    assert!(!ch2.contains("koboSpan"));
    assert!(ch2.contains("brass lantern"));
}

#[test]
fn kepubify_in_place_preserves_epub2_version() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("book.epub");
    let out = dir.path().join("book.kepub.epub");
    sample_epub(&src);
    kepubify_epub(&src, &out, &KepubOptions::default()).unwrap();
    let mut z = ZipArchive::new(fs::File::open(&out).unwrap()).unwrap();
    let mut opf = String::new();
    std::io::Read::read_to_string(&mut z.by_name("package.opf").unwrap(), &mut opf).unwrap();
    assert!(opf.contains("version=\"2.0\""));
}

#[test]
fn epub_options_write_epub3_inline_toc_and_flattened_archive() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("book.epub");
    let out = dir.path().join("v3.epub");
    sample_epub(&src);
    let opts = EpubOptions {
        version: EpubVersion::Three,
        inline_toc: true,
        toc_at_end: true,
        flatten: true,
        max_image_size: ImageSize::Bounds(120, 160),
        ..Default::default()
    };
    convert_epub(&src, &out, &opts).unwrap();
    let mut z = ZipArchive::new(fs::File::open(&out).unwrap()).unwrap();
    let mut opf = String::new();
    std::io::Read::read_to_string(&mut z.by_name("package.opf").unwrap(), &mut opf).unwrap();
    assert!(opf.contains("version=\"3.0\""));
}

#[test]
fn epub_flow_and_extract_book_write_directory() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("book.epub");
    let out = dir.path().join("flow.epub");
    let extracted = dir.path().join("unpacked");
    sample_epub(&src);
    let flow = FlowOptions {
        size_kb: 128,
        dont_split_on_page_breaks: true,
    };
    convert_epub_flow(&src, &out, &EpubOptions::default(), flow).unwrap();
    extract_book(&out, &extracted, &src).unwrap();
    assert!(extracted.join("package.opf").exists());
    assert!(extracted.join("ch1.xhtml").exists());
}

#[test]
fn docx_convert_and_embedded_metadata_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("book.epub");
    let docx = dir.path().join("book.docx");
    sample_epub(&src);
    convert_docx(&src, &docx, DocxNotes::Endnotes).unwrap();
    let art = tiny_jpeg("Word Title", "Word Author");
    edit_metadata(
        &docx,
        &fields(&[
            ("title", "Word Title"),
            ("authors", "Word Author"),
            ("publisher", "Doc Press"),
            ("tags", "TagA, TagB"),
        ]),
        Some(Some(&art)),
    )
    .unwrap();
    let meta = read_metadata(&docx).unwrap();
    assert_eq!(meta.title, "Word Title");
    assert_eq!(meta.authors, vec!["Word Author"]);
}

#[test]
fn kindle_azw3_and_mobi_embedded_metadata_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("book.epub");
    sample_epub(&src);
    for ext in ["azw3", "mobi"] {
        let book = dir.path().join(format!("book.{ext}"));
        convert(&src, &book).unwrap();
        edit_library_metadata(
            &book,
            fields(&[
                ("title", "Kindle Edited"),
                ("authors", "First Author & Second Author"),
                ("publisher", "Kindle Press"),
            ]),
            None,
            MetadataTarget::Library,
        )
        .unwrap();
        let meta = read_metadata(&book).unwrap();
        assert_eq!(meta.title, "Kindle Edited", "{ext}");
        assert_eq!(meta.authors, vec!["First Author", "Second Author"], "{ext}");
    }
}

#[test]
fn pdf_fb2_rtf_pdb_embedded_metadata_roundtrips() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("book.epub");
    sample_epub(&src);

    // Create a minimal valid PDF directly via lopdf (PDF metadata editing stays supported
    // even though PDF conversion is excluded).
    let pdf = dir.path().join("book.pdf");
    {
        use lopdf::dictionary;
        let mut doc = lopdf::Document::with_version("1.4");
        let pages_id = doc.new_object_id();
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        });
        doc.objects.insert(
            pages_id,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }),
        );
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        doc.trailer.set("Root", catalog_id);
        doc.save(&pdf).unwrap();
    }
    edit_library_metadata(
        &pdf,
        fields(&[("title", "PDF Title"), ("authors", "PDF Author")]),
        None,
        MetadataTarget::Library,
    )
    .unwrap();
    let pdf_meta = read_metadata(&pdf).unwrap();
    assert_eq!(pdf_meta.title, "PDF Title");
    assert_eq!(pdf_meta.authors, vec!["PDF Author"]);

    // PDF conversion (both directions) is cleanly refused.
    assert!(convert(&src, &dir.path().join("out.pdf")).is_err());
    assert!(convert(&pdf, &dir.path().join("out.epub")).is_err());

    let fb2 = dir.path().join("book.fb2");
    convert(&src, &fb2).unwrap();
    edit_library_metadata(
        &fb2,
        fields(&[("title", "FB2 Title"), ("authors", "Ada Lovelace")]),
        None,
        MetadataTarget::Library,
    )
    .unwrap();
    let fb2_meta = read_metadata(&fb2).unwrap();
    assert_eq!(fb2_meta.title, "FB2 Title");

    let rtf = dir.path().join("book.rtf");
    convert(&src, &rtf).unwrap();
    edit_library_metadata(
        &rtf,
        fields(&[("title", "RTF Title"), ("authors", "RTF Author")]),
        None,
        MetadataTarget::Library,
    )
    .unwrap();
    let rtf_meta = read_metadata(&rtf).unwrap();
    assert_eq!(rtf_meta.title, "RTF Title");

    let pdb = dir.path().join("book.pdb");
    convert(&src, &pdb).unwrap();
    edit_library_metadata(
        &pdb,
        fields(&[("title", "PDB Title")]),
        None,
        MetadataTarget::Library,
    )
    .unwrap();
    let pdb_meta = read_metadata(&pdb).unwrap();
    assert_eq!(pdb_meta.title, "PDB Title");
}

#[test]
fn odt_embedded_metadata_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let odt = dir.path().join("sample.odt");
    let f = fs::File::create(&odt).unwrap();
    let mut z = ZipWriter::new(f);
    z.start_file("mimetype", SimpleFileOptions::default())
        .unwrap();
    z.write_all(b"application/vnd.oasis.opendocument.text")
        .unwrap();
    z.start_file("meta.xml", SimpleFileOptions::default())
        .unwrap();
    z.write_all(br#"<?xml version="1.0" encoding="UTF-8"?><office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0" office:version="1.3"><office:meta><dc:title>Old</dc:title></office:meta></office:document-meta>"#).unwrap();
    z.start_file("content.xml", SimpleFileOptions::default())
        .unwrap();
    z.write_all(br#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"/>"#).unwrap();
    z.finish().unwrap();

    edit_library_metadata(
        &odt,
        fields(&[
            ("title", "ODT Edited"),
            ("authors", "Clara Oswald"),
            ("tags", "One, Two"),
            ("languages", "eng"),
        ]),
        None,
        MetadataTarget::Library,
    )
    .unwrap();
    let meta = read_metadata(&odt).unwrap();
    assert_eq!(meta.title, "ODT Edited");
    assert_eq!(meta.authors, vec!["Clara Oswald"]);
}

#[test]
fn text_output_supports_plain_markdown_and_textile_formatting() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("book.epub");
    sample_epub(&src);
    for (fmt, name) in [
        (TextFormatting::Plain, "plain.txt"),
        (TextFormatting::Markdown, "md.txt"),
        (TextFormatting::Textile, "tex.txt"),
    ] {
        let out = dir.path().join(name);
        convert_text(
            &src,
            &out,
            &TextOptions {
                formatting: fmt,
                unsmarten_punctuation: true,
                ..TextOptions::default()
            },
        )
        .unwrap();
        let body = fs::read_to_string(&out).unwrap();
        assert!(body.contains("brass lantern"), "{name}");
    }
}

#[test]
fn searchable_text_extracts_body_from_epub_and_txt() {
    let dir = tempfile::tempdir().unwrap();
    let epub = dir.path().join("book.epub");
    sample_epub(&epub);
    let text = searchable_text(&epub).unwrap();
    assert!(text.contains("brass lantern"));
    assert!(text.contains("harbour pier"));

    let txt = dir.path().join("note.txt");
    fs::write(&txt, "Silver compass on deck.").unwrap();
    assert!(searchable_text(&txt).unwrap().contains("Silver compass"));
}

#[test]
fn decode_xml_text_handles_utf8_and_utf16_bom() {
    assert_eq!(
        decode_xml_text(b"\xEF\xBB\xBF<a/>", "test").unwrap(),
        "<a/>"
    );
    let mut utf16 = vec![0xFF, 0xFE];
    for ch in "<x/>".encode_utf16() {
        utf16.extend_from_slice(&ch.to_le_bytes());
    }
    assert_eq!(decode_xml_text(&utf16, "test").unwrap(), "<x/>");
}

#[test]
fn split_authors_and_language_normalization_behave_like_calibre() {
    assert_eq!(
        split_authors("Ada Lovelace & Grace Hopper"),
        vec!["Ada Lovelace", "Grace Hopper"]
    );
    assert_eq!(languages::canonical("en"), Some("eng"));
    assert_eq!(languages::canonical("fr-CA"), Some("fra"));
    assert_eq!(languages::canonical("deu"), Some("deu"));
}

#[test]
fn edit_metadata_rejects_unsupported_format() {
    let dir = tempfile::tempdir().unwrap();
    let txt = dir.path().join("plain.txt");
    fs::write(&txt, "hello").unwrap();
    assert!(edit_metadata(&txt, &fields(&[("title", "X")]), None).is_err());
}

#[test]
fn fbz_htmlz_and_txtz_embedded_metadata_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("book.epub");
    sample_epub(&src);

    // Create FBZ by zipping a converted FB2 file.
    let fb2 = dir.path().join("book.fb2");
    convert(&src, &fb2).unwrap();
    let fbz = dir.path().join("book.fbz");
    {
        let mut z = ZipWriter::new(fs::File::create(&fbz).unwrap());
        z.start_file("book.fb2", SimpleFileOptions::default())
            .unwrap();
        z.write_all(&fs::read(&fb2).unwrap()).unwrap();
        z.finish().unwrap();
    }
    edit_library_metadata(
        &fbz,
        fields(&[("title", "FBZ Title"), ("authors", "Archive Author")]),
        None,
        MetadataTarget::Library,
    )
    .unwrap();
    let fbz_meta = read_metadata(&fbz).unwrap();
    assert_eq!(fbz_meta.title, "FBZ Title");
    assert_eq!(fbz_meta.authors, vec!["Archive Author"]);

    for (ext, title) in [("htmlz", "HTMLZ Title"), ("txtz", "TXTZ Title")] {
        let out = dir.path().join(format!("book.{ext}"));
        convert(&src, &out).unwrap();
        edit_library_metadata(
            &out,
            fields(&[("title", title), ("authors", "Archive Author")]),
            None,
            MetadataTarget::Library,
        )
        .unwrap();
        let meta = read_metadata(&out).unwrap();
        assert_eq!(meta.title, title, "{ext}");
        assert_eq!(meta.authors, vec!["Archive Author"], "{ext}");
    }
}

#[test]
fn epub_cover_removal_clears_embedded_cover() {
    let dir = tempfile::tempdir().unwrap();
    let epub = dir.path().join("cover_remove.epub");
    sample_epub(&epub);
    let img = image::RgbImage::from_pixel(40, 60, image::Rgb([30, 80, 140]));
    let mut jpg = Vec::new();
    image::DynamicImage::ImageRgb8(img)
        .write_to(
            &mut std::io::Cursor::new(&mut jpg),
            image::ImageFormat::Jpeg,
        )
        .unwrap();

    edit_metadata(&epub, &fields(&[("title", "With Cover")]), Some(Some(&jpg))).unwrap();
    assert!(read_metadata(&epub).unwrap().cover.is_some());

    edit_metadata(&epub, &fields(&[("title", "No Cover")]), Some(None)).unwrap();
    let after = read_metadata(&epub).unwrap();
    assert_eq!(after.title, "No Cover");
    assert!(after.cover.is_none());
}

#[test]
fn cbz_comic_extracts_first_page_as_cover_and_converts_to_epub() {
    let dir = tempfile::tempdir().unwrap();
    let cbz = dir.path().join("comic.cbz");
    let f = fs::File::create(&cbz).unwrap();
    let mut z = ZipWriter::new(f);
    for (name, rgb) in [("page02.jpg", [200, 40, 40]), ("page01.jpg", [40, 200, 40])] {
        let img = image::RgbImage::from_pixel(32, 48, image::Rgb(rgb));
        let mut buf = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(
                &mut std::io::Cursor::new(&mut buf),
                image::ImageFormat::Jpeg,
            )
            .unwrap();
        z.start_file(name, SimpleFileOptions::default()).unwrap();
        z.write_all(&buf).unwrap();
    }
    z.finish().unwrap();

    let meta = read_metadata(&cbz).unwrap();
    assert!(meta.cover.is_some(), "expected CBZ cover extracted");
    let epub = dir.path().join("comic.epub");
    convert(&cbz, &epub).unwrap();
    assert!(epub.is_file());
}

#[test]
fn standalone_opf_metadata_reads_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let opf = dir.path().join("metadata.opf");
    fs::write(
        &opf,
        r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:title>OPF Standalone</dc:title>
    <dc:creator opf:role="aut">H. G. Wells</dc:creator>
    <dc:publisher>Solaris</dc:publisher>
    <dc:language>eng</dc:language>
    <dc:subject>SciFi</dc:subject>
    <meta name="calibre:series" content="Classics"/>
    <meta name="calibre:series_index" content="2"/>
  </metadata>
</package>"#,
    )
    .unwrap();
    let meta = read_metadata(&opf).unwrap();
    assert_eq!(meta.title, "OPF Standalone");
    assert_eq!(meta.authors, vec!["H. G. Wells"]);
    assert_eq!(meta.publisher.as_deref(), Some("Solaris"));
    assert_eq!(meta.series.as_deref(), Some("Classics"));
    assert_eq!(meta.series_index, Some(2.0));
}

#[test]
fn encrypted_epub_is_refused_cleanly_by_converter() {
    let dir = tempfile::tempdir().unwrap();
    let epub = dir.path().join("drm.epub");
    let f = fs::File::create(&epub).unwrap();
    let mut z = ZipWriter::new(f);
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let defl = SimpleFileOptions::default();
    z.start_file("mimetype", stored).unwrap();
    z.write_all(b"application/epub+zip").unwrap();
    z.start_file("META-INF/container.xml", defl).unwrap();
    z.write_all(br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
    z.start_file("META-INF/encryption.xml", defl).unwrap();
    z.write_all(br#"<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><EncryptedData xmlns="http://www.w3.org/2001/04/xmlenc#"><CipherData><CipherReference URI="ch1.xhtml"/></CipherData></EncryptedData></encryption>"#).unwrap();
    z.start_file("book.opf", defl).unwrap();
    z.write_all(br#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="u">1</dc:identifier><dc:title>Locked</dc:title></metadata><manifest><item id="c" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/></spine></package>"#).unwrap();
    z.start_file("ch1.xhtml", defl).unwrap();
    z.write_all(&[0xde, 0xad, 0xbe, 0xef]).unwrap();
    z.finish().unwrap();

    let out = dir.path().join("out.txt");
    let err = convert(&epub, &out).unwrap_err();
    assert!(
        err.to_lowercase().contains("drm") || err.to_lowercase().contains("encrypt"),
        "unexpected error: {err}"
    );
}

#[test]
fn oeb_pipeline_applies_flatcss_unsmarten_linearize_jacket_and_search_replace() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("book.epub");
    sample_epub(&src);
    let dst = dir.path().join("out.epub");
    let opts = bindery_formats::oeb::PipelineOptions {
        remove_paragraph_spacing: true,
        remove_paragraph_spacing_indent_size: 1.5,
        change_justification: "left".into(),
        linearize_tables: true,
        unsmarten_punctuation: true,
        insert_metadata: true,
        extra_css: "p { letter-spacing: 0.04em; }".into(),
        search_replace: vec![("brass lantern".into(), "silver beacon".into())],
        ..Default::default()
    };
    bindery_formats::convert_with_pipeline(&src, &dst, &opts).unwrap();
    let text = searchable_text(&dst).unwrap();
    assert!(text.contains("silver beacon"), "{text}");
    assert!(!text.contains("brass lantern"), "{text}");

    let mut z = zip::ZipArchive::new(fs::File::open(&dst).unwrap()).unwrap();
    let mut css = String::new();
    let mut has_jacket = false;
    for i in 0..z.len() {
        let mut f = z.by_index(i).unwrap();
        let name = f.name().unwrap().into_owned();
        if name.ends_with(".css") {
            std::io::Read::read_to_string(&mut f, &mut css).unwrap();
        }
        if name.ends_with("jacket.xhtml") {
            has_jacket = true;
        }
    }
    assert!(has_jacket, "expected jacket.xhtml");
    assert!(css.contains("letter-spacing: 0.04em"), "{css}");
    assert!(css.contains("text-indent: 1.5em"), "{css}");
    assert!(css.contains("text-align: left"), "{css}");
}

#[test]
fn parity_metadata_and_conversion_fixes_roundtrip() {
    // 1. split_identifier_pairs preserves commas inside identifier values
    let pairs =
        bindery_formats::split_identifier_pairs("isbn:9780143127741, url:https://a.example/x,y")
            .unwrap();
    assert_eq!(
        pairs,
        vec![
            ("isbn".into(), "9780143127741".into()),
            ("url".into(), "https://a.example/x,y".into()),
        ]
    );

    // 2. OEB preserves @font-face, @media, and :first-letter rules, supports Python \1/\g<1>,
    //    and smartens quotes across inline tags (<p>"<em>Hi</em>"</p>)
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("rich.epub");
    sample_epub(&src);
    let dst = dir.path().join("rich_out.epub");
    let opts = bindery_formats::oeb::PipelineOptions {
        smarten_punctuation: true,
        extra_css: "@font-face { font-family: 'Custom'; src: url(f.otf); } @media screen { .k { color: red; } } p::first-letter { font-size: 2em; }".into(),
        search_replace: vec![(r"(brass) (lantern)".into(), r"\g<2> \1".into())],
        ..Default::default()
    };
    bindery_formats::convert_with_pipeline(&src, &dst, &opts).unwrap();
    let text = searchable_text(&dst).unwrap();
    assert!(text.contains("lantern brass"), "{text}");
    let mut z = zip::ZipArchive::new(fs::File::open(&dst).unwrap()).unwrap();
    let mut css = String::new();
    std::io::Read::read_to_string(&mut z.by_name("stylesheet.css").unwrap(), &mut css).unwrap();
    assert!(css.contains("@font-face"), "{css}");
    assert!(css.contains("@media screen"), "{css}");
    assert!(css.contains("p::first-letter"), "{css}");

    let mut dom = bindery_formats::oeb::dom::parse_xml(
        r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><p>"<em>Hello</em>"</p></body></html>"#,
    )
    .unwrap();
    bindery_formats::oeb::transforms::smarten_xhtml(&mut dom);
    let xml = dom.to_xml();
    assert!(xml.contains("“<em>Hello</em>”"), "{xml}");

    // 3. Direct non-EPUB -> AZW3 stages through KF8 and writes a real unique ASIN (not EBOK000000)
    let txt = dir.path().join("story.txt");
    fs::write(&txt, "Chapter 1\n\nA crisp paragraph for Kindle KF8.\n").unwrap();
    let azw3 = dir.path().join("story.azw3");
    convert(&txt, &azw3).unwrap();
    let azw_meta = read_metadata(&azw3).unwrap();
    assert_ne!(
        azw_meta.identifiers.get("mobi-asin").map(String::as_str),
        Some("EBOK000000")
    );
    assert!(azw_meta.identifiers.contains_key("mobi-asin"));

    // 4. FBZ + non-UTF-8 (Windows-1251) FB2 conversion preserves Russian prose
    let fb2_utf8 = r#"<?xml version="1.0" encoding="windows-1251"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0">
  <description><title-info><book-title>Война и мир</book-title><lang>ru</lang></title-info></description>
  <body><section><title><p>Глава 1</p></title><p>Привет мир.</p></section></body>
</FictionBook>"#;
    let (cp1251, _, _) = encoding_rs::WINDOWS_1251.encode(fb2_utf8);
    let fbz = dir.path().join("ru.fbz");
    {
        let mut zw = zip::ZipWriter::new(fs::File::create(&fbz).unwrap());
        zw.start_file("book.fb2", zip::write::SimpleFileOptions::default())
            .unwrap();
        std::io::Write::write_all(&mut zw, &cp1251).unwrap();
        zw.finish().unwrap();
    }
    let fbz_epub = dir.path().join("ru.epub");
    convert(&fbz, &fbz_epub).unwrap();
    let ru_text = searchable_text(&fbz_epub).unwrap();
    assert!(ru_text.contains("Привет мир"), "{ru_text}");

    // 5. FB2 writes <lang> cleanly
    let fb2_lang = dir.path().join("lang.fb2");
    fs::write(&fb2_lang, fb2_utf8.replace("windows-1251", "utf-8")).unwrap();
    edit_metadata(&fb2_lang, &fields(&[("languages", "fr")]), None).unwrap();
    let fb2_after = read_metadata(&fb2_lang).unwrap();
    assert_eq!(fb2_after.languages, vec!["fra"]);

    // 6. OPF deduplicates equivalent dc:language tags (en + eng -> ["eng"])
    let dup_opf = dir.path().join("dup.opf");
    fs::write(
        &dup_opf,
        r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Dup Lang</dc:title>
    <dc:language>en</dc:language>
    <dc:language>eng</dc:language>
  </metadata>
</package>"#,
    )
    .unwrap();
    assert_eq!(
        bindery_formats::read_opf_metadata(&dup_opf)
            .unwrap()
            .languages,
        vec!["eng"]
    );

    // 7. PDF XMP edit drops empty leftover <rdf:Description> blocks so calibre:series stays readable
    let pdf_path = dir.path().join("series.pdf");
    {
        use lopdf::dictionary;
        let mut doc = lopdf::Document::with_version("1.4");
        let pages_id = doc.new_object_id();
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        });
        doc.objects.insert(
            pages_id,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }),
        );
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        doc.trailer.set("Root", catalog_id);
        doc.save(&pdf_path).unwrap();
    }
    edit_metadata(
        &pdf_path,
        &fields(&[("series", "Old"), ("series_index", "1")]),
        None,
    )
    .unwrap();
    edit_metadata(
        &pdf_path,
        &fields(&[("series", "Earthsea"), ("series_index", "2.5")]),
        None,
    )
    .unwrap();
    let pdf_meta = read_metadata(&pdf_path).unwrap();
    assert_eq!(pdf_meta.series.as_deref(), Some("Earthsea"));
    assert_eq!(pdf_meta.series_index, Some(2.5));
}
