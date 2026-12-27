mod common;

use bindery_formats::{
    ConvertOptions, INPUT_FORMATS, MetadataTarget, OUTPUT_FORMATS, WRITABLE_METADATA, convert,
    convert_with_options, cover, decode_xml_text, edit_library_metadata, edit_metadata, languages,
    normalize_isbn, patch_epub_css, read_metadata, searchable_text, split_authors,
    split_identifier_pairs,
};
use common::{
    build_pdb, jpeg_bytes, png_bytes, read_zip_bytes, read_zip_string, sample_pdf, solid_image,
    write_epub, write_zip,
};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::Path,
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

fn read_zip_markup(path: &Path) -> String {
    let mut z = ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    let mut combined = String::new();
    for i in 0..z.len() {
        let mut f = z.by_index(i).unwrap();
        let name = f.name().unwrap().into_owned();
        if name.ends_with(".xhtml") || name.ends_with(".html") || name.ends_with(".css") {
            let mut s = String::new();
            let _ = f.read_to_string(&mut s);
            combined.push_str(&s);
        }
    }
    combined
}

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
    z.write_all(br#"<?xml version="1.0" encoding="utf-8"?><html xmlns="http://www.w3.org/1999/xhtml"><head><title>Chapter 1</title></head><body><h1>Chapter One</h1><p>A "brass lantern" glowed -- above the harbour pier...</p><p>&nbsp;</p><p>Second paragraph with cafe accents.</p></body></html>"#).unwrap();
    z.finish().unwrap();
}

fn fields(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn tiny_jpeg(title: &str, authors: &str) -> Vec<u8> {
    let img = cover::generate(title, authors).unwrap();
    let mut out = Vec::new();
    let mut cur = std::io::Cursor::new(&mut out);
    img.write_to(&mut cur, image::ImageFormat::Jpeg).unwrap();
    out
}

#[test]
fn registries_exclude_legacy_lrf_topaz_and_include_pdf_and_are_sorted() {
    assert!(INPUT_FORMATS.windows(2).all(|w| w[0] < w[1]));
    assert!(OUTPUT_FORMATS.windows(2).all(|w| w[0] < w[1]));
    assert!(WRITABLE_METADATA.windows(2).all(|w| w[0] < w[1]));
    assert!(WRITABLE_METADATA.contains(&"kfx"));
    assert!(WRITABLE_METADATA.contains(&"docm"));
    assert!(WRITABLE_METADATA.contains(&"oebzip"));
    for excluded in ["lrf", "lrx", "tpz", "azw1"] {
        assert!(!OUTPUT_FORMATS.contains(&excluded), "output {excluded}");
        assert!(!INPUT_FORMATS.contains(&excluded), "input {excluded}");
        assert!(!WRITABLE_METADATA.contains(&excluded), "meta {excluded}");
    }
    assert!(OUTPUT_FORMATS.contains(&"pdf"));
    assert!(INPUT_FORMATS.contains(&"pdf"));
    assert!(WRITABLE_METADATA.contains(&"pdf"));
    assert!(INPUT_FORMATS.contains(&"epub3"));
    assert!(WRITABLE_METADATA.contains(&"epub3"));
    for required in [
        "epub", "kepub", "azw3", "mobi", "kfx", "pdf", "docx", "odt", "fb2", "rtf", "htmlz",
        "txtz", "pdb", "pmlz", "rb", "tcr", "lit", "txt", "md", "oeb", "oebzip", "typ", "zip",
    ] {
        assert!(
            OUTPUT_FORMATS.contains(&required),
            "missing output {required}"
        );
        assert!(
            INPUT_FORMATS.contains(&required),
            "missing input {required}"
        );
    }
    assert!(INPUT_FORMATS.contains(&"cbz"));
    assert!(INPUT_FORMATS.contains(&"opf"));
    assert!(INPUT_FORMATS.contains(&"pobi"));
    assert_eq!(
        bindery_formats::canonical_output_format("typst"),
        Some("typ")
    );
    assert_eq!(
        bindery_formats::canonical_output_format("markdown"),
        Some("md")
    );
    assert_eq!(
        bindery_formats::canonical_output_format("latex"),
        Some("tex")
    );
    assert_eq!(
        bindery_formats::canonical_output_format("xhtml"),
        Some("html")
    );
    assert_eq!(
        bindery_formats::canonical_output_format("epub3"),
        Some("epub")
    );
}

#[test]
fn convert_rejects_excluded_and_unknown_extensions() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("book.epub");
    sample_epub(&src);
    assert!(convert(&src, &dir.path().join("out.lrf")).is_err());
    assert!(convert(&src, &dir.path().join("out.tpz")).is_err());
    assert!(convert(&src, &dir.path().join("out.unknown")).is_err());
    assert!(convert(&src, &dir.path().join("noext")).is_err());
    let tpz = dir.path().join("book.tpz");
    fs::write(&tpz, b"TPZ0").unwrap();
    assert!(convert(&tpz, &dir.path().join("out.epub")).is_err());
}

#[test]
fn convert_writes_every_supported_output_format() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("source.epub");
    sample_epub(&src);
    for ext in OUTPUT_FORMATS {
        let dest = dir.path().join(format!("out.{ext}"));
        convert(&src, &dest).unwrap_or_else(|e| panic!("failed {ext}: {e}"));
        assert!(dest.exists(), "missing output for {ext}");
        if *ext == "oeb" {
            assert!(dest.is_dir(), "expected OEB directory");
            assert!(dest.join("content.opf").is_file() || fs::read_dir(&dest).unwrap().count() > 0);
        } else {
            assert!(fs::metadata(&dest).unwrap().len() > 0, "empty {ext}");
        }
    }
}

#[test]
fn convert_roundtrips_all_major_ebook_formats_back_to_text() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("source.epub");
    sample_epub(&src);
    for ext in [
        "epub", "kepub", "azw3", "mobi", "kfx", "pdf", "docx", "odt", "fb2", "rtf", "htmlz",
        "txtz", "pdb", "pmlz", "rb", "tcr", "lit", "txt", "md", "oeb", "oebzip", "org", "pptx",
        "rst", "typ", "typst", "zip", "markdown", "latex", "xhtml", "asciidoc",
    ] {
        let mid = dir.path().join(format!("mid.{ext}"));
        let back = dir.path().join(format!("back_{ext}.txt"));
        convert(&src, &mid).unwrap_or_else(|e| panic!("epub->{ext} failed: {e}"));
        convert(&mid, &back).unwrap_or_else(|e| panic!("{ext}->txt failed: {e}"));
        let text = fs::read_to_string(&back).unwrap();
        assert!(
            text.contains("brass lantern") && text.contains("harbour pier"),
            "{ext} lost prose: {text:?}"
        );
    }
}

#[test]
fn convert_with_options_runs_transform_pipeline_and_conversion_options() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("book.epub");
    sample_epub(&src);
    let dst = dir.path().join("out.epub");
    let art = tiny_jpeg("Overridden Title", "Overridden Author");
    let opts = ConvertOptions {
        extra_css: Some("p { letter-spacing: 0.04em; }".into()),
        smarten_punctuation: true,
        remove_paragraph_spacing: true,
        search_replace: vec![
            (r"(brass) (lantern)".into(), r"\g<2> \1 ($5)".into()),
            ("cafe accents".into(), "harbour notes".into()),
        ],
        title: Some("Overridden Title".into()),
        author: Some("Overridden Author".into()),
        cover_image: Some((art, "jpg".into())),
        ..Default::default()
    };
    convert_with_options(&src, &dst, &opts).unwrap();

    // Unzipped OEB directory also receives pipeline + ConversionOptions overrides.
    let oeb_dir = dir.path().join("out.oeb");
    convert_with_options(&src, &oeb_dir, &opts).unwrap();
    let opf = fs::read_to_string(oeb_dir.join("content.opf")).unwrap();
    assert!(opf.contains("Overridden Title"), "missing OEB title: {opf}");

    // PDF layout options flow through to ebook-rs without error.
    let pdf_out = dir.path().join("custom.pdf");
    convert_with_options(
        &src,
        &pdf_out,
        &ConvertOptions {
            pdf_page_width: Some(595.0),
            pdf_page_height: Some(842.0),
            pdf_margin: Some(48.0),
            pdf_font_size: Some(10.5),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(fs::metadata(&pdf_out).unwrap().len() > 0);

    let meta = read_metadata(&dst).unwrap();
    assert_eq!(meta.title, "Overridden Title");
    assert_eq!(meta.authors, vec!["Overridden Author"]);
    assert!(meta.cover.is_some());

    let text = searchable_text(&dst).unwrap();
    assert!(text.contains("lantern brass ($5)"), "{text}");
    assert!(text.contains("harbour notes"), "{text}");
    assert!(!text.contains("brass lantern"), "{text}");
    assert!(
        text.contains('\u{2014}') || text.contains('\u{2026}'),
        "{text}"
    );

    let combined_html = read_zip_markup(&dst);
    assert!(combined_html.contains("letter-spacing: 0.04em"));
    assert!(!combined_html.contains("<p>&nbsp;</p>"));
}

#[test]
fn convert_with_options_supports_python_backrefs_and_literal_dollars() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("book.epub");
    let out = dir.path().join("replaced.txt");
    sample_epub(&src);
    convert_with_options(
        &src,
        &out,
        &ConvertOptions {
            search_replace: vec![
                (r"(?P<adj>brass) (lantern)".into(), r"$\2 \g<adj>".into()),
                (r"(harbour)".into(), r"\1!".into()),
            ],
            ..Default::default()
        },
    )
    .unwrap();
    let text = fs::read_to_string(&out).unwrap();
    assert!(text.contains("$lantern brass"), "got: {text}");
    assert!(text.contains("harbour!"), "got: {text}");
    assert!(
        convert_with_options(
            &src,
            &dir.path().join("bad.txt"),
            &ConvertOptions {
                search_replace: vec![("[unclosed".into(), "x".into())],
                ..Default::default()
            },
        )
        .is_err()
    );
}

