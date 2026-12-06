use bindery_formats::{
    DocxNotes, EpubOptions, EpubVersion, FlowOptions, KepubOptions, convert, convert_docx,
    convert_epub, convert_epub_flow, convert_kepub, oeb, read_metadata, searchable_text,
};
use flate2::{Compression, write::ZlibEncoder};
use std::{
    fs,
    io::{Cursor, Read, Write},
    path::Path,
};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

fn png_bytes(w: u32, h: u32) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w, h, |x, y| {
        image::Rgb([(x % 256) as u8, (y % 256) as u8, 128])
    });
    let mut buf = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut buf, image::ImageFormat::Png)
        .unwrap();
    buf.into_inner()
}

fn write_epub(path: &Path, files: &[(&str, &[u8])]) {
    let mut z = ZipWriter::new(fs::File::create(path).unwrap());
    z.start_file(
        "mimetype",
        SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
    )
    .unwrap();
    z.write_all(b"application/epub+zip").unwrap();
    let defl = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, bytes) in files {
        z.start_file(*name, defl).unwrap();
        z.write_all(bytes).unwrap();
    }
    z.finish().unwrap();
}

fn read_zip_str(path: &Path, name: &str) -> String {
    let mut z = ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    let mut s = String::new();
    z.by_name(name).unwrap().read_to_string(&mut s).unwrap();
    s
}

fn read_be32(data: &[u8], off: usize) -> u32 {
    u32::from_be_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
}

fn parse_pdb_records(bytes: &[u8]) -> Vec<&[u8]> {
    let count = u16::from_be_bytes([bytes[76], bytes[77]]) as usize;
    let mut offsets: Vec<usize> = (0..count)
        .map(|i| read_be32(bytes, 78 + i * 8) as usize)
        .collect();
    offsets.push(bytes.len());
    offsets.windows(2).map(|w| &bytes[w[0]..w[1]]).collect()
}

fn parse_exth(rec0: &[u8]) -> Vec<(u32, Vec<u8>)> {
    let mobi_len = read_be32(rec0, 20) as usize;
    let exth_start = 16 + mobi_len;
    assert_eq!(&rec0[exth_start..exth_start + 4], b"EXTH");
    let count = read_be32(rec0, exth_start + 8) as usize;
    let mut pos = exth_start + 12;
    let mut out = Vec::new();
    for _ in 0..count {
        let id = read_be32(rec0, pos);
        let len = read_be32(rec0, pos + 4) as usize;
        out.push((id, rec0[pos + 8..pos + len].to_vec()));
        pos += len;
    }
    out
}

#[test]
fn docx_output_emits_tbl_pr_tbl_grid_and_sect_pr() {
    let dir = tempfile::tempdir().unwrap();
    // Case A: book with a table AND a link (exercises word/render.rs).
    let src_with_link = dir.path().join("with_link.epub");
    let out_with_link = dir.path().join("with_link.docx");
    write_epub(
        &src_with_link,
        &[
            (
                "META-INF/container.xml",
                br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            ),
            (
                "content.opf",
                br#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Tables</dc:title><dc:identifier id="u">urn:uuid:tbl</dc:identifier><dc:language>en</dc:language></metadata><manifest><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#,
            ),
            (
                "ch1.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>T</title></head><body><p>See <a href="https://example.com">link</a>.</p><table><tr><th>A</th><th colspan="2">BC</th></tr><tr><td>1</td><td>2</td><td>3</td></tr></table></body></html>"#,
            ),
        ],
    );
    convert_docx(&src_with_link, &out_with_link, DocxNotes::Footnotes).unwrap();
    let doc_xml = read_zip_str(&out_with_link, "word/document.xml");
    assert!(doc_xml.contains("<w:tblPr>"), "missing w:tblPr: {doc_xml}");
    assert!(
        doc_xml.contains("<w:tblGrid>"),
        "missing w:tblGrid: {doc_xml}"
    );
    assert_eq!(doc_xml.matches("<w:gridCol ").count(), 3);
    assert!(doc_xml.contains("<w:pgSz "), "missing w:pgSz: {doc_xml}");
    assert!(doc_xml.contains("<w:pgMar "), "missing w:pgMar: {doc_xml}");

    // Case B: book with a table and NO links (exercises normalize_docx_document).
    let src_plain = dir.path().join("plain.epub");
    let out_plain = dir.path().join("plain.docx");
    write_epub(
        &src_plain,
        &[
            (
                "META-INF/container.xml",
                br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            ),
            (
                "content.opf",
                br#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Plain</dc:title><dc:identifier id="u">urn:uuid:tbl2</dc:identifier><dc:language>en</dc:language></metadata><manifest><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#,
            ),
            (
                "ch1.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>T</title></head><body><table><tr><td>X</td><td>Y</td></tr></table></body></html>"#,
            ),
        ],
    );
    convert(&src_plain, &out_plain).unwrap();
    let plain_xml = read_zip_str(&out_plain, "word/document.xml");
    assert!(
        plain_xml.contains("<w:pgSz "),
        "missing w:pgSz: {plain_xml}"
    );
    assert!(
        plain_xml.contains("<w:pgMar "),
        "missing w:pgMar: {plain_xml}"
    );
    if plain_xml.contains("<w:tbl") {
        assert!(
            plain_xml.contains("<w:tblPr"),
            "missing w:tblPr: {plain_xml}"
        );
        assert!(
            plain_xml.contains("<w:tblGrid"),
            "missing w:tblGrid: {plain_xml}"
        );
    }
}

#[test]
fn mobi_output_preserves_authors_identifiers_cdetype_ncx_and_jpeg_images() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("book.epub");
    let out = dir.path().join("book.mobi");
    let cover_png = png_bytes(400, 600);
    write_epub(
        &src,
        &[
            (
                "META-INF/container.xml",
                br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            ),
            (
                "content.opf",
                br#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf"><dc:title>MOBI Parity</dc:title><dc:creator>Alice Author</dc:creator><dc:creator>Bob Coauthor</dc:creator><dc:identifier id="u" opf:scheme="ISBN">9780123456789</dc:identifier><dc:identifier opf:scheme="MOBI-ASIN">B00TEST123</dc:identifier><dc:language>en</dc:language><meta name="cover" content="cov"/></metadata><manifest><item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/><item id="cov" href="cover.png" media-type="image/png"/><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/><item id="c2" href="ch2.xhtml" media-type="application/xhtml+xml"/></manifest><spine toc="ncx"><itemref idref="c1"/><itemref idref="c2"/></spine></package>"#,
            ),
            (
                "toc.ncx",
                br#"<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1"><head><meta name="dtb:uid" content="9780123456789"/></head><docTitle><text>MOBI Parity</text></docTitle><navMap><navPoint id="n1" playOrder="1"><navLabel><text>Chapter One</text></navLabel><content src="ch1.xhtml"/></navPoint><navPoint id="n2" playOrder="2"><navLabel><text>Chapter Two</text></navLabel><content src="ch2.xhtml"/></navPoint></navMap></ncx>"#,
            ),
            ("cover.png", &cover_png),
            (
                "ch1.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>One</title></head><body><h1>Chapter One</h1><p>First chapter readable prose.</p></body></html>"#,
            ),
            (
                "ch2.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Two</title></head><body><h1>Chapter Two</h1><p>Second chapter readable prose.</p></body></html>"#,
            ),
        ],
    );
    convert(&src, &out).unwrap();
    let meta = read_metadata(&out).unwrap();
    assert_eq!(meta.title, "MOBI Parity");
    assert_eq!(meta.authors, vec!["Alice Author", "Bob Coauthor"]);
    assert_eq!(
        meta.identifiers.get("isbn").map(String::as_str),
        Some("9780123456789")
    );
    assert_eq!(
        meta.identifiers.get("mobi-asin").map(String::as_str),
        Some("B00TEST123")
    );
    let cover = meta.cover.expect("MOBI cover present");
    assert_eq!(
        image::guess_format(&cover).unwrap(),
        image::ImageFormat::Jpeg,
        "MOBI6 cover must be transcoded from PNG to JPEG"
    );

    let raw = fs::read(&out).unwrap();
    let records = parse_pdb_records(&raw);
    let rec0 = records[0];
    let exth = parse_exth(rec0);
    assert!(
        exth.iter().any(|(id, v)| *id == 501 && v == b"EBOK"),
        "EXTH 501 cdetype=EBOK missing"
    );
    let first_img = read_be32(rec0, 108) as usize;
    let cover_off = exth
        .iter()
        .find(|(id, _)| *id == 201)
        .map(|(_, v)| read_be32(v, 0) as usize)
        .expect("EXTH 201 missing");
    let thumb_off = exth
        .iter()
        .find(|(id, _)| *id == 202)
        .map(|(_, v)| read_be32(v, 0) as usize)
        .expect("EXTH 202 missing");
    assert_ne!(cover_off, thumb_off, "thumbnail must be a distinct record");
    let thumb_rec = records[first_img + thumb_off];
    assert_eq!(
        image::guess_format(thumb_rec).unwrap(),
        image::ImageFormat::Jpeg
    );
    let indx_rec = read_be32(rec0, 244) as usize;
    assert_ne!(indx_rec, u32::MAX as usize, "NCX INDX pointer missing");
    assert_eq!(&records[indx_rec][0..4], b"INDX");
    let text = searchable_text(&out).unwrap();
    assert!(text.contains("First chapter readable prose."));
    assert!(text.contains("Second chapter readable prose."));
}