#[test]
fn single_document_exports_link_to_the_right_chapter_and_fragment() {
    let temp = tempfile::tempdir().unwrap();
    let src = temp.path().join("links.epub");
    write_epub(
        &src,
        r#"<package version="3.0" xmlns="http://www.idpf.org/2007/opf">
            <metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Links</dc:title></metadata>
            <manifest><item id="a" href="one.xhtml" media-type="application/xhtml+xml"/>
            <item id="b" href="text/part%202.xhtml" media-type="application/xhtml+xml"/></manifest>
            <spine><itemref idref="a"/><itemref idref="b"/></spine></package>"#,
        &[
            ("one.xhtml", br##"<html><body><p id="note">First note</p>
              <p><a href="text/part%202.xhtml#note">Jump</a> <a href="text/part%202.xhtml">Chapter</a>
              <a href="https://example.org/one.xhtml#note">External</a></p></body></html>"##),
            ("text/part 2.xhtml",br##"<html><body><h2>Chapter Two</h2><p id="note">Second note</p>
              <p><a href="../one.xhtml#note">Back</a> <a href="#note">Local</a></p></body></html>"##),
        ],
    );
    for ext in ["html", "htmlz", "zip", "md"] {
        let dest = temp.path().join(format!("out.{ext}"));
        convert(&src, &dest).unwrap();
        let text = match ext {
            "htmlz" | "zip" => read_zip_string(&dest, "index.html"),
            _ => fs::read_to_string(&dest).unwrap(),
        };
        let target = |label: &str| {
            let href = if ext == "md" {
                text.split_once(&format!("[{label}]("))
                    .unwrap()
                    .1
                    .split_once(')')
                    .unwrap()
                    .0
            } else {
                text.split_once(&format!(">{label}</a>"))
                    .unwrap()
                    .0
                    .rsplit_once("href=\"")
                    .unwrap()
                    .1
                    .trim_end_matches('"')
            };
            let id = href
                .strip_prefix('#')
                .unwrap_or_else(|| panic!("{ext}: {href}"));
            let anchor = format!("id=\"{id}\"");
            assert_eq!(text.matches(&anchor).count(), 1, "{ext}: {text}");
            text.find(&anchor).unwrap()
        };
        assert!(target("Back") < text.find("First note").unwrap());
        assert!(target("Chapter") < text.find("Chapter Two").unwrap());
        assert!(target("Jump") > text.find("Chapter Two").unwrap());
        assert!(target("Jump") < text.find("Second note").unwrap());
        assert_eq!(target("Jump"), target("Local"));
        assert!(text.contains("https://example.org/one.xhtml#note"));
    }
}

#[test]
fn kepub_text_is_escaped_once_and_search_runs_on_original_unicode() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("guide.epub");
    write_epub(&src,
        r#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Fish &amp; Chips</dc:title></metadata><manifest><item id="c" href="ch.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/></spine></package>"#,
        &[("ch.xhtml",r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Literal &amp;amp;</title></head><body><p>Fish &amp; Chips. 6 &lt; 7 &gt; 3. Price &#163;4. &copy; İstanbul ẞ. Literal &amp;amp;.</p><p><a href="https://example.org/?a=1&amp;b=2">Click</a></p></body></html>"#.as_bytes())],
    );
    let out = dir.path().join("guide.kepub.epub");
    convert(&src, &out).unwrap();
    let expected = "Fish & Chips. 6 < 7 > 3. Price £4. © İstanbul ẞ. Literal &amp;.";
    let markup = read_zip_string(&out, "OEBPS/sec_0.xhtml");
    let doc = bindery_formats::parse_xml_dtd(&markup).unwrap();
    let text = doc
        .descendants()
        .filter(|n| n.is_text())
        .filter_map(|n| n.text())
        .collect::<String>();
    assert!(text.contains(expected), "{text}");
    assert_eq!(
        doc.descendants()
            .find(|n| n.has_tag_name("title"))
            .unwrap()
            .text(),
        Some("Literal &amp;")
    );
    assert_eq!(
        doc.descendants()
            .find(|n| n.tag_name().name() == "a")
            .unwrap()
            .attribute("href"),
        Some("https://example.org/?a=1&b=2")
    );
    let repeat = dir.path().join("repeat.kepub");
    convert_with_options(&out, &repeat, &Default::default()).unwrap();
    assert!(searchable_text(&repeat).unwrap().contains(expected));
    let opts = ConvertOptions {
        search_replace: vec![
            ("İstanbul".into(), "Byzantium".into()),
            ("ẞ".into(), "SS".into()),
        ],
        ..Default::default()
    };
    for ext in ["epub", "kepub", "txt"] {
        let path = dir.path().join(format!("search.{ext}"));
        convert_with_options(&src, &path, &opts).unwrap();
        let text = searchable_text(&path).unwrap();
        assert!(text.contains("Byzantium SS"), "{ext}: {text}");
    }
}

#[test]
fn tex_comparisons_survive_indexing_and_export() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("math.tex");
    fs::write(
        &src,
        r"\documentclass{article}
\begin{document}
The range is $x < 10$ and the limit is $y > 3$. Also $a<b$ and $c>d$. A \& B.

\emph{Small < large}
\begin{verbatim}
x < y && z > w
\end{verbatim}
\end{document}",
    )
    .unwrap();
    let check = |p: &Path| {
        let text = searchable_text(p).unwrap();
        assert!(
            text.contains("$x < 10$ and the limit is $y > 3$. Also $a<b$ and $c>d$. A & B."),
            "{text}"
        );
        assert!(
            text.contains("Small < large") && text.contains("x < y && z > w"),
            "{text}"
        );
    };
    check(&src);
    for ext in ["txt", "epub", "kepub"] {
        let out = dir.path().join(format!("out.{ext}"));
        convert(&src, &out).unwrap();
        if ext != "txt" {
            let text = read_zip_string(&out, "OEBPS/sec_0.xhtml");
            bindery_formats::parse_xml_dtd(&text).unwrap();
        }
        check(&out);
    }
}

#[test]
fn convert_to_kepub_emits_kobo_spans_and_roundtrips_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("book.epub");
    let kepub = dir.path().join("book.kepub.epub");
    sample_epub(&src);
    convert(&src, &kepub).unwrap();

    let mut z = ZipArchive::new(fs::File::open(&kepub).unwrap()).unwrap();
    let mut found_span = false;
    for i in 0..z.len() {
        let mut f = z.by_index(i).unwrap();
        let name = f.name().unwrap().into_owned();
        if name.ends_with(".xhtml") || name.ends_with(".html") {
            let mut s = String::new();
            f.read_to_string(&mut s).unwrap();
            if s.contains("koboSpan") {
                found_span = true;
            }
        }
    }
    assert!(
        found_span,
        "expected koboSpan markup in KEPUB conversion output"
    );
    let text = searchable_text(&kepub).unwrap();
    assert!(text.contains("brass lantern"));

    // Re-exporting an already-instrumented KEPUB with extra CSS must not double-wrap spans/IDs.
    let styled = dir.path().join("styled.kepub.epub");
    convert_with_options(
        &kepub,
        &styled,
        &ConvertOptions {
            extra_css: Some("body { margin: 0; }".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let mut sz = ZipArchive::new(fs::File::open(&styled).unwrap()).unwrap();
    let mut saw_styled = false;
    for i in 0..sz.len() {
        let mut f = sz.by_index(i).unwrap();
        let name = f.name().unwrap().into_owned();
        if (name.ends_with(".xhtml") || name.ends_with(".html"))
            && !name.ends_with("nav.xhtml")
            && !name.ends_with("toc.xhtml")
        {
            let mut s = String::new();
            f.read_to_string(&mut s).unwrap();
            if s.contains("book-columns") {
                saw_styled = true;
                assert_eq!(s.matches("id=\"book-columns\"").count(), 1, "{s}");
                assert_eq!(s.matches("id=\"kobo.1.1\"").count(), 1, "{s}");
                assert!(s.contains("margin: 0;"), "{s}");
            }
        }
    }
    assert!(saw_styled, "expected styled KEPUB chapter");
}

#[test]
fn epub_metadata_roundtrip_updates_fields_and_cover() {
    let dir = tempfile::tempdir().unwrap();
    let epub = dir.path().join("book.epub");
    sample_epub(&epub);
    let art = tiny_jpeg("New Title", "Jane Doe");
    edit_metadata(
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
    assert_eq!(meta.languages, vec!["fra"]);
    assert_eq!(meta.series.as_deref(), Some("Harbour Chronicles"));
    assert_eq!(meta.series_index, Some(2.5));
    assert_eq!(
        meta.identifiers.get("isbn").map(String::as_str),
        Some("9780156030304")
    );
    assert_eq!(meta.cover.as_deref(), Some(art.as_slice()));
}

#[test]
fn docx_convert_and_embedded_metadata_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("book.epub");
    let docx = dir.path().join("book.docx");
    sample_epub(&src);
    convert(&src, &docx).unwrap();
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
    assert_eq!(meta.publisher.as_deref(), Some("Doc Press"));
    assert_eq!(meta.tags, vec!["TagA", "TagB"]);
    assert_eq!(meta.cover.as_deref(), Some(art.as_slice()));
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
        assert_eq!(meta.publisher.as_deref(), Some("Kindle Press"), "{ext}");
    }
}

#[test]
fn pdf_fb2_rtf_pdb_embedded_metadata_roundtrips() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("book.epub");
    sample_epub(&src);

    let pdf = dir.path().join("book.pdf");
    sample_pdf(&pdf, "Harbour PDF Beacon");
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

    // PDF conversion works in both directions via ebook-rs.
    let out_pdf = dir.path().join("out.pdf");
    convert(&src, &out_pdf).unwrap();
    assert!(fs::read(&out_pdf).unwrap().starts_with(b"%PDF-"));
    let from_pdf_epub = dir.path().join("from_pdf.epub");
    convert(&pdf, &from_pdf_epub).unwrap();
    let from_pdf_txt = dir.path().join("from_pdf.txt");
    convert(&from_pdf_epub, &from_pdf_txt).unwrap();
    assert!(
        fs::read_to_string(&from_pdf_txt)
            .unwrap()
            .contains("Harbour PDF Beacon")
    );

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
    assert_eq!(fb2_meta.authors, vec!["Ada Lovelace"]);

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
    assert_eq!(rtf_meta.authors, vec!["RTF Author"]);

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
    let src = dir.path().join("book.epub");
    sample_epub(&src);
    convert(&src, &odt).unwrap();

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
    assert_eq!(meta.tags, vec!["One", "Two"]);
    assert_eq!(meta.languages, vec!["eng"]);
}

#[test]
fn searchable_text_extracts_body_from_epub_txt_and_pdf() {
    let dir = tempfile::tempdir().unwrap();
    let epub = dir.path().join("book.epub");
    sample_epub(&epub);
    let text = searchable_text(&epub).unwrap();
    assert!(text.contains("brass lantern"));
    assert!(text.contains("harbour pier"));

    let txt = dir.path().join("note.txt");
    fs::write(&txt, "Silver compass on deck.").unwrap();
    assert!(searchable_text(&txt).unwrap().contains("Silver compass"));

    let pdf = dir.path().join("doc.pdf");
    sample_pdf(&pdf, "Lighthouse signal on the coast");
    let pdf_text = searchable_text(&pdf).unwrap();
    assert!(pdf_text.contains("Lighthouse signal"), "{pdf_text}");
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
fn split_authors_identifiers_and_language_normalization_behave_like_calibre() {
    assert_eq!(
        split_authors("Ada Lovelace & Grace Hopper"),
        vec!["Ada Lovelace", "Grace Hopper"]
    );
    assert_eq!(
        split_identifier_pairs("isbn:9780143127741, url:https://a.example/x,y").unwrap(),
        vec![
            ("isbn".into(), "9780143127741".into()),
            ("url".into(), "https://a.example/x,y".into()),
        ]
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

    let fb2 = dir.path().join("book.fb2");
    convert(&src, &fb2).unwrap();
    let fbz = dir.path().join("book.fbz");
    {
        let mut z = ZipWriter::new(fs::File::create(&fbz).unwrap());
        // macOS Finder AppleDouble junk before the real .fb2 must be skipped by both metadata and conversion.
        z.start_file("__MACOSX/._book.fb2", SimpleFileOptions::default())
            .unwrap();
        z.write_all(&[0x00, 0x05, 0x16, 0x07, 0x00, 0x02]).unwrap();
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
    assert!(searchable_text(&fbz).unwrap().contains("brass lantern"));
    let fbz_txt = dir.path().join("fbz.txt");
    convert(&fbz, &fbz_txt).unwrap();
    assert!(
        fs::read_to_string(&fbz_txt)
            .unwrap()
            .contains("brass lantern")
    );

    for (ext, title) in [
        ("htmlz", "HTMLZ Title"),
        ("txtz", "TXTZ Title"),
        ("oebzip", "OEBZIP Title"),
    ] {
        let out = dir.path().join(format!("book.{ext}"));
        convert(&src, &out).unwrap();
        let cover = (ext == "oebzip").then(|| tiny_jpeg("OEB", "Author"));
        edit_library_metadata(
            &out,
            fields(&[("title", title), ("authors", "Archive Author")]),
            cover.as_deref().map(Some),
            MetadataTarget::Library,
        )
        .unwrap();
        let meta = read_metadata(&out).unwrap();
        assert_eq!(meta.title, title, "{ext}");
        assert_eq!(meta.authors, vec!["Archive Author"], "{ext}");
        if let Some(expected) = cover.as_deref() {
            assert_eq!(meta.cover.as_deref(), Some(expected), "{ext} cover");
            edit_library_metadata(&out, fields(&[]), Some(None), MetadataTarget::Library).unwrap();
            assert!(read_metadata(&out).unwrap().cover.is_none(), "{ext} remove");
        }
    }

    // Nested OEBPS/content.opf inside .oebzip is edited in place without creating a root metadata.opf.
    let nested_oeb = dir.path().join("nested.oebzip");
    {
        let mut z = ZipWriter::new(fs::File::create(&nested_oeb).unwrap());
        let o = SimpleFileOptions::default();
        z.start_file("OEBPS/content.opf", o).unwrap();
        z.write_all(br#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Old Nested</dc:title><dc:creator>Ada</dc:creator></metadata><manifest><item id="c" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/></spine></package>"#).unwrap();
        z.start_file("OEBPS/ch1.xhtml", o).unwrap();
        z.write_all(br#"<html xmlns="http://www.w3.org/1999/xhtml"><head/><body><p>Nested OEB text.</p></body></html>"#).unwrap();
        z.finish().unwrap();
    }
    edit_metadata(&nested_oeb, &fields(&[("title", "New Nested")]), None).unwrap();
    let nz = ZipArchive::new(fs::File::open(&nested_oeb).unwrap()).unwrap();
    assert!(
        nz.index_for_name("metadata.opf").is_none(),
        "must not inject shadow root metadata.opf"
    );
    let nested_meta = read_metadata(&nested_oeb).unwrap();
    assert_eq!(nested_meta.title, "New Nested");
    assert_eq!(nested_meta.authors, vec!["Ada"]);

    // Manifest-less nested <dc-metadata> .oebzip resolves cover relative to its OPF and reads back.
    let dc_oeb = dir.path().join("dc_nested.oebzip");
    {
        let mut z = ZipWriter::new(fs::File::create(&dc_oeb).unwrap());
        let o = SimpleFileOptions::default();
        z.start_file("OEBPS/content.opf", o).unwrap();
        z.write_all(br#"<package xmlns="http://www.idpf.org/2007/opf"><dc-metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:Title>Old DC</dc:Title></dc-metadata></package>"#).unwrap();
        z.finish().unwrap();
    }
    let dc_cover = tiny_jpeg("DC", "Author");
    edit_metadata(
        &dc_oeb,
        &fields(&[("title", "New DC")]),
        Some(Some(&dc_cover)),
    )
    .unwrap();
    let dc_meta = read_metadata(&dc_oeb).unwrap();
    assert_eq!(dc_meta.title, "New DC");
    assert_eq!(dc_meta.cover.as_deref(), Some(dc_cover.as_slice()));
}

#[test]
fn cbz_comic_extracts_first_page_as_cover_and_converts_to_epub() {
    let dir = tempfile::tempdir().unwrap();
    let cbz = dir.path().join("comic.cbz");
    let f = fs::File::create(&cbz).unwrap();
    let mut z = ZipWriter::new(f);
    let mut page01_bytes = Vec::new();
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
        if name == "page01.jpg" {
            page01_bytes = buf;
        }
    }
    z.finish().unwrap();

    let meta = read_metadata(&cbz).unwrap();
    assert_eq!(meta.cover.as_deref(), Some(page01_bytes.as_slice()));
    let epub = dir.path().join("comic.epub");
    convert(&cbz, &epub).unwrap();
    assert!(epub.is_file());
}

#[test]
fn standalone_opf_and_pdf_xmp_and_fb2_lang_behave_cleanly() {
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
    <dc:language>en</dc:language>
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
    assert_eq!(meta.languages, vec!["eng"]);
    assert_eq!(meta.series.as_deref(), Some("Classics"));
    assert_eq!(meta.series_index, Some(2.0));

    let fb2_lang = dir.path().join("lang.fb2");
    fs::write(
        &fb2_lang,
        r#"<?xml version="1.0" encoding="utf-8"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0">
  <description><title-info><book-title>Война и мир</book-title><lang>ru</lang></title-info></description>
  <body><section><title><p>Глава 1</p></title><p>Привет мир.</p></section></body>
</FictionBook>"#,
    )
    .unwrap();
    edit_metadata(&fb2_lang, &fields(&[("languages", "fr")]), None).unwrap();
    assert_eq!(read_metadata(&fb2_lang).unwrap().languages, vec!["fra"]);

    let pdf_path = dir.path().join("series.pdf");
    sample_pdf(&pdf_path, "Earthsea text");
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
    assert!(convert(&epub, &dir.path().join("out.kepub")).is_err());
}

#[test]
fn kfx_embedded_metadata_and_cover_full_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("book.epub");
    let kfx = dir.path().join("book.kfx");
    sample_epub(&src);
    convert(&src, &kfx).unwrap();
    assert_eq!(read_metadata(&kfx).unwrap().title, "Harbour Lantern");
    assert!(searchable_text(&kfx).unwrap().contains("brass lantern"));

    // 1. Add a new cover (book originally had no cover) + edit all supported fields.
    let cover_jpg = tiny_jpeg("Edited KFX", "Ada Lovelace");
    edit_metadata(
        &kfx,
        &fields(&[
            ("title", "Edited KFX Title"),
            ("authors", "Ada Lovelace & Grace Hopper"),
            ("comments", "A classic tale of lanterns and engines."),
            ("publisher", "Harbour Press"),
            ("pubdate", "2024-06-15T12:30:00+00:00"),
            ("languages", "fra, eng"),
            ("identifiers", "isbn:9780156030304, mobi-asin:B0KFXTEST1"),
        ]),
        Some(Some(&cover_jpg)),
    )
    .unwrap();

    let meta = read_metadata(&kfx).unwrap();
    assert_eq!(meta.title, "Edited KFX Title");
    assert_eq!(meta.authors, vec!["Ada Lovelace", "Grace Hopper"]);
    assert_eq!(
        meta.comments.as_deref(),
        Some("A classic tale of lanterns and engines.")
    );
    assert_eq!(meta.publisher.as_deref(), Some("Harbour Press"));
    assert!(
        meta.pubdate
            .as_deref()
            .is_some_and(|d| d.starts_with("2024-06-15")),
        "unexpected pubdate: {:?}",
        meta.pubdate
    );
    assert_eq!(meta.languages, vec!["fra"]);
    assert_eq!(
        meta.identifiers.get("mobi-asin").map(String::as_str),
        Some("B0KFXTEST1")
    );
    assert_eq!(meta.cover.as_deref(), Some(cover_jpg.as_slice()));
    assert_eq!(
        bindery_formats::kfx_metadata::cover_key(&kfx),
        Some(("B0KFXTEST1".to_owned(), "PDOC".to_owned()))
    );

    // ebook-rs still opens the edited KFX cleanly, preserves body text, and sees the cover.
    let book = bindery_formats::ebook_rs::Book::from_file(&kfx).unwrap();
    assert_eq!(book.metadata().title, "Edited KFX Title");
    assert_eq!(
        book.metadata().creators,
        vec!["Ada Lovelace", "Grace Hopper"]
    );
    let body = searchable_text(&kfx).unwrap();
    assert!(body.contains("brass lantern"), "body text lost: {body}");
    assert!(book.cover_image().is_some());

    // 2. Replace existing cover with a PNG, and edit via edit_library_metadata (ignoring unsupported keys).
    let mut cover_png = Vec::new();
    image::RgbImage::from_pixel(24, 32, image::Rgb([10, 140, 200]))
        .write_to(
            &mut std::io::Cursor::new(&mut cover_png),
            image::ImageFormat::Png,
        )
        .unwrap();
    edit_library_metadata(
        &kfx,
        fields(&[
            ("title", "Replaced Cover KFX"),
            ("series", "Ignored Series"),
            ("identifiers", "isbn:9780156030304"),
        ]),
        Some(Some(&cover_png)),
        MetadataTarget::Library,
    )
    .unwrap();
    let meta2 = read_metadata(&kfx).unwrap();
    assert_eq!(meta2.title, "Replaced Cover KFX");
    assert_eq!(meta2.cover.as_deref(), Some(cover_png.as_slice()));
    // Existing ASIN preserved when identifiers has no asin/mobi-asin.
    assert_eq!(
        meta2.identifiers.get("mobi-asin").map(String::as_str),
        Some("B0KFXTEST1")
    );

    // 3. Remove cover and clear pubdate via 0101 sentinel.
    edit_metadata(
        &kfx,
        &fields(&[("pubdate", "0101-01-01T00:00:00+00:00")]),
        Some(None),
    )
    .unwrap();
    let meta3 = read_metadata(&kfx).unwrap();
    assert!(meta3.cover.is_none(), "expected cover removed");
    assert!(meta3.pubdate.is_none(), "expected pubdate cleared");
    let book3 = bindery_formats::ebook_rs::Book::from_file(&kfx).unwrap();
    assert!(book3.cover_image().is_none());
    assert!(searchable_text(&kfx).unwrap().contains("brass lantern"));

    // 4. Editing a DRM-free KFX whose comments contain DRM-like words succeeds (no false positive).
    edit_metadata(
        &kfx,
        &fields(&[(
            "comments",
            "Discusses $DRM, DRM_V1, DRM_V2, and kfx_drm in plain prose.",
        )]),
        None,
    )
    .unwrap();
    edit_metadata(
        &kfx,
        &fields(&[("title", "Still Editable After Prose")]),
        None,
    )
    .unwrap();
    let meta4 = read_metadata(&kfx).unwrap();
    assert_eq!(meta4.title, "Still Editable After Prose");
    assert!(meta4.comments.as_deref().unwrap_or("").contains("kfx_drm"));

    // 5. Reject unknown field on direct edit_metadata.
    assert!(edit_metadata(&kfx, &fields(&[("series", "Unsupported")]), None).is_err());

    // 6. Clearing KFX title must not resurrect ebook-rs synthetic placeholder titles.
    edit_metadata(&kfx, &fields(&[("title", "")]), None).unwrap();
    let cleared = read_metadata(&kfx).unwrap();
    assert_ne!(cleared.title, "Amazon KFX Publication");
}

#[test]
fn kfx_edit_rejects_drm_without_modifying_file() {
    let dir = tempfile::tempdir().unwrap();
    let drmion = dir.path().join("locked.kfx");
    let orig_drmion = b"\xeaDRMION\xee\x00\x01\x02\x03encrypted payload".to_vec();
    fs::write(&drmion, &orig_drmion).unwrap();
    assert!(edit_metadata(&drmion, &fields(&[("title", "Hack")]), None).is_err());
    assert_eq!(fs::read(&drmion).unwrap(), orig_drmion);

    // Valid CONT container whose ENTY payload starts with DRMION magic.
    let cont_drm = dir.path().join("cont_drm.kfx");
    let mut enty_drmion = Vec::new();
    enty_drmion.extend_from_slice(b"ENTY\x01\x00\x0a\x00\x00\x00");
    enty_drmion.extend_from_slice(b"\xeaDRMION\xee\x00\x01\x02\x03encrypted");
    let mut drmion_entry = Vec::new();
    drmion_entry.extend_from_slice(&348u32.to_le_bytes()); // entity_id
    drmion_entry.extend_from_slice(&490u32.to_le_bytes()); // type_id
    drmion_entry.extend_from_slice(&0u64.to_le_bytes()); // offset
    drmion_entry.extend_from_slice(&(enty_drmion.len() as u64).to_le_bytes()); // length
    let drmion_hdr_len = 18u32 + drmion_entry.len() as u32;
    let mut orig_cont = Vec::new();
    orig_cont.extend_from_slice(b"CONT\x01\x00");
    orig_cont.extend_from_slice(&drmion_hdr_len.to_le_bytes());
    orig_cont.extend_from_slice(&0u32.to_le_bytes());
    orig_cont.extend_from_slice(&0u32.to_le_bytes());
    orig_cont.extend_from_slice(&drmion_entry);
    orig_cont.extend_from_slice(&enty_drmion);
    fs::write(&cont_drm, &orig_cont).unwrap();
    let cont_err = edit_metadata(&cont_drm, &fields(&[("title", "Hack")]), None).unwrap_err();
    assert!(
        cont_err.contains("DRM"),
        "expected DRM rejection on in-container DRMION edit, got: {cont_err}"
    );
    assert_eq!(fs::read(&cont_drm).unwrap(), orig_cont);
    let cont_conv_err = convert(&cont_drm, &dir.path().join("cont_drm.txt")).unwrap_err();
    assert!(
        cont_conv_err.contains("encrypted"),
        "expected encrypted rejection on in-container DRMION convert, got: {cont_conv_err}"
    );
    assert!(searchable_text(&cont_drm).is_err());

    // Valid CONT container whose ENTY header declares bcDRMScheme (symbol 411) = 1.
    let mut drm_enty = Vec::new();
    // ENTY v1, header_len = 22 (10 + 12 bytes Ion struct {410: 0, 411: 1})
    drm_enty.extend_from_slice(b"ENTY\x01\x00\x16\x00\x00\x00");
    drm_enty.extend_from_slice(b"\xe0\x01\x00\xea\xd7\x03\x9a\x20\x03\x9b\x21\x01");
    drm_enty.extend_from_slice(b"opaque");
    let mut dir_entry = Vec::new();
    dir_entry.extend_from_slice(&348u32.to_le_bytes()); // entity_id
    dir_entry.extend_from_slice(&490u32.to_le_bytes()); // type_id
    dir_entry.extend_from_slice(&0u64.to_le_bytes()); // offset
    dir_entry.extend_from_slice(&(drm_enty.len() as u64).to_le_bytes()); // length
    let header_len = 18u32 + dir_entry.len() as u32;
    let mut scheme_cont = Vec::new();
    scheme_cont.extend_from_slice(b"CONT\x01\x00");
    scheme_cont.extend_from_slice(&header_len.to_le_bytes());
    scheme_cont.extend_from_slice(&0u32.to_le_bytes());
    scheme_cont.extend_from_slice(&0u32.to_le_bytes());
    scheme_cont.extend_from_slice(&dir_entry);
    scheme_cont.extend_from_slice(&drm_enty);
    let scheme_path = dir.path().join("drm_scheme.kfx");
    fs::write(&scheme_path, &scheme_cont).unwrap();
    let err = edit_metadata(&scheme_path, &fields(&[("title", "Hack")]), None).unwrap_err();
    assert!(
        err.contains("DRM"),
        "expected DRM rejection on edit, got: {err}"
    );
    assert_eq!(fs::read(&scheme_path).unwrap(), scheme_cont);
    let conv_err = convert(&scheme_path, &dir.path().join("drm_scheme.txt")).unwrap_err();
    assert!(
        conv_err.contains("encrypted"),
        "expected encrypted KFX conversion rejection, got: {conv_err}"
    );
    assert!(searchable_text(&scheme_path).is_err());
}

#[test]
fn azw4_embedded_pdf_unwraps_for_conversion_and_fts() {
    let dir = tempfile::tempdir().unwrap();
    let pdf = dir.path().join("inner.pdf");
    sample_pdf(&pdf, "Print Replica Prose");
    let pdf_bytes = fs::read(&pdf).unwrap();

    let build_azw4 = |encrypted: bool| {
        let mut rec0 = vec![0u8; 248];
        rec0[0..2].copy_from_slice(&1u16.to_be_bytes());
        if encrypted {
            rec0[12..14].copy_from_slice(&2u16.to_be_bytes());
        }
        rec0[16..20].copy_from_slice(b"MOBI");
        rec0[20..24].copy_from_slice(&232u32.to_be_bytes());
        build_pdb(b"", *b"BOOKMOBI", &[&rec0, &pdf_bytes])
    };

    let azw4 = dir.path().join("replica.azw4");
    fs::write(&azw4, build_azw4(false)).unwrap();
    let out_txt = dir.path().join("replica.txt");
    convert(&azw4, &out_txt).unwrap();
    let txt = fs::read_to_string(&out_txt).unwrap();
    assert!(
        txt.contains("Print Replica Prose"),
        "unexpected text: {txt:?}"
    );
    assert!(
        searchable_text(&azw4)
            .unwrap()
            .contains("Print Replica Prose")
    );

    let locked = dir.path().join("locked.azw4");
    fs::write(&locked, build_azw4(true)).unwrap();
    let err = convert(&locked, &dir.path().join("locked.txt")).unwrap_err();
    assert!(
        err.contains("encrypted"),
        "expected encrypted rejection: {err}"
    );

    // Raw-PDF .azw4 falls back to pdf_metadata::read, matching open_azw4.
    edit_metadata(
        &pdf,
        &fields(&[("title", "Raw Replica Title"), ("authors", "Ada Lovelace")]),
        None,
    )
    .unwrap();
    let raw_azw4 = dir.path().join("raw_pdf.azw4");
    fs::copy(&pdf, &raw_azw4).unwrap();
    let raw_meta = read_metadata(&raw_azw4).unwrap();
    assert_eq!(raw_meta.title, "Raw Replica Title");
    assert_eq!(raw_meta.authors, vec!["Ada Lovelace"]);
}

#[test]
fn huff_cdic_mobi_decompresses_for_conversion_and_fts() {
    let dir = tempfile::tempdir().unwrap();
    let mut huff = vec![0u8; 1048 + 256];
    huff[..8].copy_from_slice(b"HUFF\0\0\0\x18");
    huff[8..12].copy_from_slice(&24u32.to_be_bytes());
    huff[12..16].copy_from_slice(&1048u32.to_be_bytes());
    for i in 0..256 {
        let entry = if i == 128 { 9u32 } else { 0xff88 };
        huff[24 + 4 * i..28 + 4 * i].copy_from_slice(&entry.to_be_bytes());
    }
    huff[1112..1116].copy_from_slice(&256u32.to_be_bytes());
    huff[1116..1120].copy_from_slice(&259u32.to_be_bytes());

    let mut cdic = b"CDIC\0\0\0\x10\0\0\0\x04\0\0\0\x02".to_vec();
    cdic.extend([0; 8]);
    let mut len = 0u32;
    for (i, phrase) in [
        b"\xfe\xfd".as_slice(),
        b"<html><body><p>HUFF CDIC beacon text.</p>".as_slice(),
        b"<p>Second phrase.</p>".as_slice(),
        b"</body></html>".as_slice(),
    ]
    .into_iter()
    .enumerate()
    {
        let offset = (cdic.len() - 16) as u16;
        cdic[16 + 2 * i..18 + 2 * i].copy_from_slice(&offset.to_be_bytes());
        let mut size = phrase.len() as u16;
        if i != 0 {
            len += phrase.len() as u32;
            size |= 0x8000;
        }
        cdic.extend(size.to_be_bytes());
        cdic.extend(phrase);
    }
    let mut header = vec![0u8; 248];
    header[..2].copy_from_slice(b"DH"); // 0x4448 = 17480 HUFF/CDIC
    header[4..8].copy_from_slice(&len.to_be_bytes());
    header[8..10].copy_from_slice(&1u16.to_be_bytes());
    header[16..20].copy_from_slice(b"MOBI");
    header[20..24].copy_from_slice(&232u32.to_be_bytes());
    header[28..32].copy_from_slice(&65001u32.to_be_bytes());
    header[112..116].copy_from_slice(&2u32.to_be_bytes());
    header[116..120].copy_from_slice(&2u32.to_be_bytes());

    let file = build_pdb(
        b"",
        *b"BOOKMOBI",
        &[&header, &[0xff, 0x80, 0], &huff, &cdic],
    );

    let mobi = dir.path().join("huff.mobi");
    fs::write(&mobi, &file).unwrap();
    let txt_path = dir.path().join("huff.txt");
    convert(&mobi, &txt_path).unwrap();
    let txt = fs::read_to_string(&txt_path).unwrap();
    assert!(txt.contains("HUFF CDIC beacon text."), "got: {txt:?}");
    assert!(searchable_text(&mobi).unwrap().contains("Second phrase."));
}

#[test]
fn remove_paragraph_spacing_injects_margin_collapse_css_before_user_css() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("book.epub");
    sample_epub(&src);
    let dst = dir.path().join("collapsed.epub");
    convert_with_options(
        &src,
        &dst,
        &ConvertOptions {
            remove_paragraph_spacing: true,
            extra_css: Some("p { color: navy; }".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let mut zip = zip::ZipArchive::new(fs::File::open(&dst).unwrap()).unwrap();
    let mut found_css = String::new();
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).unwrap();
        let name = entry.name().unwrap().into_owned();
        if name.ends_with(".xhtml") || name.ends_with(".html") || name.ends_with(".css") {
            std::io::Read::read_to_string(&mut entry, &mut found_css).unwrap();
        }
    }
    let collapse_pos = found_css
        .find("margin-top: 0; margin-bottom: 0; text-indent: 1.5em;")
        .expect("expected paragraph margin collapse CSS");
    let user_pos = found_css
        .find("color: navy;")
        .expect("expected user extra_css preserved");
    assert!(
        collapse_pos < user_pos,
        "margin-collapse rule must precede user extra_css so user rules win"
    );
}

#[test]
fn docx_and_odt_extract_embedded_covers_and_input_aliases_work() {
    let dir = tempfile::tempdir().unwrap();
    let cover = tiny_jpeg("Cover", "Author");
    let other = tiny_jpeg("Other", "Author");

    // DOCX with only unreferenced word/media/* (no OPC thumbnail or w:drawing) does NOT guess arbitrary covers (Calibre parity).
    let unreferenced_docx = dir.path().join("unreferenced_media.docx");
    write_zip(
        &unreferenced_docx,
        &[
            (
                "[Content_Types].xml",
                br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#,
            ),
            (
                "_rels/.rels",
                br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#,
            ),
            (
                "word/document.xml",
                br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Macro word prose</w:t></w:r></w:p></w:body></w:document>"#,
            ),
            ("word/media/cover.jpg", &cover),
        ],
    );
    assert_eq!(read_metadata(&unreferenced_docx).unwrap().cover, None);

    // DOCX with a qualifying w:drawing image extracts it as cover.
    let docx = dir.path().join("media.docx");
    write_zip(
        &docx,
        &[
            (
                "[Content_Types].xml",
                br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#,
            ),
            (
                "_rels/.rels",
                br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rDoc" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
            ),
            (
                "word/_rels/document.xml.rels",
                br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rCov" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/cover.jpg"/></Relationships>"#,
            ),
            (
                "word/document.xml",
                br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:body><w:p><w:r><w:drawing><a:blip r:embed="rCov"/></w:drawing><w:t>Macro word prose</w:t></w:r></w:p></w:body></w:document>"#,
            ),
            ("word/media/image1.jpg", &other),
            ("word/media/cover.jpg", &cover),
        ],
    );
    let docx_meta = read_metadata(&docx).unwrap();
    assert_eq!(docx_meta.cover.as_deref(), Some(cover.as_slice()));

    // .docm alias reads metadata, edits metadata/cover in place, and converts cleanly.
    let docm = dir.path().join("macro.docm");
    fs::copy(&docx, &docm).unwrap();
    assert_eq!(
        read_metadata(&docm).unwrap().cover.as_deref(),
        Some(cover.as_slice())
    );
    edit_library_metadata(
        &docm,
        fields(&[("title", "Macro Book"), ("authors", "Grace Hopper")]),
        Some(Some(&other)),
        MetadataTarget::Library,
    )
    .unwrap();
    let docm_meta = read_metadata(&docm).unwrap();
    assert_eq!(docm_meta.title, "Macro Book");
    assert_eq!(docm_meta.authors, vec!["Grace Hopper"]);
    assert_eq!(docm_meta.cover.as_deref(), Some(other.as_slice()));
    let docm_txt = dir.path().join("docm.txt");
    convert(&docm, &docm_txt).unwrap();
    assert!(
        fs::read_to_string(&docm_txt)
            .unwrap()
            .contains("Macro word prose")
    );

    // ODT extracts cover from Pictures/ (preferring cover-named image) or Thumbnails/thumbnail.png.
    let odt = dir.path().join("pics.odt");
    write_zip(
        &odt,
        &[
            ("Pictures/a.jpg", &other),
            ("Pictures/my_cover.jpg", &cover),
        ],
    );
    assert_eq!(
        read_metadata(&odt).unwrap().cover.as_deref(),
        Some(cover.as_slice())
    );

    // Additional HTML and plain-text input aliases work end-to-end.
    for (ext, body, needle) in [
        (
            "shtm",
            "<html lang=\"fr\"><body><p>Bonjour shtm</p></body></html>",
            "Bonjour shtm",
        ),
        (
            "shtml",
            "<html lang=\"de\"><body><p>Hallo shtml</p></body></html>",
            "Hallo shtml",
        ),
        (
            "xhtm",
            "<html lang=\"es\"><body><p>Hola xhtm</p></body></html>",
            "Hola xhtm",
        ),
        ("text", "Plain text alias body.", "Plain text alias body."),
    ] {
        assert!(INPUT_FORMATS.contains(&ext), "missing alias {ext}");
        let p = dir.path().join(format!("sample.{ext}"));
        fs::write(&p, body).unwrap();
        let out = dir.path().join(format!("sample_{ext}.txt"));
        convert(&p, &out).unwrap();
        assert!(fs::read_to_string(&out).unwrap().contains(needle));
    }
    assert_eq!(
        read_metadata(&dir.path().join("sample.shtm"))
            .unwrap()
            .languages,
        vec!["fra"]
    );
}

#[test]
fn dual_mobi_read_uses_kf8_utf8_and_cover_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let cover = tiny_jpeg("KF8 Cover", "Author");

    let build_header = |codec: u32, title: &[u8], first_img: u32, exth_entries: &[(u32, &[u8])]| {
        let mut exth = b"EXTH\0\0\0\0\0\0\0\0".to_vec();
        exth[8..12].copy_from_slice(&(exth_entries.len() as u32).to_be_bytes());
        for (id, val) in exth_entries {
            exth.extend_from_slice(&id.to_be_bytes());
            exth.extend_from_slice(&((val.len() + 8) as u32).to_be_bytes());
            exth.extend_from_slice(val);
        }
        while !exth.len().is_multiple_of(4) {
            exth.push(0);
        }
        let exth_len = exth.len() as u32;
        exth[4..8].copy_from_slice(&exth_len.to_be_bytes());

        let mut rec = vec![0u8; 248];
        rec[0..2].copy_from_slice(&1u16.to_be_bytes());
        rec[16..20].copy_from_slice(b"MOBI");
        rec[20..24].copy_from_slice(&232u32.to_be_bytes());
        rec[28..32].copy_from_slice(&codec.to_be_bytes());
        rec[108..112].copy_from_slice(&first_img.to_be_bytes());
        rec[128..132].copy_from_slice(&0x40u32.to_be_bytes());
        rec.extend_from_slice(&exth);
        let title_off = rec.len() as u32;
        rec[84..88].copy_from_slice(&title_off.to_be_bytes());
        rec[88..92].copy_from_slice(&(title.len() as u32).to_be_bytes());
        rec.extend_from_slice(title);
        rec
    };

    // Record 0: CP1252 MOBI6 pointing EXTH 121 to record 2 (preceded by BOUNDARY at record 1).
    let rec0 = build_header(
        1252,
        b"Lodz?",
        u32::MAX,
        &[(121, &2u32.to_be_bytes()), (100, b"Author One")],
    );
    let rec1 = b"BOUNDARY".to_vec();
    // Record 2: UTF-8 KF8 header with true Unicode title and cover at record 3.
    let rec2 = build_header(
        65001,
        "Łódź — Chronicle".as_bytes(),
        3,
        &[(201, &0u32.to_be_bytes()), (101, b"KF8 Press")],
    );

    let mut file = vec![0u8; 78 + 4 * 8];
    file[60..68].copy_from_slice(b"BOOKMOBI");
    file[76..78].copy_from_slice(&4u16.to_be_bytes());
    for (i, rec) in [&rec0, &rec1, &rec2, &cover].into_iter().enumerate() {
        let off = file.len() as u32;
        file[78 + 8 * i..82 + 8 * i].copy_from_slice(&off.to_be_bytes());
        file.extend_from_slice(rec);
    }

    let path = dir.path().join("dual.azw3");
    fs::write(&path, &file).unwrap();
    let meta = read_metadata(&path).unwrap();
    assert_eq!(meta.title, "Łódź — Chronicle");
    assert_eq!(meta.publisher.as_deref(), Some("KF8 Press"));
    assert_eq!(meta.cover.as_deref(), Some(cover.as_slice()));
}

#[test]
fn fb2_preserves_png_cover_verbatim_with_dtd_and_odt_preserves_meta_comments() {
    let dir = tempfile::tempdir().unwrap();
    let mut png = Vec::new();
    let img = image::RgbImage::from_pixel(4, 4, image::Rgb([12, 34, 56]));
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();

    let fb2 = dir.path().join("book.fb2");
    fs::write(
        &fb2,
        concat!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>",
            "<!DOCTYPE FictionBook>",
            "<FictionBook xmlns=\"http://www.gribuser.ru/xml/fictionbook/2.0\">",
            "<description><title-info><book-title>Before</book-title></title-info></description>",
            "<body><section><p>Prose</p></section></body></FictionBook>"
        ),
    )
    .unwrap();
    edit_metadata(&fb2, &fields(&[("title", "After")]), Some(Some(&png))).unwrap();
    let fb2_xml = fs::read_to_string(&fb2).unwrap();
    assert!(fb2_xml.contains("content-type=\"image/png\""));
    let meta = read_metadata(&fb2).unwrap();
    assert_eq!(meta.title, "After");
    assert_eq!(meta.cover.as_deref(), Some(png.as_slice()));

    let odt = dir.path().join("commented.odt");
    {
        let mut z = zip::ZipWriter::new(fs::File::create(&odt).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        z.start_file("meta.xml", o).unwrap();
        z.write_all(concat!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>",
            "<office:document-meta xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" ",
            "xmlns:meta=\"urn:oasis:names:tc:opendocument:xmlns:meta:1.0\" ",
            "xmlns:dc=\"http://purl.org/dc/elements/1.1/\" office:version=\"1.3\">",
            "<office:meta><!-- keep this note --><dc:title>Old</dc:title></office:meta>",
            "</office:document-meta>"
        ).as_bytes())
        .unwrap();
        z.finish().unwrap();
    }
    edit_metadata(&odt, &fields(&[("title", "New")]), None).unwrap();
    let mut z = zip::ZipArchive::new(fs::File::open(&odt).unwrap()).unwrap();
    let mut meta_xml = String::new();
    std::io::Read::read_to_string(&mut z.by_name("meta.xml").unwrap(), &mut meta_xml).unwrap();
    assert!(
        meta_xml.contains("<!-- keep this note -->"),
        "expected XML comment preserved in ODT meta.xml: {meta_xml}"
    );
    assert_eq!(read_metadata(&odt).unwrap().title, "New");
}

#[test]
fn convert_with_options_author_ampersand_fb2_png_id_and_odt_dtd() {
    let dir = tempfile::tempdir().unwrap();

    // 1. convert_with_options preserves literal '&' in author, keeps <head/> + extra_css valid XML,
    //    and avoids double-wrapping or space-eating on pre-kepubified .epub -> .kepub.
    let epub = dir.path().join("pub.epub");
    {
        let mut z = zip::ZipWriter::new(fs::File::create(&epub).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        for (name, body) in [
            ("mimetype", b"application/epub+zip".as_slice()),
            (
                "META-INF/container.xml",
                br#"<container><rootfile full-path="OPS/content.opf"/></container>"#,
            ),
            (
                "OPS/content.opf",
                br#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Orig</dc:title></metadata><manifest><item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/><item id="c" href="c.xhtml" media-type="application/xhtml+xml"/><item id="c2" href="c2.xhtml" media-type="application/xhtml+xml"/><item id="c3" href="c3.xhtml" media-type="application/xhtml+xml"/></manifest><spine toc="ncx"><itemref idref="c"/><itemref idref="c2"/><itemref idref="c3"/></spine></package>"#,
            ),
            ("OPS/toc.ncx", br#"<ncx/>"#),
            (
                "OPS/c.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><head id="h" /><body><p>Hello world. Second sentence.</p></body></html>"#,
            ),
            (
                "OPS/c2.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><HEAD><title>Upper</title></HEAD ><body><p>Upper head chapter.</p></body></html>"#,
            ),
            (
                "OPS/c3.xhtml",
                br#"<?xml version="1.0" encoding="utf-8"?><!DOCTYPE html [ <!ENTITY note "ok"> ]><body><p>Preamble body fragment.</p></body>"#,
            ),
        ] {
            z.start_file(name, o).unwrap();
            z.write_all(body).unwrap();
        }
        z.finish().unwrap();
    }
    let kepub = dir.path().join("pub.kepub.epub");
    convert_with_options(
        &epub,
        &kepub,
        &ConvertOptions {
            author: Some("Strunk & White".into()),
            extra_css: Some("div > p { content: \"a & b\"; }".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        read_metadata(&kepub).unwrap().authors,
        vec!["Strunk & White"]
    );

    // Pre-kepubified .epub stored with .epub extension must not double-wrap or eat spaces.
    let as_epub = dir.path().join("stored_kepub.epub");
    fs::copy(&kepub, &as_epub).unwrap();
    let re_kepub = dir.path().join("re.kepub.epub");
    convert_with_options(
        &as_epub,
        &re_kepub,
        &ConvertOptions {
            extra_css: Some("body { margin: 0; }".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let mut rz = ZipArchive::new(fs::File::open(&re_kepub).unwrap()).unwrap();
    let mut chap_count = 0usize;
    let mut saw_second_sentence = false;
    for i in 0..rz.len() {
        let mut f = rz.by_index(i).unwrap();
        let name = f.name().unwrap().into_owned();
        if name.ends_with(".xhtml") && !name.ends_with("nav.xhtml") {
            let mut xml = String::new();
            f.read_to_string(&mut xml).unwrap();
            if xml.contains("book-columns") {
                chap_count += 1;
                bindery_formats::parse_xml_dtd(&xml).expect("valid KEPUB XHTML");
                assert_eq!(xml.matches("id=\"book-columns\"").count(), 1, "{xml}");
                assert_eq!(xml.matches("id=\"kobo.1.1\"").count(), 1, "{xml}");
                if xml.contains(" Second sentence.") {
                    saw_second_sentence = true;
                }
            }
        }
    }
    assert_eq!(chap_count, 3);
    assert!(saw_second_sentence);

    // Explicit parser dispatch: CBZ with readme.txt + '&' filename, MD vs TXT, TXT->KEPUB CSS.
    let cbz = dir.path().join("comic.cbz");
    let page_jpg = tiny_jpeg("Page", "Artist");
    {
        let mut z = ZipWriter::new(fs::File::create(&cbz).unwrap());
        let o = SimpleFileOptions::default();
        z.start_file("readme.txt", o).unwrap();
        z.write_all(b"Credits only").unwrap();
        z.start_file("01 & cover.jpg", o).unwrap();
        z.write_all(&page_jpg).unwrap();
        z.finish().unwrap();
    }
    assert_eq!(
        read_metadata(&cbz).unwrap().cover.as_deref(),
        Some(page_jpg.as_slice())
    );
    let md = dir.path().join("bold.md");
    fs::write(&md, "Plain **bold** text.").unwrap();
    let md_html = dir.path().join("bold.html");
    convert(&md, &md_html).unwrap();
    assert!(
        fs::read_to_string(&md_html)
            .unwrap()
            .contains("<strong>bold</strong>")
    );
    let txt_kepub = dir.path().join("txt_css.kepub.epub");
    let plain = dir.path().join("note.txt");
    fs::write(&plain, "# Literal heading line").unwrap();
    convert_with_options(
        &plain,
        &txt_kepub,
        &ConvertOptions {
            extra_css: Some("div > p { content: \"a & b\"; }".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let mut tz = ZipArchive::new(fs::File::open(&txt_kepub).unwrap()).unwrap();
    for i in 0..tz.len() {
        let mut f = tz.by_index(i).unwrap();
        let name = f.name().unwrap().into_owned();
        if name.ends_with(".xhtml") && !name.ends_with("nav.xhtml") {
            let mut xml = String::new();
            f.read_to_string(&mut xml).unwrap();
            bindery_formats::parse_xml_dtd(&xml).expect("valid TXT->KEPUB XHTML");
            assert!(xml.contains("div > p { content: \"a & b\"; }"), "{xml}");
            assert!(xml.contains("# Literal heading line"), "{xml}");
        }
    }

    // 2. FB2 replacing .jpg cover with PNG allocates .png ID and drops stale .jpg binary;
    //    publish-info-only edit preserves comments inside <title-info>.
    let jpg = tiny_jpeg("Old", "Author");
    let mut png = Vec::new();
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(4, 4, image::Rgb([1, 2, 3])))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let fb2 = dir.path().join("swap.fb2");
    fs::write(
        &fb2,
        concat!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>",
            "<FictionBook xmlns=\"http://www.gribuser.ru/xml/fictionbook/2.0\">",
            "<description><title-info><!-- keep ti comment --><book-title>Swap</book-title></title-info></description>",
            "<body><section><p>Text</p></section></body></FictionBook>"
        ),
    )
    .unwrap();
    edit_metadata(&fb2, &fields(&[("publisher", "Only Pub")]), None).unwrap();
    assert!(
        fs::read_to_string(&fb2)
            .unwrap()
            .contains("<!-- keep ti comment -->")
    );
    edit_metadata(&fb2, &fields(&[]), Some(Some(&jpg))).unwrap();
    assert!(
        fs::read_to_string(&fb2)
            .unwrap()
            .contains("calibre-cover-0.jpg")
    );
    edit_metadata(&fb2, &fields(&[]), Some(Some(&png))).unwrap();
    let after_swap = fs::read_to_string(&fb2).unwrap();
    assert!(after_swap.contains("calibre-cover-0.png"));
    assert!(!after_swap.contains("calibre-cover-0.jpg"));
    assert_eq!(
        read_metadata(&fb2).unwrap().cover.as_deref(),
        Some(png.as_slice())
    );

    // 3. ODT with <!DOCTYPE> in meta.xml parses and edits cleanly.
    let odt_dtd = dir.path().join("dtd.odt");
    {
        let mut z = zip::ZipWriter::new(fs::File::create(&odt_dtd).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        z.start_file("meta.xml", o).unwrap();
        z.write_all(concat!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>",
            "<!DOCTYPE office:document-meta>",
            "<office:document-meta xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" ",
            "xmlns:meta=\"urn:oasis:names:tc:opendocument:xmlns:meta:1.0\" ",
            "xmlns:dc=\"http://purl.org/dc/elements/1.1/\">",
            "<office:meta><dc:title>Legacy ODT</dc:title></office:meta>",
            "</office:document-meta>"
        ).as_bytes()).unwrap();
        z.finish().unwrap();
    }
    assert_eq!(read_metadata(&odt_dtd).unwrap().title, "Legacy ODT");
    edit_metadata(&odt_dtd, &fields(&[("title", "Updated ODT")]), None).unwrap();
    assert_eq!(read_metadata(&odt_dtd).unwrap().title, "Updated ODT");
}

#[test]
fn epub_dtd_cdata_fb2_shared_cover_odt_ids_docx_orphan_and_huff_trailers() {
    let dir = tempfile::tempdir().unwrap();

    // 1. EPUB edit_metadata with internal DTD entity and adjacent text+CDATA does not corrupt OPF.
    let epub = dir.path().join("dtd_cdata.epub");
    let opf = concat!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>",
        "<!DOCTYPE package [ <!ENTITY pub \"Acme\"> <!ENTITY auth \"Jane\"> ]>",
        "<package xmlns=\"http://www.idpf.org/2007/opf\" version=\"2.0\">",
        "<metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">",
        "<dc:title>Old Title</dc:title>",
        "<dc:creator>&auth; Doe</dc:creator>",
        "<dc:publisher>&pub; Press</dc:publisher>",
        "<dc:description>Intro <![CDATA[<b>old</b>]]> tail</dc:description>",
        "</metadata><manifest/><spine/></package>"
    );
    write_epub(&epub, opf, &[]);
    edit_metadata(
        &epub,
        &fields(&[
            ("authors", "New Author"),
            ("publisher", "New Press"),
            ("comments", "Clean description"),
        ]),
        None,
    )
    .unwrap();
    let meta = read_metadata(&epub).unwrap();
    assert_eq!(meta.authors, vec!["New Author"]);
    assert_eq!(meta.publisher.as_deref(), Some("New Press"));
    assert_eq!(meta.comments.as_deref(), Some("Clean description"));
    let edited_opf = read_zip_string(&epub, "content.opf");
    assert!(edited_opf.contains("<!ENTITY pub \"Acme\">"));
    assert!(edited_opf.contains("<!ENTITY auth \"Jane\">"));
    assert!(!edited_opf.contains("CDATA"));

    // 2. FB2 keeps body-referenced binary intact on both cover replacement and cover removal.
    let jpg = tiny_jpeg("Body", "Author");
    let png = png_bytes(4, 4);
    let fb2 = dir.path().join("shared.fb2");
    use base64::Engine as _;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&jpg);
    let shared_fb2 = format!(
        concat!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>",
            "<FictionBook xmlns=\"http://www.gribuser.ru/xml/fictionbook/2.0\" xmlns:l=\"http://www.w3.org/1999/xlink\">",
            "<description><title-info><book-title>Shared</book-title>",
            "<coverpage><image l:href=\"#shared.jpg\"/></coverpage></title-info></description>",
            "<body><section><image l:href=\"#shared.jpg\"/><p>Prose</p></section></body>",
            "<binary id=\"shared.jpg\" content-type=\"image/jpeg\">{b64}</binary></FictionBook>"
        ),
        b64 = b64
    );
    fs::write(&fb2, &shared_fb2).unwrap();
    edit_metadata(&fb2, &fields(&[]), Some(Some(&png))).unwrap();
    let after_replace = fs::read_to_string(&fb2).unwrap();
    assert!(
        after_replace.contains("id=\"shared.jpg\""),
        "body image binary must stay intact on cover replacement"
    );
    assert!(after_replace.contains("calibre-cover-0.png"));
    assert_eq!(
        read_metadata(&fb2).unwrap().cover.as_deref(),
        Some(png.as_slice())
    );
    // Removing cover when coverpage points back to shared.jpg also preserves shared.jpg.
    fs::write(&fb2, &shared_fb2).unwrap();
    edit_metadata(&fb2, &fields(&[]), Some(None)).unwrap();
    let after_remove = fs::read_to_string(&fb2).unwrap();
    assert!(after_remove.contains("id=\"shared.jpg\""));
    assert!(read_metadata(&fb2).unwrap().cover.is_none());

    // 3. ODT clears <dc:identifier> when clearing identifiers and preserves ZIP comment/order.
    let odt = dir.path().join("ids.odt");
    {
        let mut z = zip::ZipWriter::new(fs::File::create(&odt).unwrap());
        z.set_raw_comment(b"odt-comment".to_vec().into_boxed_slice())
            .unwrap();
        let o = zip::write::SimpleFileOptions::default();
        z.start_file(
            "mimetype",
            o.compression_method(zip::CompressionMethod::Stored),
        )
        .unwrap();
        z.write_all(b"application/vnd.oasis.opendocument.text")
            .unwrap();
        z.start_file("meta.xml", o).unwrap();
        z.write_all(
            concat!(
                "<?xml version=\"1.0\" encoding=\"utf-8\"?>",
                "<office:document-meta xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" ",
                "xmlns:meta=\"urn:oasis:names:tc:opendocument:xmlns:meta:1.0\" ",
                "xmlns:dc=\"http://purl.org/dc/elements/1.1/\">",
                "<office:meta><dc:title>Book</dc:title><dc:identifier>isbn:9780140449136</dc:identifier></office:meta>",
                "</office:document-meta>"
            )
            .as_bytes(),
        )
        .unwrap();
        z.start_file("content.xml", o).unwrap();
        z.write_all(b"<office:document-content/>").unwrap();
        z.finish().unwrap();
    }
    assert_eq!(
        read_metadata(&odt)
            .unwrap()
            .identifiers
            .get("isbn")
            .map(String::as_str),
        Some("9780140449136")
    );
    edit_metadata(&odt, &fields(&[("identifiers", "")]), None).unwrap();
    assert!(read_metadata(&odt).unwrap().identifiers.is_empty());
    let z = zip::ZipArchive::new(fs::File::open(&odt).unwrap()).unwrap();
    assert_eq!(z.comment(), b"odt-comment");
    let names: Vec<_> = z.file_names().map(|n| n.unwrap().into_owned()).collect();
    assert_eq!(names, vec!["mimetype", "meta.xml", "content.xml"]);

    // 4. DOCX removes orphaned thumbnail part and [Content_Types].xml override on format swap/removal.
    let docx = dir.path().join("thumb.docx");
    {
        let mut z = zip::ZipWriter::new(fs::File::create(&docx).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        z.start_file("_rels/.rels", o).unwrap();
        z.write_all(br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#).unwrap();
        z.start_file("[Content_Types].xml", o).unwrap();
        z.write_all(
            br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#,
        )
        .unwrap();
        z.finish().unwrap();
    }
    edit_metadata(&docx, &fields(&[]), Some(Some(&jpg))).unwrap();
    edit_metadata(&docx, &fields(&[]), Some(Some(&png))).unwrap();
    {
        let mut z = zip::ZipArchive::new(fs::File::open(&docx).unwrap()).unwrap();
        assert!(z.index_for_name("docProps/calibre-cover.png").is_some());
        assert!(z.index_for_name("docProps/calibre-cover.jpg").is_none());
        let mut ct = String::new();
        std::io::Read::read_to_string(&mut z.by_name("[Content_Types].xml").unwrap(), &mut ct)
            .unwrap();
        assert!(!ct.contains("calibre-cover.jpg"));
    }
    edit_metadata(&docx, &fields(&[]), Some(None)).unwrap();
    {
        let mut z = zip::ZipArchive::new(fs::File::open(&docx).unwrap()).unwrap();
        assert!(z.index_for_name("docProps/calibre-cover.png").is_none());
        let mut ct = String::new();
        std::io::Read::read_to_string(&mut z.by_name("[Content_Types].xml").unwrap(), &mut ct)
            .unwrap();
        assert!(!ct.contains("calibre-cover.png"));
    }

    // 5. strip_mobi_trailers rejects empty, unterminated, zero-length, and overlong varint entries.
    assert_eq!(bindery_formats::huff::strip_mobi_trailers(b"", 2), None);
    assert_eq!(
        bindery_formats::huff::strip_mobi_trailers(b"\x01\x02\x03\x04", 2),
        None
    );
    assert_eq!(
        bindery_formats::huff::strip_mobi_trailers(b"abc\x80", 2),
        None
    );
    assert_eq!(
        bindery_formats::huff::strip_mobi_trailers(b"abc\x80\x01", 2),
        None
    );
    assert_eq!(
        bindery_formats::huff::strip_mobi_trailers(b"abc\x80\x00\x02", 2),
        None
    );
    assert_eq!(
        bindery_formats::huff::strip_mobi_trailers(b"abc\x80\x02", 2),
        Some(b"abc".as_slice())
    );
    assert_eq!(
        bindery_formats::huff::strip_mobi_trailers(b"abc\x00\x82", 2),
        Some(b"abc".as_slice())
    );

    // 6. HTML/HTMLZ/ZIP receive extra_css, UTF-16/UTF-8 BOM txt/md decode cleanly,
    //    and lowercase oebps/ EPUB assets export & replace in OEB directories cleanly.
    let epub_oeb = dir.path().join("lower_oebps.epub");
    {
        let mut z = zip::ZipWriter::new(fs::File::create(&epub_oeb).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        for (name, body) in [
            ("mimetype", b"application/epub+zip".as_slice()),
            (
                "META-INF/container.xml",
                br#"<container><rootfile full-path="oebps/content.opf"/></container>"#,
            ),
            (
                "oebps/content.opf",
                br#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Lower</dc:title></metadata><manifest><item id="css" href="style.css" media-type="text/css"/><item id="c" href="c.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/></spine></package>"#,
            ),
            ("oebps/style.css", b"p { color: black; }"),
            (
                "oebps/c.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><link rel="stylesheet" href="style.css"/></head><body><p>Body prose.</p></body></html>"#,
            ),
        ] {
            z.start_file(name, o).unwrap();
            z.write_all(body).unwrap();
        }
        z.finish().unwrap();
    }
    let html_out = dir.path().join("styled.html");
    let htmlz_out = dir.path().join("styled.htmlz");
    let css_opts = ConvertOptions {
        extra_css: Some("p { letter-spacing: 0.05em; } </style><script>x</script>".into()),
        ..Default::default()
    };
    convert_with_options(&epub_oeb, &html_out, &css_opts).unwrap();
    let html_str = fs::read_to_string(&html_out).unwrap();
    assert!(html_str.contains("letter-spacing: 0.05em;"), "{html_str}");
    assert!(!html_str.contains("</style><script>"), "{html_str}");
    convert_with_options(&epub_oeb, &htmlz_out, &css_opts).unwrap();
    let mut hz = ZipArchive::new(fs::File::open(&htmlz_out).unwrap()).unwrap();
    let mut hz_css = String::new();
    hz.by_name("style.css")
        .unwrap()
        .read_to_string(&mut hz_css)
        .unwrap();
    assert!(hz_css.contains("letter-spacing: 0.05em;"), "{hz_css}");

    let oeb_dir = dir.path().join("lower.oeb");
    convert(&epub_oeb, &oeb_dir).unwrap();
    assert!(oeb_dir.join("style.css").is_file());
    convert(&epub_oeb, &oeb_dir).expect("re-exporting OEB with lowercase oebps/ must succeed");
    let oebzip_out = dir.path().join("lower.oebzip");
    convert(&epub_oeb, &oebzip_out).unwrap();
    let oz = ZipArchive::new(fs::File::open(&oebzip_out).unwrap()).unwrap();
    assert!(oz.index_for_name("style.css").is_some());
    assert!(oz.index_for_name("oebps/style.css").is_none());
    let kepub_oeb = dir.path().join("lower.kepub.epub");
    convert(&epub_oeb, &kepub_oeb).unwrap();
    let kz = ZipArchive::new(fs::File::open(&kepub_oeb).unwrap()).unwrap();
    assert!(kz.index_for_name("OEBPS/style.css").is_some());
    assert!(kz.index_for_name("oebps/style.css").is_none());

    // 7. MOBI/AZW3 receive extra_css via linked stylesheet; non-CSS RB does not leak <style>.
    let mobi_css = dir.path().join("styled.mobi");
    convert_with_options(&epub_oeb, &mobi_css, &css_opts).unwrap();
    let mobi_book = bindery_formats::ebook_rs::Book::from_file(&mobi_css).unwrap();
    let mobi_html = &mobi_book.sections()[0].raw_html;
    assert!(mobi_html.contains("letter-spacing: 0.05em;"), "{mobi_html}");
    assert!(!mobi_html.contains("</style><script>"), "{mobi_html}");

    let rb_out = dir.path().join("clean.rb");
    let plain_src = dir.path().join("plain_rb.txt");
    fs::write(&plain_src, "Rocket eBook paragraph.").unwrap();
    convert_with_options(&plain_src, &rb_out, &css_opts).unwrap();
    let rb_book = bindery_formats::ebook_rs::Book::from_file(&rb_out).unwrap();
    assert!(
        !rb_book.sections()[0].raw_html.contains("letter-spacing"),
        "non-CSS RB must not leak extra_css into body"
    );

    // 8. Non-UTF-8 windows-1251 FB2 and iso-8859-1 HTML decode without U+FFFD corruption,
    //    and HTML5 omitted </head> does not duplicate <head>.
    let win1251_fb2 = dir.path().join("cyrillic.fb2");
    let (cp1251, _, _) = encoding_rs::WINDOWS_1251.encode(
        "<?xml version=\"1.0\" encoding=\"windows-1251\"?>\
         <FictionBook xmlns=\"http://www.gribuser.ru/xml/fictionbook/2.0\">\
         <description><title-info><book-title>Маяк</book-title></title-info></description>\
         <body><section><p>Привет мир</p></section></body></FictionBook>",
    );
    fs::write(&win1251_fb2, cp1251.as_ref()).unwrap();
    assert!(
        searchable_text(&win1251_fb2)
            .unwrap()
            .contains("Привет мир")
    );

    let latin1_html = dir.path().join("latin1.html");
    let (iso, _, _) = encoding_rs::WINDOWS_1252.encode(
        "<html><head><meta charset=\"iso-8859-1\" content=\"a > b\"><script src=\"a.js\"/><title>Café</title><p>naïve résumé</p></html>",
    );
    fs::write(&latin1_html, iso.as_ref()).unwrap();
    assert!(
        searchable_text(&latin1_html)
            .unwrap()
            .contains("naïve résumé")
    );
    let html5_epub = dir.path().join("html5_head.epub");
    convert_with_options(&latin1_html, &html5_epub, &css_opts).unwrap();
    let mut h5z = ZipArchive::new(fs::File::open(&html5_epub).unwrap()).unwrap();
    for i in 0..h5z.len() {
        let mut f = h5z.by_index(i).unwrap();
        let name = f.name().unwrap().into_owned();
        if name.ends_with(".xhtml") && !name.ends_with("nav.xhtml") {
            let mut xml = String::new();
            f.read_to_string(&mut xml).unwrap();
            assert_eq!(xml.matches("<head").count(), 1, "{xml}");
            assert_eq!(xml.matches("</head>").count(), 1, "{xml}");
            assert!(xml.contains("content=\"a > b\""), "{xml}");
            assert!(xml.contains("letter-spacing: 0.05em;"), "{xml}");
        }
    }

    // Uppercase <HTML>/<BODY> + extra_css with CDATA-needing CSS stays valid KEPUB XML.
    let upper_html = dir.path().join("upper.html");
    fs::write(
        &upper_html,
        "<HTML><head><title>Upper</title></head><BODY><p>Hello uppercase.</p></BODY></HTML>",
    )
    .unwrap();
    let upper_kepub = dir.path().join("upper.kepub.epub");
    convert_with_options(
        &upper_html,
        &upper_kepub,
        &ConvertOptions {
            extra_css: Some("div > p { content: \"a & b\"; }".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let mut ukz = ZipArchive::new(fs::File::open(&upper_kepub).unwrap()).unwrap();
    for i in 0..ukz.len() {
        let mut f = ukz.by_index(i).unwrap();
        let name = f.name().unwrap().into_owned();
        if name.ends_with(".xhtml") && !name.ends_with("nav.xhtml") {
            let mut xml = String::new();
            f.read_to_string(&mut xml).unwrap();
            bindery_formats::parse_xml_dtd(&xml).expect("valid uppercase HTML->KEPUB XHTML");
            assert!(xml.contains("div > p { content: \"a & b\"; }"), "{xml}");
        }
    }

    let utf16_txt = dir.path().join("utf16.txt");
    let mut u16_bytes = vec![0xFF, 0xFE];
    for unit in "UTF-16 lighthouse prose.".encode_utf16() {
        u16_bytes.extend_from_slice(&unit.to_le_bytes());
    }
    fs::write(&utf16_txt, u16_bytes).unwrap();
    assert!(
        searchable_text(&utf16_txt)
            .unwrap()
            .contains("UTF-16 lighthouse prose.")
    );
    let bom_md = dir.path().join("bom.md");
    fs::write(
        &bom_md,
        b"\xEF\xBB\xBF---\ntitle: BOM Frontmatter Title\n---\n\nMarkdown body line.\n",
    )
    .unwrap();
    assert_eq!(
        read_metadata(&bom_md).unwrap().title,
        "BOM Frontmatter Title"
    );
}

#[test]
fn unicode_pdf_export_preserves_cjk_japanese_arabic_and_images() {
    let dir = tempfile::tempdir().unwrap();
    let txt = dir.path().join("multilingual.txt");
    fs::write(
        &txt,
        "Original: 静水流深 — 春の雨\n\nArabic: مرحبا بالعالم\n\nTurkish: İstanbul & Straße\n",
    )
    .unwrap();
    let pdf = dir.path().join("multilingual.pdf");
    convert(&txt, &pdf).unwrap();
    let extracted = searchable_text(&pdf).unwrap();
    assert!(extracted.contains("静水流深"), "lost CJK: {extracted}");
    assert!(extracted.contains("春の雨"), "lost Japanese: {extracted}");
    assert!(extracted.contains("مرحبا"), "lost Arabic: {extracted}");
    assert!(extracted.contains("İstanbul"), "lost Turkish: {extracted}");
    assert!(
        !extracted.contains("????"),
        "unexpected ? fallback: {extracted}"
    );

    // PDF-to-PDF conversion must also preserve readable CJK/Japanese text instead of '?'.
    let pdf2 = dir.path().join("roundtrip.pdf");
    convert_with_options(&pdf, &pdf2, &ConvertOptions::default()).unwrap();
    let extracted2 = searchable_text(&pdf2).unwrap();
    assert!(
        extracted2.contains("静水流深"),
        "PDF->PDF lost CJK: {extracted2}"
    );
    assert!(
        extracted2.contains("春の雨"),
        "PDF->PDF lost Japanese: {extracted2}"
    );
    assert!(
        !extracted2.contains("????"),
        "PDF->PDF corrupted to ?: {extracted2}"
    );
}

#[test]
fn htmlz_txtz_covers_epub_self_closing_crlf_txt_opf_safety_fb2_and_turkish_regressions() {
    let dir = tempfile::tempdir().unwrap();

    // 1. HTMLZ cover add/replace/remove survive conversion without resurrecting stale cover.jpg.
    let mut red_jpg = Vec::new();
    image::RgbImage::from_pixel(12, 16, image::Rgb([200, 20, 20]))
        .write_to(
            &mut std::io::Cursor::new(&mut red_jpg),
            image::ImageFormat::Jpeg,
        )
        .unwrap();
    let mut blue_png = Vec::new();
    image::RgbImage::from_pixel(12, 16, image::Rgb([20, 40, 220]))
        .write_to(
            &mut std::io::Cursor::new(&mut blue_png),
            image::ImageFormat::Png,
        )
        .unwrap();
    let htmlz = dir.path().join("book.htmlz");
    {
        let mut z = zip::ZipWriter::new(fs::File::create(&htmlz).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        z.start_file("index.html", o).unwrap();
        z.write_all(b"<html><body><p>Hello HTMLZ</p></body></html>")
            .unwrap();
        z.start_file("cover.jpg", o).unwrap();
        z.write_all(&red_jpg).unwrap();
        z.finish().unwrap();
    }
    // Replace cover.jpg with blue PNG, then convert to EPUB and verify new cover wins.
    edit_metadata(&htmlz, &BTreeMap::new(), Some(Some(&blue_png))).unwrap();
    let epub_replaced = dir.path().join("replaced.epub");
    convert(&htmlz, &epub_replaced).unwrap();
    let cov_after_replace = read_metadata(&epub_replaced).unwrap().cover.unwrap();
    let img_replaced = image::load_from_memory(&cov_after_replace)
        .unwrap()
        .to_rgb8();
    assert!(
        img_replaced.get_pixel(6, 8).0[2] > 180,
        "expected blue cover"
    );
    // Remove cover from HTMLZ, then convert to EPUB and verify old cover is NOT resurrected.
    edit_metadata(&htmlz, &BTreeMap::new(), Some(None)).unwrap();
    let epub_removed = dir.path().join("removed.epub");
    convert(&htmlz, &epub_removed).unwrap();
    assert!(read_metadata(&epub_removed).unwrap().cover.is_none());

    // 2. Replacing a .png cover in an EPUB with JPEG bytes exports with image/jpeg MIME.
    let png_epub = dir.path().join("png_cov.epub");
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/harbour.epub"),
        &png_epub,
    )
    .unwrap();
    edit_metadata(&png_epub, &BTreeMap::new(), Some(Some(&red_jpg))).unwrap();
    let reexported = dir.path().join("reexported.epub");
    convert_with_options(&png_epub, &reexported, &ConvertOptions::default()).unwrap();
    let mut z = ZipArchive::new(fs::File::open(&reexported).unwrap()).unwrap();
    let opf_path = bindery_formats::epub_package_path(&mut z).unwrap();
    let mut opf_xml = String::new();
    z.by_name(&opf_path)
        .unwrap()
        .read_to_string(&mut opf_xml)
        .unwrap();
    assert!(
        opf_xml.contains("media-type=\"image/jpeg\""),
        "cover MIME must match JPEG bytes: {opf_xml}"
    );
    assert!(
        !opf_xml.contains("cover1.png"),
        "misnamed .png cover must be aligned: {opf_xml}"
    );

    // 3. Self-closing <dc:title/> + title_sort and <meta property="belongs-to-collection"/> + series_index edit cleanly.
    let self_close_epub = dir.path().join("self_close.epub");
    write_epub(
        &self_close_epub,
        r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="u">urn:uuid:sc</dc:identifier><dc:title/><dc:language>en</dc:language><meta property="belongs-to-collection"/><meta property="dcterms:modified">2026-01-01T00:00:00Z</meta></metadata><manifest><item id="c" href="c.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/></spine></package>"#,
        &[(
            "c.xhtml",
            br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>x</title></head><body><p>Body</p></body></html>"#,
        )],
    );
    edit_metadata(
        &self_close_epub,
        &BTreeMap::from([
            ("title".into(), "Expanded Title".into()),
            ("title_sort".into(), "Title, Expanded".into()),
            ("series".into(), "Saga".into()),
            ("series_index".into(), "2".into()),
        ]),
        None,
    )
    .unwrap();
    let sc_meta = read_metadata(&self_close_epub).unwrap();
    assert_eq!(sc_meta.title, "Expanded Title");
    assert_eq!(sc_meta.title_sort.as_deref(), Some("Title, Expanded"));
    assert_eq!(sc_meta.series.as_deref(), Some("Saga"));
    assert_eq!(sc_meta.series_index, Some(2.0));

    // 4. CRLF .txt preserves distinct paragraphs instead of collapsing into one <p>.
    let crlf_txt = dir.path().join("crlf.txt");
    fs::write(
        &crlf_txt,
        "Paragraph one.\r\n\r\nParagraph two.\r\n\r\nParagraph three.\r\n",
    )
    .unwrap();
    let crlf_html = dir.path().join("crlf.html");
    convert(&crlf_txt, &crlf_html).unwrap();
    let crlf_out = fs::read_to_string(&crlf_html).unwrap();
    assert!(
        crlf_out.matches("<p>").count() >= 3,
        "CRLF paragraphs collapsed: {crlf_out}"
    );

    // 5. Turkish 'İ' / German 'ẞ' in <title>, non-ASCII FB2 pub_date, and multibyte EPUB3 preamble never panic.
    let tr_epub = dir.path().join("turkish.epub");
    write_epub(
        &tr_epub,
        r##"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="u">urn:uuid:tr</dc:identifier><dc:title>İstanbul</dc:title><dc:date>昭和60年</dc:date><dc:language>tr</dc:language><meta property="belongs-to-collection" id="c1">Bosphorus</meta><meta refines="#c1" property="collection-type">series</meta><meta refines="#c1" property="group-position">4</meta></metadata><manifest><item id="c" href="c.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/></spine></package>"##,
        &[(
            "c.xhtml",
            "<!-- 日本語 --><html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>İstanbul</title></head><body><p>İstanbul ve Straße.</p></body></html>".as_bytes(),
        )],
    );
    let tr_fb2 = dir.path().join("turkish.fb2");
    let tr_epub2 = dir.path().join("turkish_out.epub");
    convert(&tr_epub, &tr_fb2).unwrap();
    convert_with_options(&tr_epub, &tr_epub2, &ConvertOptions::default()).unwrap();
    let tr_meta = read_metadata(&tr_epub2).unwrap();
    assert_eq!(tr_meta.series.as_deref(), Some("Bosphorus"));
    assert_eq!(tr_meta.series_index, Some(4.0));

    // 6. FB2 cover and inline image survive conversion to non-EPUB targets (HTMLZ & EPUB).
    use base64::Engine as _;
    let b64_cov = base64::engine::general_purpose::STANDARD.encode(&red_jpg);
    let fb2_img = dir.path().join("illus.fb2");
    fs::write(
        &fb2_img,
        format!(
            r##"<?xml version="1.0" encoding="utf-8"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0" xmlns:l="http://www.w3.org/1999/xlink">
  <description><title-info><book-title>Illustrated</book-title><coverpage><image l:href="#cov.jpg"/></coverpage></title-info></description>
  <body><section><p>Caption</p><image l:href="#cov.jpg"/></section></body>
  <binary id="cov.jpg" content-type="image/jpeg">{b64_cov}</binary>
</FictionBook>"##
        ),
    )
    .unwrap();
    let fb2_epub = dir.path().join("illus.epub");
    convert(&fb2_img, &fb2_epub).unwrap();
    assert!(
        read_metadata(&fb2_epub).unwrap().cover.is_some(),
        "FB2 cover must survive conversion"
    );

    // 7. Standalone .opf only bundles manifest-referenced local assets, ignoring unrelated sibling files.
    let opf_dir = dir.path().join("opf_safe");
    fs::create_dir_all(&opf_dir).unwrap();
    fs::write(opf_dir.join("secret.txt"), "do not bundle").unwrap();
    fs::write(
        opf_dir.join("ch%201.xhtml"),
        r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>1</title></head><body><p>OPF prose</p></body></html>"#,
    )
    .unwrap();
    let opf_file = opf_dir.join("book.opf");
    fs::write(
        &opf_file,
        r#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Safe OPF</dc:title><dc:identifier id="u">urn:uuid:opf</dc:identifier></metadata><manifest><item id="c1" href="ch%25201.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#,
    )
    .unwrap();
    let opf_epub = dir.path().join("from_opf.epub");
    convert(&opf_file, &opf_epub).unwrap();
    assert!(searchable_text(&opf_epub).unwrap().contains("OPF prose"));
    let oz = ZipArchive::new(fs::File::open(&opf_epub).unwrap()).unwrap();
    assert!(
        oz.index_for_name("secret.txt").is_none()
            && oz.index_for_name("OEBPS/secret.txt").is_none(),
        "standalone .opf must not slurp unrelated sibling files"
    );

    // 8. Whole-library Markdown includes each book's title.
    let md = bindery_formats::annotations::to_markdown(
        "Library annotations",
        &[
            bindery_formats::annotations::ExtractedAnnotation {
                kind: bindery_formats::annotations::AnnotationKind::Highlight,
                text: "Quote A".into(),
                note: String::new(),
                color: None,
                location: String::new(),
                author: None,
                timestamp: None,
                book_title: Some("Book Alpha".into()),
                book_author: None,
                calibre_highlight: None,
            },
            bindery_formats::annotations::ExtractedAnnotation {
                kind: bindery_formats::annotations::AnnotationKind::Highlight,
                text: "Quote B".into(),
                note: String::new(),
                color: None,
                location: String::new(),
                author: None,
                timestamp: None,
                book_title: Some("Book Beta".into()),
                book_author: None,
                calibre_highlight: None,
            },
        ],
    );
    assert!(md.contains("## Book Alpha"), "{md}");
    assert!(md.contains("## Book Beta"), "{md}");
}

#[test]
fn working_tree_bug_regressions_covers_pdf_doctype_opf_and_extz() {
    use base64::Engine as _;
    let dir = tempfile::tempdir().unwrap();

    // 1. Repeated FB2 -> EPUB conversion deterministically preserves the cover (no AHashMap loss).
    let red_jpg = solid_image(12, 16, [200, 30, 30], image::ImageFormat::Jpeg);
    let b64_cov = base64::engine::general_purpose::STANDARD.encode(&red_jpg);
    let fb2_path = dir.path().join("repeat.fb2");
    fs::write(
        &fb2_path,
        format!(
            r##"<?xml version="1.0" encoding="utf-8"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0" xmlns:l="http://www.w3.org/1999/xlink">
  <description><title-info><book-title>Repeat</book-title><coverpage><image l:href="#cov.jpg"/></coverpage></title-info></description>
  <body><section><p>Body text</p><image l:href="#cov.jpg"/></section></body>
  <binary id="cov.jpg" content-type="image/jpeg">{b64_cov}</binary>
</FictionBook>"##
        ),
    )
    .unwrap();
    for i in 0..12 {
        let epub_out = dir.path().join(format!("repeat_{i}.epub"));
        convert(&fb2_path, &epub_out).unwrap();
        assert!(
            read_metadata(&epub_out).unwrap().cover.is_some(),
            "FB2->EPUB cover lost on iteration {i}"
        );
    }
    // Non-EPUB export (HTMLZ) still mirrors OEBPS/images/* cleanly.
    let fb2_htmlz = dir.path().join("repeat.htmlz");
    convert(&fb2_path, &fb2_htmlz).unwrap();
    assert!(fs::metadata(&fb2_htmlz).unwrap().len() > 0);

    // 2. Extensionless cover in dotted directory (`dir.v1/cover`) aligns extension without corrupting "discover".
    let extless_epub = dir.path().join("extless.epub");
    write_epub(
        &extless_epub,
        r#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Extless</dc:title><dc:identifier id="u">urn:uuid:ex1</dc:identifier><dc:language>en</dc:language><meta name="cover" content="cov"/></metadata><manifest><item id="cov" href="dir.v1/cover" media-type="image/jpeg"/><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#,
        &[
            ("dir.v1/cover", &red_jpg),
            (
                "ch1.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>1</title></head><body><p>We will discover the cover today.</p><img alt="discover" src="dir.v1/cover"/></body></html>"#,
            ),
        ],
    );
    let extless_out = dir.path().join("extless_out.epub");
    convert_with_options(&extless_epub, &extless_out, &ConvertOptions::default()).unwrap();
    let txt = searchable_text(&extless_out).unwrap();
    assert!(
        txt.contains("discover the cover today"),
        "prose corrupted: {txt}"
    );
    assert!(!txt.contains("cover.jpg"), "prose leaked cover.jpg: {txt}");

    // 3. Leading multibyte comment before <!DOCTYPE html> does not duplicate DOCTYPE,
    //    and search_replace introducing Turkish 'İ' is sanitized before export.
    let dt_epub = dir.path().join("doctype_tr.epub");
    write_epub(
        &dt_epub,
        r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>DT</dc:title><dc:identifier id="u">urn:uuid:dt1</dc:identifier><dc:language>en</dc:language></metadata><manifest><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#,
        &[(
            "ch1.xhtml",
            "<!-- 日本語コメント --><!DOCTYPE html><html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>CITY</title></head><body><p>CITY</p></body></html>".as_bytes(),
        )],
    );
    let dt_out = dir.path().join("doctype_tr_out.epub");
    convert_with_options(
        &dt_epub,
        &dt_out,
        &ConvertOptions {
            search_replace: vec![("CITY".into(), "İstanbul".into())],
            ..Default::default()
        },
    )
    .unwrap();
    let mut z = ZipArchive::new(fs::File::open(&dt_out).unwrap()).unwrap();
    for i in 0..z.len() {
        let mut entry = z.by_index(i).unwrap();
        let name = entry.name().unwrap().into_owned();
        if name.ends_with(".xhtml") && !name.contains("nav") {
            let mut s = String::new();
            entry.read_to_string(&mut s).unwrap();
            let count = s.to_ascii_lowercase().matches("<!doctype").count();
            assert!(count <= 1, "duplicate DOCTYPE in {name}: {s}");
        }
    }

    // 4. UTF-16LE standalone .opf opens and converts cleanly.
    let opf_dir = dir.path().join("utf16_opf");
    fs::create_dir_all(&opf_dir).unwrap();
    fs::write(
        opf_dir.join("ch1.xhtml"),
        r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>1</title></head><body><p>UTF-16 OPF prose</p></body></html>"#,
    )
    .unwrap();
    let opf_utf16_src = r#"<?xml version="1.0" encoding="utf-16"?><package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>UTF16 Book</dc:title><dc:identifier id="u">urn:uuid:u16</dc:identifier></metadata><manifest><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#;
    let mut opf_u16 = vec![0xFFu8, 0xFE];
    for u in opf_utf16_src.encode_utf16() {
        opf_u16.extend_from_slice(&u.to_le_bytes());
    }
    let opf_path = opf_dir.join("book.opf");
    fs::write(&opf_path, &opf_u16).unwrap();
    let opf_epub = dir.path().join("utf16_opf.epub");
    convert(&opf_path, &opf_epub).unwrap();
    assert!(
        searchable_text(&opf_epub)
            .unwrap()
            .contains("UTF-16 OPF prose")
    );

    // 5. HTMLZ cover removal/replacement preserves nested `images/cover.png` inline image.
    let blue_png = png_bytes(8, 8);
    let htmlz = dir.path().join("nested_img.htmlz");
    write_zip(
        &htmlz,
        &[
            (
                "index.html",
                b"<html><body><img src=\"images/cover.png\"/></body></html>",
            ),
            ("cover.jpg", &red_jpg),
            ("images/cover.png", &blue_png),
        ],
    );
    edit_metadata(&htmlz, &BTreeMap::new(), Some(None)).unwrap();
    let hz = ZipArchive::new(fs::File::open(&htmlz).unwrap()).unwrap();
    assert!(
        hz.index_for_name("cover.jpg").is_none(),
        "top-level cover.jpg must be removed"
    );
    assert!(
        hz.index_for_name("images/cover.png").is_some(),
        "nested images/cover.png inline image must be preserved"
    );
}

#[test]
fn calibre_parity_conversion_options_pdf_css_search_replace_and_kepub() {
    let dir = tempfile::tempdir().unwrap();

    // 1. Pure RTL paragraph + mixed inline/block HTML + optional PDF header & page numbers.
    let html_src = dir.path().join("rtl_mixed.html");
    fs::write(
        &html_src,
        "<html><head><title>RTL Book</title></head><body>\
         <div>Intro line<p>Nested paragraph</p></div>\
         <p>مرحبا بالعالم</p>\
         </body></html>",
    )
    .unwrap();
    // Default PDF export: NO forced "Page 1 of" footer.
    let pdf_default = dir.path().join("default.pdf");
    convert_with_options(
        &html_src,
        &pdf_default,
        &ConvertOptions {
            pdf_margin_left: Some(60.0),
            pdf_margin_right: Some(48.0),
            pdf_margin_top: Some(54.0),
            pdf_margin_bottom: Some(50.0),
            ..Default::default()
        },
    )
    .unwrap();
    let def_txt = searchable_text(&pdf_default).unwrap();
    assert!(def_txt.contains("Intro line"), "{def_txt}");
    assert!(def_txt.contains("Nested paragraph"), "{def_txt}");
    assert!(def_txt.contains("مرحبا"), "{def_txt}");
    assert!(
        !def_txt.contains("Page 1 of"),
        "default PDF should not stamp page numbers unless requested: {def_txt}"
    );

    // With pdf_page_numbers + pdf_header_template: both appear.
    let pdf_decorated = dir.path().join("decorated.pdf");
    convert_with_options(
        &html_src,
        &pdf_decorated,
        &ConvertOptions {
            pdf_page_numbers: true,
            pdf_header_template: Some("<p>Header: _TITLE_ (_PAGENUM_/_TOTAL_PAGES_)</p>".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let dec_txt = searchable_text(&pdf_decorated).unwrap();
    assert!(dec_txt.contains("Header: RTL Book"), "{dec_txt}");
    assert!(dec_txt.contains("Page 1 of 1"), "{dec_txt}");

    // 2. (?m) search_replace, remove_at_page_rules, remove_widows_and_orphans, and kepub_prefer_justification.
    let styled_epub = dir.path().join("styled.epub");
    write_epub(
        &styled_epub,
        r#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Styled</dc:title><dc:identifier id="u">urn:uuid:st1</dc:identifier><dc:language>en</dc:language></metadata><manifest><item id="css" href="style.css" media-type="text/css"/><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#,
        &[
            (
                "style.css",
                b"@page { margin: 1cm; @top-center { content: \"H\"; } }\np { widows: 3; orphans: 2; color: navy; }\n",
            ),
            (
                "ch1.xhtml",
                b"<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>1</title><link rel=\"stylesheet\" href=\"style.css\"/><style>@page { padding: 4pt; } div { orphans: 4; margin: 0; }</style></head><body>\n<p style=\"widows: 2; font-size: 1em\">FIRSTLINE</p>\n<p>SECONDLINE</p>\n</body></html>",
            ),
        ],
    );
    let kepub_out = dir.path().join("styled.kepub.epub");
    convert_with_options(
        &styled_epub,
        &kepub_out,
        &ConvertOptions {
            search_replace: vec![(
                r"^<p>SECONDLINE</p>$".into(),
                "<p>MATCHED_MULTILINE</p>".into(),
            )],
            remove_at_page_rules: true,
            remove_widows_and_orphans: true,
            kepub_prefer_justification: true,
            ..Default::default()
        },
    )
    .unwrap();
    let all_text = read_zip_markup(&kepub_out);
    assert!(all_text.contains("MATCHED_MULTILINE"), "{all_text}");
    assert!(
        !all_text.contains("@page"),
        "@page must be stripped: {all_text}"
    );
    assert!(
        !all_text.contains("widows:"),
        "widows must be stripped: {all_text}"
    );
    assert!(
        !all_text.contains("orphans:"),
        "orphans must be stripped: {all_text}"
    );
    assert!(
        all_text.contains("text-align: justify"),
        "KEPUB justification must be injected: {all_text}"
    );
}

#[test]
fn calibre_parity_metadata_edge_cases_epub_kindle_odt_docx_cbz_and_authors() {
    let dir = tempfile::tempdir().unwrap();
    let cover_a = tiny_jpeg("Cover A", "Author");
    let cover_b = tiny_jpeg("Cover B", "Author");

    // 1. EPUB 3: belongs-to-collection precedence over legacy calibre:series, rating=0 -> None,
    //    opf:scheme precedence over urn:, bare valid ISBN detection, first-spine-page cover fallback.
    let epub3 = dir.path().join("edge3.epub");
    {
        let mut z = ZipWriter::new(fs::File::create(&epub3).unwrap());
        let o = SimpleFileOptions::default();
        z.start_file("mimetype", o).unwrap();
        z.write_all(b"application/epub+zip").unwrap();
        z.start_file("META-INF/container.xml", o).unwrap();
        z.write_all(br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
        z.start_file("content.opf", o).unwrap();
        z.write_all(
            br##"<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="u">
              <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
                <dc:title>Edge EPUB 3</dc:title>
                <dc:identifier id="u">urn:uuid:ed3</dc:identifier>
                <dc:identifier>978-0-14-044913-6</dc:identifier>
                <dc:identifier opf:scheme="CUSTOM">urn:other:val42</dc:identifier>
                <meta name="calibre:series" content="Legacy Series"/>
                <meta name="calibre:series_index" content="9"/>
                <meta property="belongs-to-collection" id="u1">Publisher Imprint</meta>
                <meta property="belongs-to-collection" id="s1">True Series</meta>
                <meta refines="#s1" property="collection-type">series</meta>
                <meta refines="#s1" property="group-position">2</meta>
                <meta property="calibre:rating">0</meta>
              </metadata>
              <manifest>
                <item id="tp" href="coverpage.xhtml" media-type="application/xhtml+xml"/>
                <item id="img" href="art.jpg" media-type="image/jpeg"/>
              </manifest>
              <spine><itemref idref="tp"/></spine>
            </package>"##,
        )
        .unwrap();
        z.start_file("coverpage.xhtml", o).unwrap();
        z.write_all(br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Cover</title></head><body><div><img src="art.jpg"/></div></body></html>"#).unwrap();
        z.start_file("art.jpg", o).unwrap();
        z.write_all(&cover_a).unwrap();
        z.finish().unwrap();
    }
    let m3 = read_metadata(&epub3).unwrap();
    assert_eq!(m3.series.as_deref(), Some("True Series"));
    assert_eq!(m3.series_index, Some(2.0));
    assert_eq!(m3.rating, None, "EPUB 3 calibre:rating=0 must map to None");
    assert_eq!(
        m3.identifiers.get("isbn").map(String::as_str),
        Some("9780140449136")
    );
    assert_eq!(
        m3.identifiers.get("custom").map(String::as_str),
        Some("urn:other:val42")
    );
    assert_eq!(m3.cover.as_deref(), Some(cover_a.as_slice()));

    // 2. MOBI: EXTH 104 strips urn:isbn: & hyphens; setting ASIN emits EXTH 501 = EBOK.
    let src_txt = dir.path().join("k.txt");
    fs::write(&src_txt, "Kindle parity text.\n").unwrap();
    let mobi = dir.path().join("k.mobi");
    convert(&src_txt, &mobi).unwrap();
    edit_metadata(
        &mobi,
        &fields(&[(
            "identifiers",
            "isbn:URN:ISBN:978-0-14-044913-6,mobi-asin:B00PARITY1",
        )]),
        None,
    )
    .unwrap();
    let km = read_metadata(&mobi).unwrap();
    assert_eq!(
        km.identifiers.get("isbn").map(String::as_str),
        Some("9780140449136")
    );
    assert_eq!(
        km.identifiers.get("mobi-asin").map(String::as_str),
        Some("B00PARITY1")
    );
    let raw_mobi = fs::read(&mobi).unwrap();
    assert!(
        raw_mobi.windows(4).any(|w| w == b"EBOK"),
        "EXTH 501 EBOK must be set when writing ASIN"
    );

    // 3. ODT: legacy opf.isbn + draw:frame[draw:name="opf.cover"] precedes Pictures/a.jpg.
    let odt = dir.path().join("opf_cover.odt");
    {
        let mut z = ZipWriter::new(fs::File::create(&odt).unwrap());
        let o = SimpleFileOptions::default();
        z.start_file("meta.xml", o).unwrap();
        z.write_all(
            br#"<?xml version="1.0" encoding="utf-8"?>
<office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0" xmlns:dc="http://purl.org/dc/elements/1.1/">
  <office:meta>
    <dc:title>ODT Legacy</dc:title>
    <meta:user-defined meta:name="opf.metadata" meta:value-type="boolean">true</meta:user-defined>
    <meta:user-defined meta:name="opf.isbn" meta:value-type="string">9780306406157</meta:user-defined>
  </office:meta>
</office:document-meta>"#,
        )
        .unwrap();
        z.start_file("content.xml", o).unwrap();
        z.write_all(
            br#"<?xml version="1.0" encoding="utf-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:xlink="http://www.w3.org/1999/xlink">
  <office:body><office:text><draw:frame draw:name="opf.cover"><draw:image xlink:href="Pictures/zzz_selected.jpg"/></draw:frame></office:text></office:body>
</office:document-content>"#,
        )
        .unwrap();
        z.start_file("Pictures/aaa_other.jpg", o).unwrap();
        z.write_all(&cover_b).unwrap();
        z.start_file("Pictures/zzz_selected.jpg", o).unwrap();
        z.write_all(&cover_a).unwrap();
        z.finish().unwrap();
    }
    let om = read_metadata(&odt).unwrap();
    assert_eq!(
        om.identifiers.get("isbn").map(String::as_str),
        Some("9780306406157")
    );
    assert_eq!(om.cover.as_deref(), Some(cover_a.as_slice()));

    // 4. DOCX: dc:subject + cp:keywords, _x000d_ unescape, word/styles.xml lang, first w:drawing image.
    let docx = dir.path().join("edge.docx");
    {
        let mut z = ZipWriter::new(fs::File::create(&docx).unwrap());
        let o = SimpleFileOptions::default();
        z.start_file("[Content_Types].xml", o).unwrap();
        z.write_all(
            br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#,
        )
        .unwrap();
        z.start_file("_rels/.rels", o).unwrap();
        z.write_all(br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#).unwrap();
        z.start_file("docProps/core.xml", o).unwrap();
        z.write_all(br#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>DOCX Edge</dc:title><dc:description>Line 1_x000d_
Line 2_x000d_Line 3</dc:description><cp:keywords>Alpha</cp:keywords><dc:subject>Beta, Alpha</dc:subject></cp:coreProperties>"#).unwrap();
        z.start_file("word/_rels/document.xml.rels", o).unwrap();
        z.write_all(br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rImg1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/z_first_in_doc.jpg"/><Relationship Id="rStyles" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#).unwrap();
        z.start_file("word/styles.xml", o).unwrap();
        z.write_all(br#"<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:docDefaults><w:rPrDefault><w:rPr><w:lang w:val="de-DE"/></w:rPr></w:rPrDefault></w:docDefaults></w:styles>"#).unwrap();
        z.start_file("word/document.xml", o).unwrap();
        z.write_all(br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:body><w:p><w:r><w:drawing><a:blip r:embed="rImg1"/></w:drawing></w:r></w:p></w:body></w:document>"#).unwrap();
        z.start_file("word/media/a_cover_unused.jpg", o).unwrap();
        z.write_all(&cover_b).unwrap();
        z.start_file("word/media/z_first_in_doc.jpg", o).unwrap();
        z.write_all(&cover_a).unwrap();
        z.finish().unwrap();
    }
    let dm = read_metadata(&docx).unwrap();
    assert_eq!(dm.comments.as_deref(), Some("Line 1\nLine 2\nLine 3"));
    assert_eq!(dm.tags, vec!["Alpha", "Beta, Alpha"]);
    assert_eq!(dm.languages, vec!["deu"]);
    assert_eq!(dm.cover.as_deref(), Some(cover_a.as_slice()));

    // 5. CBZ: ComicBookInfo JSON from ZIP archive comment.
    let cbz = dir.path().join("comic_cbi.cbz");
    {
        let mut z = ZipWriter::new(fs::File::create(&cbz).unwrap());
        let o = SimpleFileOptions::default();
        z.set_comment(
            r#"{"ComicBookInfo/1.0":{"title":"Issue One","series":"Star Fleet","issue":4,"publisher":"Comix","publicationYear":2024,"publicationMonth":7,"language":"French","genre":"Sci-Fi","tags":["Space"],"comments":"First arc","credits":[{"person":"Ada Lovelace","role":"Writer","primary":true}]}}"#,
        )
        .unwrap();
        z.start_file("001.jpg", o).unwrap();
        z.write_all(&cover_a).unwrap();
        z.finish().unwrap();
    }
    let cm = read_metadata(&cbz).unwrap();
    assert_eq!(cm.title, "Issue One");
    assert_eq!(cm.series.as_deref(), Some("Star Fleet"));
    assert_eq!(cm.series_index, Some(4.0));
    assert_eq!(cm.publisher.as_deref(), Some("Comix"));
    assert_eq!(cm.pubdate.as_deref(), Some("2024-07-01"));
    assert_eq!(cm.languages, vec!["fra"]);
    assert_eq!(cm.authors, vec!["Ada Lovelace"]);
    assert_eq!(cm.tags, vec!["Space", "Sci-Fi"]);
    assert_eq!(cm.comments.as_deref(), Some("First arc"));

    // 6. split_authors preserves && escaping & "and"; split_authors_with_tweak also splits Calibre "and"/"with".
    assert_eq!(
        split_authors("Simon && Schuster & Strunk and White"),
        vec!["Simon & Schuster", "Strunk and White"]
    );
    assert_eq!(
        bindery_formats::split_authors_with_tweak("Simon && Schuster & Strunk and White with Ada"),
        vec!["Simon & Schuster", "Strunk", "White", "Ada"]
    );
    assert!(INPUT_FORMATS.contains(&"updb"));
    assert!(WRITABLE_METADATA.contains(&"updb"));
}

#[test]
fn pdf_templates_section_footer_zero_margins_smarten_order_indent_size_and_page_count() {
    let dir = tempfile::tempdir().unwrap();

    // 1. Multi-chapter EPUB -> PDF with _SECTION_ in header & footer + zero margins.
    let epub = dir.path().join("chapters.epub");
    {
        let mut z = ZipWriter::new(fs::File::create(&epub).unwrap());
        let o = SimpleFileOptions::default();
        z.start_file("mimetype", o).unwrap();
        z.write_all(b"application/epub+zip").unwrap();
        z.start_file("META-INF/container.xml", o).unwrap();
        z.write_all(br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
        z.start_file("content.opf", o).unwrap();
        z.write_all(br#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Book Title</dc:title><dc:creator>Ada</dc:creator><dc:identifier id="u">urn:uuid:sec1</dc:identifier><dc:language>en</dc:language></metadata><manifest><item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/><item id="c2" href="ch2.xhtml" media-type="application/xhtml+xml"/></manifest><spine toc="ncx"><itemref idref="c1"/><itemref idref="c2"/></spine></package>"#).unwrap();
        z.start_file("toc.ncx", o).unwrap();
        z.write_all(br#"<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1"><head/><docTitle><text>Book Title</text></docTitle><navMap><navPoint id="n1" playOrder="1"><navLabel><text>Opening Act</text></navLabel><content src="ch1.xhtml"/></navPoint><navPoint id="n2" playOrder="2"><navLabel><text>Second Act</text></navLabel><content src="ch2.xhtml"/></navPoint></navMap></ncx>"#).unwrap();
        z.start_file("ch1.xhtml", o).unwrap();
        z.write_all(br#"<html xmlns="http://www.w3.org/1999/xhtml"><body><h1>Opening Act</h1><p>First chapter text.</p></body></html>"#).unwrap();
        z.start_file("ch2.xhtml", o).unwrap();
        z.write_all(br#"<html xmlns="http://www.w3.org/1999/xhtml"><body><h1>Second Act</h1><p>Second chapter text.</p></body></html>"#).unwrap();
        z.finish().unwrap();
    }

    let pdf_tpl = dir.path().join("templated.pdf");
    convert_with_options(
        &epub,
        &pdf_tpl,
        &ConvertOptions {
            pdf_header_template: Some("<p>HDR: _SECTION_</p>".into()),
            pdf_footer_template: Some("<p>FTR: _SECTION_ (_PAGENUM_/_TOTAL_PAGES_)</p>".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let pdf_txt = searchable_text(&pdf_tpl).unwrap();
    assert!(
        !pdf_txt.contains("_SECTION_"),
        "literal _SECTION_ leaked: {pdf_txt}"
    );
    assert!(pdf_txt.contains("HDR: Opening Act"), "{pdf_txt}");
    assert!(pdf_txt.contains("HDR: Second Act"), "{pdf_txt}");
    assert!(pdf_txt.contains("FTR: Opening Act (1/2)"), "{pdf_txt}");
    assert!(pdf_txt.contains("FTR: Second Act (2/2)"), "{pdf_txt}");
    assert_eq!(bindery_formats::pdf_or_cbz_page_count(&pdf_tpl), Some(2));

    // Zero margins must not be clamped to 12.0pt.
    let pdf_zero = dir.path().join("zero_margin.pdf");
    convert_with_options(
        &epub,
        &pdf_zero,
        &ConvertOptions {
            pdf_margin: Some(0.0),
            ..Default::default()
        },
    )
    .unwrap();
    let doc_zero = lopdf::Document::load(&pdf_zero).unwrap();
    let first_page_id = *doc_zero.get_pages().values().next().unwrap();
    let content_zero =
        String::from_utf8_lossy(&doc_zero.get_page_content(first_page_id)).into_owned();
    assert!(
        content_zero.contains(" 0.00 ") && !content_zero.contains(" 12.00 "),
        "0pt margin must not be clamped to 12pt: {content_zero}"
    );

    // Unset PDF margin / font default to Calibre's 72.0pt / 15.0pt (not 54pt / 11pt).
    let pdf_defaults = dir.path().join("defaults.pdf");
    convert_with_options(&epub, &pdf_defaults, &ConvertOptions::default()).unwrap();
    let doc_def = lopdf::Document::load(&pdf_defaults).unwrap();
    let def_page_id = *doc_def.get_pages().values().next().unwrap();
    let content_def = String::from_utf8_lossy(&doc_def.get_page_content(def_page_id)).into_owned();
    assert!(
        content_def.contains(" 72.00 "),
        "default PDF margin should be 72.0pt: {content_def}"
    );
    assert!(
        content_def.contains(" 15.00 Tf"),
        "default PDF body font should be 15.0pt: {content_def}"
    );

    // HTML without TOC uses active <h1> heading for _SECTION_.
    let heading_html = dir.path().join("heading_sec.html");
    fs::write(
        &heading_html,
        "<html><head><title>Doc</title></head><body><h1>Heading Section</h1><p>Body.</p></body></html>",
    )
    .unwrap();
    let heading_pdf = dir.path().join("heading_sec.pdf");
    convert_with_options(
        &heading_html,
        &heading_pdf,
        &ConvertOptions {
            pdf_footer_template: Some("<p>SEC: _SECTION_</p>".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let heading_txt = searchable_text(&heading_pdf).unwrap();
    assert!(
        heading_txt.contains("SEC: Heading Section"),
        "{heading_txt}"
    );

    // 2. search_replace runs BEFORE smarten_punctuation (Calibre HTMLPreProcessor order).
    let raw_html = dir.path().join("order.html");
    fs::write(
        &raw_html,
        r#"<html><body><p>Match "plain" -- keep "curly" -- too.</p></body></html>"#,
    )
    .unwrap();
    let ordered_epub = dir.path().join("order.epub");
    convert_with_options(
        &raw_html,
        &ordered_epub,
        &ConvertOptions {
            smarten_punctuation: true,
            search_replace: vec![(r#""plain" --"#.into(), "REPLACED_BEFORE_SMART".into())],
            ..Default::default()
        },
    )
    .unwrap();
    let ordered_txt = searchable_text(&ordered_epub).unwrap();
    assert!(
        ordered_txt.contains("REPLACED_BEFORE_SMART"),
        "search_replace must see straight quotes and -- before smarten_punctuation: {ordered_txt}"
    );
    assert!(
        ordered_txt.contains('\u{201C}') && ordered_txt.contains('\u{2014}'),
        "remaining punctuation must still be smartened after search_replace: {ordered_txt}"
    );

    // 3. remove_paragraph_spacing_indent_size custom em value and negative keep-indents value.
    let src_epub = dir.path().join("indent_src.epub");
    sample_epub(&src_epub);
    let custom_indent = dir.path().join("indent_custom.epub");
    convert_with_options(
        &src_epub,
        &custom_indent,
        &ConvertOptions {
            remove_paragraph_spacing: true,
            remove_paragraph_spacing_indent_size: Some(2.25),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(read_zip_markup(&custom_indent).contains("text-indent: 2.25em;"));

    let keep_indent = dir.path().join("indent_keep.epub");
    convert_with_options(
        &src_epub,
        &keep_indent,
        &ConvertOptions {
            remove_paragraph_spacing: true,
            remove_paragraph_spacing_indent_size: Some(-1.0),
            ..Default::default()
        },
    )
    .unwrap();
    let keep_css = read_zip_markup(&keep_indent);
    assert!(keep_css.contains("margin-top: 0; margin-bottom: 0;"));
    assert!(!keep_css.contains("text-indent:"));

    // 4. pdf_or_cbz_page_count on CBZ (ignoring __MACOSX, dotfiles, non-images) and non-PDF/CBZ.
    let cbz = dir.path().join("comic.cbz");
    {
        let mut z = ZipWriter::new(fs::File::create(&cbz).unwrap());
        let o = SimpleFileOptions::default();
        z.start_file("001.jpg", o).unwrap();
        z.write_all(b"img1").unwrap();
        z.start_file("sub/002.PNG", o).unwrap();
        z.write_all(b"img2").unwrap();
        z.start_file("003.webp", o).unwrap();
        z.write_all(b"img3").unwrap();
        z.start_file("ComicInfo.xml", o).unwrap();
        z.write_all(b"<ComicInfo/>").unwrap();
        z.start_file("__MACOSX/._001.jpg", o).unwrap();
        z.write_all(b"mac").unwrap();
        z.start_file(".DS_Store", o).unwrap();
        z.write_all(b"ds").unwrap();
        z.finish().unwrap();
    }
    assert_eq!(bindery_formats::pdf_or_cbz_page_count(&cbz), Some(3));
    assert_eq!(bindery_formats::pdf_or_cbz_page_count(&epub), None);
}

#[test]
fn pdf_block_templates_widows_comments_and_updb_library_metadata_regressions() {
    let dir = tempfile::tempdir().unwrap();

    // 1. PDF block-level header/footer templates, multi-block headings, and multi-paragraph table cells.
    let html = dir.path().join("blocks.html");
    fs::write(
        &html,
        r#"<html><head><title>BiDi Test</title></head><body>
            <h1><div>Part One</div><div>Beginning</div></h1>
            <table><tr><td><p>Cell line 1</p><p>Cell line 2</p></td></tr></table>
        </body></html>"#,
    )
    .unwrap();
    let pdf = dir.path().join("blocks.pdf");
    convert_with_options(
        &html,
        &pdf,
        &ConvertOptions {
            title: Some("BiDi Test".into()),
            author: Some("Jane Doe".into()),
            pdf_header_template: Some("<div>_TITLE_</div><div>_SECTION_</div>".into()),
            pdf_footer_template: Some(
                "<div>_AUTHOR_</div><div>Page _PAGENUM_ of _TOTAL_PAGES_</div>".into(),
            ),
            ..Default::default()
        },
    )
    .unwrap();
    let txt = searchable_text(&pdf).unwrap();
    assert!(txt.contains("Part One Beginning"), "{txt}");
    assert!(txt.contains("Cell line 1 Cell line 2"), "{txt}");
    assert!(txt.contains("BiDi Test Part One Beginning"), "{txt}");
    assert!(txt.contains("Jane Doe Page 1 of 1"), "{txt}");
    assert!(!txt.contains("Part OneBeginning"), "{txt}");
    assert!(!txt.contains("Cell line 1Cell line 2"), "{txt}");
    assert!(!txt.contains("DoePage"), "{txt}");

    // 2. remove_widows_and_orphans preserves /* widows: 2 */ comments without swallowing rules.
    let css_html = dir.path().join("css_comment.html");
    fs::write(
        &css_html,
        r#"<html><head><style>/* widows: 2 */ p { color: red; } body { orphans: 3; font-size: 1em; }</style></head><body><p>Hello</p></body></html>"#,
    )
    .unwrap();
    let css_epub = dir.path().join("css_comment.epub");
    convert_with_options(
        &css_html,
        &css_epub,
        &ConvertOptions {
            remove_widows_and_orphans: true,
            ..Default::default()
        },
    )
    .unwrap();
    let all_html = read_zip_markup(&css_epub);
    assert!(
        all_html.contains("/* widows: 2 */ p { color: red; }"),
        "commented widows rule must stay intact: {all_html}"
    );
    assert!(
        !all_html.contains("orphans: 3"),
        "active orphans declaration must be removed: {all_html}"
    );
    assert!(all_html.contains("font-size: 1em;"), "{all_html}");

    // 3. Haodoo .updb edit_library_metadata filters unsupported fields cleanly and preserves authors on title edit.
    let mut rec0 = b"        ".to_vec();
    for u in "Original Title\x1b1\x1bCh1".encode_utf16() {
        rec0.extend_from_slice(&u.to_le_bytes());
    }
    let updb = dir.path().join("book.updb");
    fs::write(
        &updb,
        build_pdb(b"OrigAuthor", *b"BOOKMTIU", &[&rec0, b"body"]),
    )
    .unwrap();

    edit_library_metadata(
        &updb,
        fields(&[
            ("title", "Updated UPDB Title"),
            ("publisher", "Ignored For Haodoo"),
        ]),
        None,
        MetadataTarget::Library,
    )
    .unwrap();
    let um = read_metadata(&updb).unwrap();
    assert_eq!(um.title, "Updated UPDB Title");
    assert_eq!(um.authors, vec!["OrigAuthor"]);
}

#[test]
fn shared_exports_patch_epub_css_normalize_isbn_and_cbz_prc_parity() {
    let dir = tempfile::tempdir().unwrap();

    // 1. normalize_isbn rejects degenerate all-equal-digit strings and accepts valid ISBN-10/13.
    assert_eq!(normalize_isbn("0000000000"), None);
    assert_eq!(normalize_isbn("000-0-00-0000"), None);
    assert_eq!(normalize_isbn("1111111111"), None);
    assert_eq!(
        normalize_isbn("978-0-14-044913-6").as_deref(),
        Some("9780140449136")
    );
    assert_eq!(
        normalize_isbn("0-306-40615-2").as_deref(),
        Some("0306406152")
    );

    // 2. cover::{decode_oriented, encode_jpeg} are publicly usable with RGBA alpha over white.
    let mut rgba = image::RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 0, 0]));
    rgba.put_pixel(2, 2, image::Rgba([20, 40, 200, 255]));
    let jpeg = cover::encode_jpeg(&image::DynamicImage::ImageRgba8(rgba), 95).unwrap();
    let decoded = cover::decode_oriented(&jpeg).unwrap().to_rgb8();
    assert!(decoded.get_pixel(0, 0).0[0] > 240);

    // 3. patch_epub_css modifies ONLY manifest text/css entries and keeps HTML/OPF/images byte-identical.
    let epub = dir.path().join("patch_css.epub");
    let opf = r#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>CSS Patch</dc:title><dc:identifier id="u">urn:uuid:css1</dc:identifier></metadata><manifest><item id="s" href="styles/main.css" media-type="text/css"/><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/><item id="img" href="pic.jpg" media-type="image/jpeg"/></manifest><spine><itemref idref="c1"/></spine></package>"#;
    let html_bytes = b"<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>1</title><style>@page { margin: 2pt; }</style></head><body><p>Exact HTML bytes!</p></body></html>";
    let img_bytes = jpeg_bytes(4, 4);
    write_epub(
        &epub,
        opf,
        &[
            (
                "styles/main.css",
                b"@page { margin: 1cm; }\np { widows: 2; orphans: 3; color: black; }\n",
            ),
            ("ch1.xhtml", html_bytes),
            ("pic.jpg", &img_bytes),
        ],
    );
    let opf_before = read_zip_bytes(&epub, "content.opf");
    let html_before = read_zip_bytes(&epub, "ch1.xhtml");
    let img_before = read_zip_bytes(&epub, "pic.jpg");
    patch_epub_css(&epub, "body { line-height: 1.4; }", true, true).unwrap();
    let css_after = read_zip_string(&epub, "styles/main.css");
    assert!(!css_after.contains("@page"), "{css_after}");
    assert!(!css_after.contains("widows"), "{css_after}");
    assert!(!css_after.contains("orphans"), "{css_after}");
    assert!(css_after.contains("color: black;"), "{css_after}");
    assert!(css_after.contains("line-height: 1.4;"), "{css_after}");
    assert_eq!(read_zip_bytes(&epub, "content.opf"), opf_before);
    assert_eq!(read_zip_bytes(&epub, "ch1.xhtml"), html_before);
    assert_eq!(read_zip_bytes(&epub, "pic.jpg"), img_before);

    // 4. Nested */ComicInfo.xml parses all fields directly and takes priority over ZIP comment defaults.
    let cbz = dir.path().join("nested_comic.cbz");
    {
        let mut z = ZipWriter::new(fs::File::create(&cbz).unwrap());
        let o = SimpleFileOptions::default();
        z.set_comment(
            r#"{"ComicBookInfo/1.0":{"publisher":"Wrong Comment Pub","comments":"Wrong Comment","language":"French","tags":["WrongTag"]}}"#,
        )
        .unwrap();
        z.start_file("Issue1/001.jpg", o).unwrap();
        z.write_all(&img_bytes).unwrap();
        z.start_file("Issue1/ComicInfo.xml", o).unwrap();
        z.write_all(
            br#"<?xml version="1.0" encoding="utf-8"?>
<ComicInfo>
  <Title>Nested Issue</Title>
  <Series>Space Saga</Series>
  <Number>5</Number>
  <Publisher>CI Pub</Publisher>
  <Summary>Nested summary</Summary>
  <Writer>Alice Writer, Bob Writer</Writer>
  <Year>1995</Year>
  <Month>8</Month>
  <Genre>Sci-Fi, Adventure</Genre>
  <LanguageISO>ja</LanguageISO>
  <CommunityRating>4.5</CommunityRating>
</ComicInfo>"#,
        )
        .unwrap();
        z.finish().unwrap();
    }
    let cm = read_metadata(&cbz).unwrap();
    assert_eq!(cm.title, "Nested Issue");
    assert_eq!(cm.series.as_deref(), Some("Space Saga"));
    assert_eq!(cm.series_index, Some(5.0));
    assert_eq!(cm.publisher.as_deref(), Some("CI Pub"));
    assert_eq!(cm.comments.as_deref(), Some("Nested summary"));
    assert_eq!(cm.authors, vec!["Alice Writer", "Bob Writer"]);
    assert_eq!(cm.pubdate.as_deref(), Some("1995-08-01"));
    assert_eq!(cm.languages, vec!["jpn"]);
    assert_eq!(cm.rating, Some(9.0));
    assert!(cm.tags.contains(&"Sci-Fi".to_owned()));
    assert!(cm.tags.contains(&"Adventure".to_owned()));
    assert!(!cm.tags.contains(&"Comics".to_owned()));

    // 5. PalmDOC .prc falls back to pdb_metadata::read (CP1252 title instead of U+FFFD).
    let prc = dir.path().join("legacy.prc");
    let mut rec0 = vec![0u8; 16];
    rec0[0..2].copy_from_slice(&1u16.to_be_bytes());
    fs::write(
        &prc,
        build_pdb(b"Caf\xe9_Doc", *b"TEXtREAd", &[&rec0, b"Body"]),
    )
    .unwrap();
    let prc_meta = read_metadata(&prc).unwrap();
    assert_eq!(prc_meta.title, "Café_Doc");
}

#[test]
fn markdown_links_preserve_list_table_code_and_kepub_patches_non_spine_xhtml() {
    let dir = tempfile::tempdir().unwrap();

    // 1. Markdown link flattening keeps <li> list items valid, preserves anchors targeting
    //    table rows/cells, and keeps <pre>/<code> blocks free of injected anchor markup.
    let epub = dir.path().join("md_links.epub");
    let opf = r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>MD Links</dc:title><dc:identifier id="u">urn:uuid:md-links-1</dc:identifier><meta property="dcterms:modified">2026-01-01T00:00:00Z</meta></metadata><manifest><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/><item id="c2" href="ch2.xhtml" media-type="application/xhtml+xml"/><item id="notes" href="notes.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/><itemref idref="c2"/></spine></package>"#;
    write_epub(
        &epub,
        opf,
        &[
            (
                "ch1.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>1</title></head><body><p>See <a href="ch2.xhtml#fn1">note</a>, <a href="ch2.xhtml#r1">row</a>, and <a href="ch2.xhtml#code1">snippet</a>.</p></body></html>"#,
            ),
            (
                "ch2.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>2</title></head><body><ol><li id="fn1">Footnote body</li></ol><table><tr id="r1"><td>Cell A</td></tr></table><pre><code id="code1">a &lt; b</code></pre></body></html>"#,
            ),
            (
                "notes.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Notes</title></head><body><p>Fish &amp; Chips</p></body></html>"#,
            ),
        ],
    );

    let md = dir.path().join("md_links.md");
    convert(&epub, &md).unwrap();
    let md_text = fs::read_to_string(&md).unwrap();
    for (label, target) in [
        ("note", "- <a id=\""),
        ("row", "| Cell A |"),
        ("snippet", "```\na < b\n```"),
    ] {
        let needle = format!("[{label}](#");
        let start = md_text
            .find(&needle)
            .unwrap_or_else(|| panic!("missing markdown link {needle}: {md_text}"));
        let rest = &md_text[start + needle.len()..];
        let id = rest.split_once(')').unwrap().0;
        let anchor = format!(r#"<a id="{id}"></a>"#);
        assert!(
            md_text.contains(&anchor),
            "missing anchor {anchor} for {label}: {md_text}"
        );
        assert!(
            md_text.contains(target),
            "expected preserved {label} structure {target:?}: {md_text}"
        );
    }
    assert!(
        !md_text.contains("</a>- Footnote body"),
        "anchor must not precede list bullet: {md_text}"
    );
    assert!(
        md_text.contains("- <a id=\"bindery-") && md_text.contains("</a>Footnote body"),
        "list item anchor must sit inside list item: {md_text}"
    );
    assert!(
        md_text.contains("```\na < b\n```"),
        "code block must not contain injected anchor markup: {md_text}"
    );

    // 2. KEPUB conversion undoes double-escaping on non-spine XHTML entries even when
    //    spine sections themselves contain no '&'.
    let kepub_src = dir.path().join("non_spine.epub");
    write_epub(
        &kepub_src,
        opf,
        &[
            (
                "ch1.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>1</title></head><body><p>Plain chapter one.</p></body></html>"#,
            ),
            (
                "ch2.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>2</title></head><body><p>Plain chapter two.</p></body></html>"#,
            ),
            (
                "notes.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Notes</title></head><body><p>Fish &amp; Chips</p></body></html>"#,
            ),
        ],
    );
    let kepub_out = dir.path().join("non_spine.kepub.epub");
    convert(&kepub_src, &kepub_out).unwrap();
    let notes_xhtml = read_zip_string(&kepub_out, "OEBPS/notes.xhtml");
    assert!(
        notes_xhtml.contains("Fish &amp; Chips"),
        "non-spine KEPUB XHTML must keep single-escaped '&': {notes_xhtml}"
    );
    assert!(
        !notes_xhtml.contains("&amp;amp;"),
        "non-spine KEPUB XHTML must not stay double-escaped: {notes_xhtml}"
    );
}