#[test]
fn oeb_css_flattener_rebases_relative_urls_and_imports() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("nested.epub");
    let out = dir.path().join("flat.epub");
    write_epub(
        &src,
        &[
            (
                "META-INF/container.xml",
                br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            ),
            (
                "OEBPS/content.opf",
                br#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Rebase</dc:title><dc:identifier id="u">urn:uuid:rb</dc:identifier><dc:language>en</dc:language></metadata><manifest><item id="css" href="styles/main.css" media-type="text/css"/><item id="c1" href="text/ch1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#,
            ),
            (
                "OEBPS/styles/main.css",
                br#"@font-face { font-family: BookFont; src: url("../fonts/book.ttf"); }
@import "../styles/extra.css";
body { background-image: url('../images/bg.png'); }"#,
            ),
            (
                "OEBPS/text/ch1.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>C</title><link rel="stylesheet" href="../styles/main.css"/></head><body><p>Hello</p></body></html>"#,
            ),
        ],
    );
    oeb::transform_epub(&src, &out, &oeb::PipelineOptions::default()).unwrap();
    let css = read_zip_str(&out, "OEBPS/stylesheet.css");
    assert!(
        css.contains(r#"url("fonts/book.ttf")"#),
        "font URL not rebased: {css}"
    );
    assert!(
        css.contains("url('images/bg.png')"),
        "background URL not rebased: {css}"
    );
    assert!(
        !css.contains("../fonts/"),
        "stale ../fonts/ remained: {css}"
    );
    assert!(
        !css.contains("../images/"),
        "stale ../images/ remained: {css}"
    );
}

#[test]
fn oeb_css_flattener_combinators_and_preserved_pseudo_selectors() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("comb.epub");
    let out = dir.path().join("flat.epub");
    write_epub(
        &src,
        &[
            (
                "META-INF/container.xml",
                br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            ),
            (
                "content.opf",
                br#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Comb</dc:title><dc:identifier id="u">urn:uuid:comb</dc:identifier><dc:language>en</dc:language></metadata><manifest><item id="css" href="style.css" media-type="text/css"/><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#,
            ),
            (
                "style.css",
                br#"div > p { color: red; }
h1 + p { font-weight: bold; }
h1 ~ p { font-style: italic; }
.dropcap:first-letter { font-size: 200%; }"#,
            ),
            (
                "ch1.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>C</title><link rel="stylesheet" href="style.css"/></head><body><div><section><p id="nested">Nested</p></section><p id="direct">Direct</p></div><h1>Head</h1><p id="adj" class="dropcap">First</p><p id="gen">Second</p></body></html>"#,
            ),
        ],
    );
    oeb::transform_epub(&src, &out, &oeb::PipelineOptions::default()).unwrap();
    let css = read_zip_str(&out, "stylesheet.css");
    let html = read_zip_str(&out, "ch1.xhtml");
    let doc = roxmltree::Document::parse(&html).unwrap();

    let class_of = |id: &str| -> String {
        doc.descendants()
            .find(|n| n.attribute("id") == Some(id))
            .and_then(|n| n.attribute("class"))
            .unwrap_or("")
            .to_owned()
    };
    let rule_body = |cls: &str| -> String {
        for c in cls.split_whitespace() {
            let needle = format!(".{c} {{");
            if let Some(pos) = css.find(&needle) {
                let rest = &css[pos + needle.len()..];
                if let Some(end) = rest.find('}') {
                    return rest[..end].to_owned();
                }
            }
        }
        String::new()
    };

    assert!(rule_body(&class_of("direct")).contains("color: red;"));
    assert!(!rule_body(&class_of("nested")).contains("color: red;"));
    assert!(rule_body(&class_of("adj")).contains("font-weight: bold;"));
    assert!(rule_body(&class_of("adj")).contains("font-style: italic;"));
    assert!(!rule_body(&class_of("gen")).contains("font-weight: bold;"));
    assert!(rule_body(&class_of("gen")).contains("font-style: italic;"));
    assert!(css.contains(".dropcap:first-letter"));
    assert!(
        class_of("adj").split_whitespace().any(|c| c == "dropcap"),
        "preserved pseudo-selector class 'dropcap' was lost: {}",
        class_of("adj")
    );
}

#[test]
fn search_replace_escapes_dollar_and_handles_multi_digit_backreferences() {
    let out1 =
        oeb::transforms::apply_search_replace("Total: PRICE", &[("PRICE".into(), "$100".into())])
            .unwrap();
    assert_eq!(out1, "Total: $100");

    let out2 =
        oeb::transforms::apply_search_replace("Cost 42", &[("([0-9]+)".into(), "$\\1.00".into())])
            .unwrap();
    assert_eq!(out2, "Cost $42.00");

    let out3 = oeb::transforms::apply_search_replace(
        "abcdefghij",
        &[("(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)".into(), "\\10-\\1".into())],
    )
    .unwrap();
    assert_eq!(out3, "j-a");

    let out4 = oeb::transforms::apply_search_replace(
        "hello world",
        &[("(?P<w>hello)".into(), "$\\g<w>!".into())],
    )
    .unwrap();
    assert_eq!(out4, "$hello! world");
}

#[test]
fn rb_input_decodes_windows_1252_uncompressed_and_compressed() {
    // Build a valid RB file with Windows-1252 info.info, one zlib-compressed page (flags=8),
    // and one uncompressed page (flags=0).
    let info = b"TITLE=Caf\xe9\nAUTHOR=Na\xefve Author\n";
    let page1_raw =
        b"<html><body><p>Caf\xe9 &amp; na\xefve \x97 \x93smart quotes\x94</p></body></html>";
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(page1_raw).unwrap();
    let zchunk = enc.finish().unwrap();
    let mut page1_payload = Vec::new();
    page1_payload.extend_from_slice(&1u32.to_le_bytes()); // n_chunks
    page1_payload.extend_from_slice(&(page1_raw.len() as u32).to_le_bytes());
    page1_payload.extend_from_slice(&(zchunk.len() as u32).to_le_bytes());
    page1_payload.extend_from_slice(&zchunk);

    let page2_raw = b"<html><body><p>Second page: \x93em\x97dash\x94</p></body></html>";

    let entries: &[(&str, &[u8], u32)] = &[
        ("info.info", info, 2),
        ("p1.html", &page1_payload, 8),
        ("p2.html", page2_raw, 0),
    ];

    let toc_off: u32 = 0x20;
    let toc_size: u32 = 4 + (entries.len() as u32) * 44;
    let mut rb = vec![0u8; toc_off as usize];
    rb[..14].copy_from_slice(b"\xb0\x0c\xb0\x0c\x02\x00NUVO\x00\x00\x00\x00");
    rb[0x18..0x1c].copy_from_slice(&toc_off.to_le_bytes());

    rb.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    let mut data_off = toc_off + toc_size;
    for (name, payload, flags) in entries {
        let mut name_buf = [0u8; 32];
        name_buf[..name.len()].copy_from_slice(name.as_bytes());
        rb.extend_from_slice(&name_buf);
        rb.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        rb.extend_from_slice(&data_off.to_le_bytes());
        rb.extend_from_slice(&flags.to_le_bytes());
        data_off += payload.len() as u32;
    }
    for (_, payload, _) in entries {
        rb.extend_from_slice(payload);
    }

    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("book.rb");
    let out = dir.path().join("book.txt");
    fs::write(&src, &rb).unwrap();
    convert(&src, &out).unwrap();
    let txt = fs::read_to_string(&out).unwrap();
    assert!(
        !txt.contains('\u{FFFD}'),
        "corrupted replacement char: {txt}"
    );
    assert!(txt.contains("Café"), "missing Café: {txt}");
    assert!(txt.contains("naïve"), "missing naïve: {txt}");
    assert!(txt.contains("—"), "missing em-dash: {txt}");
    assert!(
        txt.contains("“smart quotes”"),
        "missing smart quotes: {txt}"
    );
    assert!(
        txt.contains("“em—dash”"),
        "missing uncompressed page: {txt}"
    );
}

#[test]
fn oeb_transform_epub_does_not_corrupt_opf_default_namespace() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("ns.epub");
    let out = dir.path().join("out.epub");
    write_epub(
        &src,
        &[
            (
                "META-INF/container.xml",
                br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            ),
            (
                "content.opf",
                br#"<package xmlns="http://www.idpf.org/2007/opf" xmlns:opf="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>NS</dc:title><dc:identifier id="u">urn:uuid:ns</dc:identifier><dc:language>en</dc:language></metadata><manifest><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#,
            ),
            (
                "ch1.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>C</title></head><body><p>Hello</p></body></html>"#,
            ),
        ],
    );
    oeb::transform_epub(&src, &out, &oeb::PipelineOptions::default()).unwrap();
    let opf = read_zip_str(&out, "content.opf");
    assert!(
        opf.contains("<package "),
        "expected unprefixed <package: {opf}"
    );
    assert!(
        !opf.contains("<opf:package"),
        "corrupted <opf:package: {opf}"
    );
    assert!(
        !opf.contains("<opf:manifest"),
        "corrupted <opf:manifest: {opf}"
    );
    assert!(!opf.contains("<opf:spine"), "corrupted <opf:spine: {opf}");
}

#[test]
fn flow_splitter_drops_empty_css_blocks_and_handles_break_before_after() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("breaks.epub");
    let out = dir.path().join("split.epub");
    write_epub(
        &src,
        &[
            (
                "META-INF/container.xml",
                br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            ),
            (
                "content.opf",
                br#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Split</dc:title><dc:identifier id="u">urn:uuid:sp</dc:identifier><dc:language>en</dc:language></metadata><manifest><item id="css" href="style.css" media-type="text/css"/><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#,
            ),
            (
                "style.css",
                br#".only-break { break-before: page; }
.mixed { break-after: page; color: navy; }"#,
            ),
            (
                "ch1.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>C</title><link rel="stylesheet" href="style.css"/></head><body><p>Intro</p><div class="only-break"><p>Part Two</p></div><p class="mixed">Part Three</p><p>Part Four</p></body></html>"#,
            ),
        ],
    );
    convert_epub_flow(
        &src,
        &out,
        &EpubOptions::default(),
        FlowOptions {
            size_kb: 260,
            dont_split_on_page_breaks: false,
        },
    )
    .unwrap();
    let css = read_zip_str(&out, "style.css");
    assert!(
        !css.contains(".only-break"),
        "empty CSS rule should be dropped: {css}"
    );
    assert!(
        css.contains(".mixed") && css.contains("color: navy"),
        "non-break declaration should stay: {css}"
    );
    let mut z = ZipArchive::new(fs::File::open(&out).unwrap()).unwrap();
    let xhtml_count = (0..z.len())
        .filter(|&i| z.by_index(i).unwrap().name().unwrap().ends_with(".xhtml"))
        .count();
    assert!(
        xhtml_count >= 2,
        "expected flow splitter to split on break-before/break-after, got {xhtml_count} files"
    );
}

#[test]
fn kepub_and_epub3_package_conformance() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("v2.epub");
    let epub3 = dir.path().join("v3.epub");
    let kepub = dir.path().join("out.kepub.epub");
    write_epub(
        &src,
        &[
            (
                "META-INF/container.xml",
                br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            ),
            (
                "content.opf",
                br#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf"><dc:title>Conformance</dc:title><dc:creator opf:role="aut" opf:file-as="Doe, Jane">Jane Doe</dc:creator><dc:date opf:event="publication">2025-01-01</dc:date><dc:identifier id="u">urn:uuid:conf</dc:identifier><dc:language>en</dc:language></metadata><manifest><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#,
            ),
            (
                "ch1.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>C</title></head><body><p>This is a full chapter with plenty of text so it is not mistaken for a title page.</p></body></html>"#,
            ),
        ],
    );

    convert_epub(
        &src,
        &epub3,
        &EpubOptions {
            version: EpubVersion::Three,
            ..Default::default()
        },
    )
    .unwrap();
    let opf3 = read_zip_str(&epub3, "content.opf");
    assert!(
        opf3.contains("<dc:date>2025-01-01</dc:date>"),
        "dc:date should not get unused id or trailing space: {opf3}"
    );
    assert!(
        !opf3.contains("  >"),
        "double spaces before > in OPF: {opf3}"
    );

    convert_kepub(&src, &kepub, &KepubOptions::default()).unwrap();
    let kepub_opf = read_zip_str(&kepub, "content.opf");
    assert!(
        kepub_opf.contains(r#"prefix="calibre: https://calibre-ebook.com""#),
        "KEPUB package missing calibre prefix: {kepub_opf}"
    );
    assert!(
        kepub_opf.contains("calibre:title-page scripted"),
        "EPUB 3 KEPUB title page missing scripted property: {kepub_opf}"
    );
}

#[test]
fn epub_options_new_fields_and_ncx_required_meta() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("v3.epub");
    let out_v2 = dir.path().join("v2.epub");
    let out_ratio = dir.path().join("ratio.epub");
    let cov = png_bytes(100, 150);
    write_epub(
        &src,
        &[
            (
                "META-INF/container.xml",
                br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            ),
            (
                "content.opf",
                br#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Opts</dc:title><dc:identifier id="u">urn:uuid:opts</dc:identifier><dc:language>en</dc:language><meta property="dcterms:modified">2025-01-01T00:00:00Z</meta></metadata><manifest><item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/><item id="covimg" href="cover.png" media-type="image/png" properties="cover-image"/><item id="cov" href="cover.xhtml" media-type="application/xhtml+xml"/><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/><item id="c2" href="ch2.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="cov"/><itemref idref="c1"/><itemref idref="c2"/></spine><guide><reference type="cover" title="Cover" href="cover.xhtml"/></guide></package>"#,
            ),
            (
                "nav.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><head><title>Nav</title></head><body><nav epub:type="toc"><ol><li><a href="ch1.xhtml">One</a><ol><li><a href="ch2.xhtml">Sub</a></li></ol></li></ol></nav></body></html>"#,
            ),
            ("cover.png", &cov),
            (
                "cover.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Cover</title></head><body><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 150" preserveAspectRatio="none"><image href="cover.png" width="100" height="150"/></svg></body></html>"#,
            ),
            (
                "ch1.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>1</title></head><body><p>One</p></body></html>"#,
            ),
            (
                "ch2.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>2</title></head><body><p>Two</p></body></html>"#,
            ),
        ],
    );

    convert_epub(
        &src,
        &out_v2,
        &EpubOptions {
            version: EpubVersion::Two,
            inline_toc: true,
            no_default_epub_cover: true,
            no_svg_cover: true,
            toc_title: Some("Chapters".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let ncx = read_zip_str(&out_v2, "toc.ncx");
    assert!(
        ncx.contains(r#"name="dtb:depth" content="2""#),
        "ncx: {ncx}"
    );
    assert!(
        ncx.contains(r#"name="dtb:totalPageCount" content="0""#),
        "ncx: {ncx}"
    );
    assert!(
        ncx.contains(r#"name="dtb:maxPageNumber" content="0""#),
        "ncx: {ncx}"
    );
    let toc_page = read_zip_str(&out_v2, "contents.xhtml");
    assert!(toc_page.contains("<h1>Chapters</h1>"), "toc: {toc_page}");
    let cov_html = read_zip_str(&out_v2, "cover.xhtml");
    assert!(
        !cov_html.contains("<svg") && cov_html.contains(r#"<img src="cover.png""#),
        "no_svg_cover did not replace svg: {cov_html}"
    );

    convert_epub(
        &src,
        &out_ratio,
        &EpubOptions {
            version: EpubVersion::Three,
            preserve_cover_aspect_ratio: true,
            ..Default::default()
        },
    )
    .unwrap();
    let cov_ratio = read_zip_str(&out_ratio, "cover.xhtml");
    assert!(
        cov_ratio.contains(r#"preserveAspectRatio="xMidYMid meet""#),
        "preserve_cover_aspect_ratio failed: {cov_ratio}"
    );
}

#[test]
fn jacket_includes_standard_css_and_skips_remove_paragraph_spacing_indent() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("book.epub");
    let out = dir.path().join("out.epub");
    write_epub(
        &src,
        &[
            (
                "META-INF/container.xml",
                br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            ),
            (
                "content.opf",
                br#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Jacket Book</dc:title><dc:creator>Author Name</dc:creator><dc:description>Summary paragraph.</dc:description><dc:identifier id="u">urn:uuid:jk</dc:identifier><dc:language>en</dc:language></metadata><manifest><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#,
            ),
            (
                "ch1.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>C</title></head><body><p id="bodyp">Normal paragraph.</p></body></html>"#,
            ),
        ],
    );
    oeb::transform_epub(
        &src,
        &out,
        &oeb::PipelineOptions {
            insert_metadata: true,
            remove_paragraph_spacing: true,
            remove_paragraph_spacing_indent_size: 1.5,
            ..Default::default()
        },
    )
    .unwrap();
    let css = read_zip_str(&out, "stylesheet.css");
    let jacket = read_zip_str(&out, "jacket.xhtml");
    let ch1 = read_zip_str(&out, "ch1.xhtml");
    assert!(
        css.contains("background-color: #eeeeee;"),
        "missing jacket banner CSS: {css}"
    );
    let jdoc = roxmltree::Document::parse(&jacket).unwrap();
    for p in jdoc.descendants().filter(|n| n.tag_name().name() == "p") {
        if let Some(cls) = p.attribute("class") {
            let needle = format!(".{cls} {{");
            if let Some(pos) = css.find(&needle) {
                let body = &css[pos + needle.len()..];
                let end = body.find('}').unwrap();
                assert!(
                    !body[..end].contains("text-indent"),
                    "jacket <p> should not be indented: {}",
                    &body[..end]
                );
            }
        }
    }
    let cdoc = roxmltree::Document::parse(&ch1).unwrap();
    let bodyp_cls = cdoc
        .descendants()
        .find(|n| n.attribute("id") == Some("bodyp"))
        .and_then(|n| n.attribute("class"))
        .unwrap();
    let needle = format!(".{bodyp_cls} {{");
    let pos = css.find(&needle).unwrap();
    let end = css[pos..].find('}').unwrap();
    assert!(
        css[pos..pos + end].contains("text-indent: 1.5em;"),
        "normal body <p> should be indented: {}",
        &css[pos..pos + end]
    );
}

#[test]
fn oeb_flatcss_ua_defaults_and_shorthand_expansion() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("short.epub");
    let out = dir.path().join("flat.epub");
    write_epub(
        &src,
        &[
            (
                "META-INF/container.xml",
                br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            ),
            (
                "content.opf",
                br#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Shorthands</dc:title><dc:identifier id="u">urn:uuid:sh</dc:identifier><dc:language>en</dc:language></metadata><manifest><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#,
            ),
            (
                "ch1.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>S</title></head><body><h1 id="h">Heading</h1><p id="p" style="font: italic 14pt serif; border: 1px solid #333; background: #fff no-repeat; list-style: square inside;">Body text here for baseline sizing.</p></body></html>"#,
            ),
        ],
    );
    oeb::transform_epub(
        &src,
        &out,
        &oeb::PipelineOptions {
            filter_css: "font-family, border-color".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let css = read_zip_str(&out, "stylesheet.css");
    let html = read_zip_str(&out, "ch1.xhtml");
    let doc = roxmltree::Document::parse(&html).unwrap();
    let rule_for = |id: &str| -> String {
        let cls = doc
            .descendants()
            .find(|n| n.attribute("id") == Some(id))
            .and_then(|n| n.attribute("class"))
            .unwrap();
        let needle = format!(".{cls} {{");
        let pos = css.find(&needle).unwrap();
        let end = css[pos..].find('}').unwrap();
        css[pos..pos + end].to_owned()
    };
    let h_rule = rule_for("h");
    assert!(
        h_rule.contains("font-weight: bold;"),
        "UA h1 bold: {h_rule}"
    );
    assert!(h_rule.contains("font-size:"), "UA h1 font-size: {h_rule}");

    let p_rule = rule_for("p");
    assert!(
        p_rule.contains("font-style: italic;"),
        "font shorthand: {p_rule}"
    );
    assert!(
        p_rule.contains("font-size:") && p_rule.contains("em;"),
        "rescaled font-size: {p_rule}"
    );
    assert!(
        !p_rule.contains("font-family"),
        "filtered font-family: {p_rule}"
    );
    assert!(
        p_rule.contains("border-top-width: 1px;"),
        "border shorthand: {p_rule}"
    );
    assert!(
        p_rule.contains("border-top-style: solid;"),
        "border style: {p_rule}"
    );
    assert!(
        !p_rule.contains("border-top-color"),
        "filtered border-color: {p_rule}"
    );
    assert!(
        p_rule.contains("background-color: #fff;"),
        "background shorthand: {p_rule}"
    );
    assert!(
        p_rule.contains("background-repeat: no-repeat;"),
        "background repeat: {p_rule}"
    );
    assert!(
        p_rule.contains("list-style-type: square;"),
        "list-style type: {p_rule}"
    );
    assert!(
        p_rule.contains("list-style-position: inside;"),
        "list-style pos: {p_rule}"
    );
}

#[test]
fn cbz_direct_conversion_stores_separate_images_and_cover_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let cbz = dir.path().join("comic.cbz");
    let epub = dir.path().join("comic.epub");
    let p1 = png_bytes(80, 120);
    let p2 = png_bytes(80, 120);
    {
        let mut z = ZipWriter::new(fs::File::create(&cbz).unwrap());
        let defl = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        z.start_file("01.png", defl).unwrap();
        z.write_all(&p1).unwrap();
        z.start_file("02.png", defl).unwrap();
        z.write_all(&p2).unwrap();
        z.finish().unwrap();
    }
    convert(&cbz, &epub).unwrap();
    let mut z = ZipArchive::new(fs::File::open(&epub).unwrap()).unwrap();
    assert!(z.by_name("image0.png").is_ok());
    assert!(z.by_name("image1.png").is_ok());
    let page0 = read_zip_str(&epub, "page0.xhtml");
    assert!(page0.contains(r#"src="image0.png""#), "page0: {page0}");
    assert!(!page0.contains("data:image/"), "inlined data URL: {page0}");
    let opf = read_zip_str(&epub, "book.opf");
    assert!(
        opf.contains(r#"name="cover" content="image0""#),
        "missing cover meta: {opf}"
    );
    assert!(
        opf.contains(r#"id="image0" href="image0.png""#),
        "missing image0 manifest item: {opf}"
    );
}

#[test]
fn azw3_output_generates_resized_jpeg_cover_thumbnail() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("book.epub");
    let out = dir.path().join("book.azw3");
    let big_png = png_bytes(600, 900);
    write_epub(
        &src,
        &[
            (
                "META-INF/container.xml",
                br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            ),
            (
                "content.opf",
                br#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>AZW3 Thumb</dc:title><dc:creator>Thumb Author</dc:creator><dc:identifier id="u">urn:uuid:azw3t</dc:identifier><dc:language>en</dc:language><meta name="cover" content="cov"/></metadata><manifest><item id="cov" href="cover.png" media-type="image/png"/><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#,
            ),
            ("cover.png", &big_png),
            (
                "ch1.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>C</title></head><body><p>AZW3 body content.</p></body></html>"#,
            ),
        ],
    );
    convert(&src, &out).unwrap();
    let raw = fs::read(&out).unwrap();
    let records = parse_pdb_records(&raw);
    let rec0 = records[0];
    let exth = parse_exth(rec0);
    let first_img = read_be32(rec0, 108) as usize;
    let cover_off = exth
        .iter()
        .find(|(id, _)| *id == 201)
        .map(|(_, v)| read_be32(v, 0) as usize)
        .expect("AZW3 EXTH 201 missing");
    let thumb_off = exth
        .iter()
        .find(|(id, _)| *id == 202)
        .map(|(_, v)| read_be32(v, 0) as usize)
        .expect("AZW3 EXTH 202 missing");
    assert_ne!(
        cover_off, thumb_off,
        "AZW3 thumbnail must not point to full-size cover record"
    );
    let thumb_bytes = records[first_img + thumb_off];
    assert_eq!(
        image::guess_format(thumb_bytes).unwrap(),
        image::ImageFormat::Jpeg
    );
    let (tw, th) = image::ImageReader::new(Cursor::new(thumb_bytes))
        .with_guessed_format()
        .unwrap()
        .into_dimensions()
        .unwrap();
    assert!(tw <= 200 && th <= 300, "thumbnail too large: {tw}x{th}");
}

#[test]
fn epub3_to_epub2_downgrade_preserves_series_identifiers_and_prunes_unreferenced_nav() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("v3.epub");
    let out = dir.path().join("v2.epub");
    write_epub(
        &src,
        &[
            (
                "META-INF/container.xml",
                br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            ),
            (
                "OEBPS/content.opf",
                br##"<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="u" prefix="calibre: https://calibre-ebook.com"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Downgrade</dc:title><dc:identifier id="u">urn:uuid:dg</dc:identifier><dc:identifier>goodreads:12345</dc:identifier><dc:identifier>mobi-asin:B00TEST123</dc:identifier><dc:language>en</dc:language><meta property="belongs-to-collection" id="id-series">Test Saga</meta><meta refines="#id-series" property="collection-type">series</meta><meta refines="#id-series" property="group-position">2.5</meta><meta property="calibre:rating">8</meta><meta property="dcterms:modified">2025-01-01T00:00:00Z</meta></metadata><manifest><item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"##,
            ),
            (
                "OEBPS/nav.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><head><title>Nav</title></head><body><nav epub:type="toc"><ol><li><a href="ch1.xhtml">One</a></li></ol></nav></body></html>"#,
            ),
            (
                "OEBPS/ch1.xhtml",
                br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>1</title></head><body><p>One</p></body></html>"#,
            ),
        ],
    );
    convert_epub(
        &src,
        &out,
        &EpubOptions {
            version: EpubVersion::Two,
            ..Default::default()
        },
    )
    .unwrap();
    let opf = read_zip_str(&out, "OEBPS/content.opf");
    assert!(
        opf.contains(r#"name="calibre:series" content="Test Saga""#),
        "missing downgraded series: {opf}"
    );
    assert!(
        opf.contains(r#"name="calibre:series_index" content="2.5""#),
        "missing downgraded series_index: {opf}"
    );
    assert!(
        opf.contains(r#"name="calibre:rating" content="8""#),
        "missing downgraded rating: {opf}"
    );
    assert!(
        opf.contains(r#"opf:scheme="GOODREADS">12345<"#),
        "missing downgraded goodreads identifier: {opf}"
    );
    assert!(
        opf.contains(r#"opf:scheme="MOBI-ASIN">B00TEST123<"#),
        "missing downgraded mobi-asin identifier: {opf}"
    );
    assert!(
        !opf.contains("nav.xhtml"),
        "unreferenced nav.xhtml remained in OPF manifest: {opf}"
    );
    assert!(
        !opf.contains("<opf:meta"),
        "default-namespace OPF should emit <meta>, not <opf:meta>: {opf}"
    );
    let mut z = ZipArchive::new(fs::File::open(&out).unwrap()).unwrap();
    assert!(
        z.by_name("OEBPS/nav.xhtml").is_err(),
        "unreferenced OEBPS/nav.xhtml remained in EPUB2 archive"
    );
}

#[test]
fn htmlz_to_epub_normalizes_xhtml_namespace_and_named_entities() {
    let dir = tempfile::tempdir().unwrap();
    let htmlz = dir.path().join("in.htmlz");
    let epub = dir.path().join("out.epub");
    {
        let mut z = ZipWriter::new(fs::File::create(&htmlz).unwrap());
        let defl = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        z.start_file("index.html", defl).unwrap();
        z.write_all(b"<html><head><title>H</title></head><body><p>Caf&eacute; &mdash; &ldquo;hi&rdquo;&nbsp;!</p></body></html>").unwrap();
        z.start_file("metadata.opf", defl).unwrap();
        z.write_all(br#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="u"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>H</dc:title><dc:identifier id="u">urn:uuid:h</dc:identifier><dc:language>en</dc:language></metadata></package>"#).unwrap();
        z.finish().unwrap();
    }
    convert(&htmlz, &epub).unwrap();
    let mut z = ZipArchive::new(fs::File::open(&epub).unwrap()).unwrap();
    let mut checked = 0;
    for i in 0..z.len() {
        let mut f = z.by_index(i).unwrap();
        let name = f.name().unwrap().into_owned();
        if name.ends_with(".html") || name.ends_with(".xhtml") {
            let mut s = String::new();
            f.read_to_string(&mut s).unwrap();
            assert!(
                s.contains("http://www.w3.org/1999/xhtml"),
                "{name} missing XHTML namespace: {s}"
            );
            assert!(
                !s.contains("&mdash;") && !s.contains("&nbsp;") && !s.contains("&eacute;"),
                "{name} kept named HTML entities: {s}"
            );
            checked += 1;
        }
    }
    assert!(checked > 0);
}
