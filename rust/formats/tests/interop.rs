use bindery_formats::{convert, read_metadata};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/harbour.epub")
}

#[test]
fn import_recovers_the_stock_catalogue_fields_and_original_cover() {
    let m = read_metadata(&fixture()).unwrap();
    assert_eq!(m.title, "Harbour Ledger");
    assert_eq!(m.authors, ["Zed Wells", "Ada North"]);
    assert_eq!(m.languages, ["fra"]);
    assert_eq!(m.series.as_deref(), Some("Harbour Books"));
    assert_eq!(m.series_index, Some(2.5));
    assert_eq!(m.publisher.as_deref(), Some("Quay Press"));
    assert_eq!(m.tags, ["Harbour", "Records"]);
    assert_eq!(
        m.identifiers,
        BTreeMap::from([("isbn".into(), "9780306406157".into())])
    );
    let mut z = ZipArchive::new(fs::File::open(fixture()).unwrap()).unwrap();
    let mut original = Vec::new();
    z.by_name("cover1.png")
        .unwrap()
        .read_to_end(&mut original)
        .unwrap();
    assert_eq!(m.cover.unwrap(), original);
}

#[test]
fn ebook_flows_work_without_an_installed_runtime() {
    let dir = tempfile::tempdir().unwrap();
    for format in ["epub", "azw3", "mobi", "pdb", "docx", "kepub"] {
        let out = dir.path().join(format!("book.{format}"));
        let text = dir.path().join("export.txt");
        convert(&fixture(), &out).unwrap();
        convert(&out, &text).unwrap();
        let readback = fs::read_to_string(text)
            .unwrap()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let mut offset = 0;
        for phrase in include_str!("fixtures/harbour.txt")
            .lines()
            .filter(|s| !s.is_empty())
        {
            offset += readback[offset..]
                .find(phrase)
                .unwrap_or_else(|| panic!("{format} lost {phrase:?} in {readback:?}"))
                + phrase.len();
        }
    }
}

#[test]
fn conversion_errors_preserve_the_previous_file() {
    let dir = tempfile::tempdir().unwrap();
    let destination = dir.path().join("previous.txt");
    fs::write(&destination, b"untouched").unwrap();
    assert!(convert(&dir.path().join("missing.epub"), &destination).is_err());
    let encrypted = dir.path().join("encrypted.epub");
    let mut z = ZipWriter::new(fs::File::create(&encrypted).unwrap());
    let mut source = ZipArchive::new(fs::File::open(fixture()).unwrap()).unwrap();
    for i in 0..source.len() {
        z.raw_copy_file(source.by_index(i).unwrap()).unwrap();
    }
    z.start_file("META-INF/encryption.xml", SimpleFileOptions::default())
        .unwrap();
    z.write_all(br#"<encryption><EncryptedData><EncryptionMethod Algorithm="test-encryption"/></EncryptedData></encryption>"#).unwrap();
    z.finish().unwrap();
    assert!(
        convert(&encrypted, &destination)
            .unwrap_err()
            .contains("encrypted")
    );
    assert_eq!(fs::read(destination).unwrap(), b"untouched");
}

#[test]
fn cover_contains_rendered_title_and_author() {
    let original = bindery_formats::cover::generate("Seabirds", "I. Kelly").unwrap();
    let changed_title = bindery_formats::cover::generate("潮汐 Tide", "I. Kelly").unwrap();
    let changed_author = bindery_formats::cover::generate("Seabirds", "رينه نور").unwrap();
    assert_eq!(original.dimensions(), (1200, 1600));
    assert_ne!(
        original.view(100, 410, 1000, 570).to_image(),
        changed_title.view(100, 410, 1000, 570).to_image()
    );
    assert_ne!(
        original.view(100, 1010, 1000, 180).to_image(),
        changed_author.view(100, 1010, 1000, 180).to_image()
    );
}
use image::GenericImageView;

#[test]
fn embedded_edits_retain_unrelated_members_and_the_unique_identifier() {
    use std::collections::BTreeMap;
    fn members(path: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut zip = ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
        (0..zip.len())
            .map(|i| {
                let mut entry = zip.by_index(i).unwrap();
                let name = entry.name().unwrap().into_owned();
                let mut buf = vec![];
                entry.read_to_end(&mut buf).unwrap();
                (name, buf)
            })
            .collect()
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("working.epub");
    fs::copy(fixture(), &path).unwrap();
    let before = members(&path);
    let title = "A <new> title & a name";
    let fields = BTreeMap::from([
        ("title".into(), title.into()),
        (
            "authors".into(),
            "Ada North & Smith && Co. & Jean Lee".into(),
        ),
        ("publisher".into(), "Quill".into()),
        ("tags".into(), "History, Maps".into()),
        ("series".into(), "Sailing".into()),
        ("series_index".into(), "3".into()),
        (
            "identifiers".into(),
            "isbn:9781234567897,doi:10.1234/harbour".into(),
        ),
        ("comments".into(), "<p>A description</p>".into()),
        ("author_sort".into(), "North, Ada".into()),
    ]);
    let mut image = Vec::new();
    image::RgbImage::from_pixel(4, 3, image::Rgb([31u8, 24, 110]))
        .write_to(
            &mut std::io::Cursor::new(&mut image),
            image::ImageFormat::Jpeg,
        )
        .unwrap();
    bindery_formats::edit_epub(&path, &fields, Some(Some(&image))).unwrap();
    let after = members(&path);
    assert_eq!(before.len(), after.len());
    for (member, bytes) in &before {
        if !matches!(
            member.as_str(),
            "content.opf" | "cover1.png" | "titlepage.xhtml"
        ) {
            assert_eq!(&after[member], bytes, "changed {member}");
        }
    }
    let titlepage = std::str::from_utf8(&after["titlepage.xhtml"]).unwrap();
    assert!(titlepage.contains("viewBox=\"0 0 4 3\""));
    assert!(titlepage.contains("width=\"4\" height=\"3\""));
    let mi = read_metadata(&path).unwrap();
    assert_eq!(mi.cover.as_deref(), Some(image.as_slice()));
    assert_eq!(mi.title, title);
    assert_eq!(mi.authors, ["Ada North", "Smith & Co.", "Jean Lee"]);
    assert_eq!(mi.comments.as_deref(), Some("<p>A description</p>"));
    assert_eq!(
        mi.identifiers.get("doi").map(String::as_str),
        Some("10.1234/harbour")
    );
    let opf = std::str::from_utf8(&after["content.opf"]).unwrap();
    assert!(opf.contains("95b45439-e18b-41aa-8008-06b4b564bebb"));
    assert!(opf.contains("North, Ada"));
    bindery_formats::edit_epub(&path, &BTreeMap::new(), Some(None)).unwrap();
    assert!(read_metadata(&path).unwrap().cover.is_none());
    bindery_formats::edit_epub(&path, &BTreeMap::new(), Some(Some(&image))).unwrap();
    assert_eq!(read_metadata(&path).unwrap().cover.unwrap(), image);
    let previous = fs::read(&path).unwrap();
    assert!(
        bindery_formats::edit_epub(&path, &BTreeMap::new(), Some(Some(b"not artwork"))).is_err()
    );
    assert_eq!(fs::read(&path).unwrap(), previous);
}

#[test]
fn html_metadata_reports_only_declared_languages() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.html");
    for (attrs, meta, values) in [
        ("", "", vec![]),
        ("", "<META NAME='DC.LANGUAGE' CONTENT='es'>", vec!["spa"]),
        (" lang='en'", "", vec!["eng"]),
        (" xml:lang='fr-CA'", "", vec!["fra"]),
        (
            " lang='en'",
            "<meta name='DC.language' content='French, Spanish'>",
            vec!["fra", "spa"],
        ),
    ] {
        fs::write(
            &path,
            format!(
                "<html{attrs}><head><title>Logbook</title>{meta}</head><body>Entry</body></html>"
            ),
        )
        .unwrap();
        assert_eq!(read_metadata(&path).unwrap().languages, values);
    }
}

#[test]
fn update_guide_only_cover_preserves_wrapper_and_utf16_package() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("guide.epub");
    let mut writer = ZipWriter::new(fs::File::create(&path).unwrap());
    let mut archive = ZipArchive::new(fs::File::open(fixture()).unwrap()).unwrap();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).unwrap();
        if entry.name().unwrap() == "content.opf" {
            let mut text = String::new();
            entry.read_to_string(&mut text).unwrap();
            let text = text
                .replace("utf-8", "utf-16")
                .replace(r#"<meta name="cover" content="cover"/>"#, "");
            writer.start_file("content.opf", entry.options()).unwrap();
            writer.write_all(&[0xff, 0xfe]).unwrap();
            for x in text.encode_utf16() {
                writer.write_all(&x.to_le_bytes()).unwrap();
            }
        } else {
            writer.raw_copy_file(entry).unwrap();
        }
    }
    writer.finish().unwrap();
    let mut jpeg = Vec::new();
    image::RgbImage::new(3, 2)
        .write_to(
            &mut std::io::Cursor::new(&mut jpeg),
            image::ImageFormat::Jpeg,
        )
        .unwrap();
    bindery_formats::edit_epub(
        &path,
        &BTreeMap::from([("title".into(), "潮汐".into())]),
        Some(Some(&jpeg)),
    )
    .unwrap();
    let m = read_metadata(&path).unwrap();
    assert_eq!(m.cover.unwrap(), jpeg);
    assert_eq!(m.title, "潮汐");
    let mut archive = ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    let mut buf = vec![];
    archive
        .by_name("cover1.png")
        .unwrap()
        .read_to_end(&mut buf)
        .unwrap();
    assert_eq!(buf, jpeg);
    let mut bom = [0; 2];
    archive
        .by_name("content.opf")
        .unwrap()
        .read_exact(&mut bom)
        .unwrap();
    assert_eq!(bom, [0xff, 0xfe]);
}

#[test]
fn kobo_conversion_keeps_original_package_resources_and_sentence_positions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.kepub.epub");
    convert(&fixture(), &path).unwrap();
    let mut old = ZipArchive::new(fs::File::open(fixture()).unwrap()).unwrap();
    let mut new = ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    for i in 0..old.len() {
        let mut entry = old.by_index(i).unwrap();
        // ZIP directories are implicit in EPUB 3 output. Compare each resource.
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().unwrap().into_owned();
        let mut result = new.by_name(&name).unwrap();
        let mut bytes = vec![];
        result.read_to_end(&mut bytes).unwrap();
        if name.ends_with(".html") || name.ends_with(".xhtml") {
            let html = String::from_utf8(bytes).unwrap();
            let xml = roxmltree::Document::parse(&html).unwrap();
            assert!(
                xml.descendants()
                    .any(|n| n.attribute("id") == Some("book-columns"))
            );
            if name == "source.html" {
                let spans = xml
                    .descendants()
                    .filter(|n| n.attribute("class") == Some("koboSpan"))
                    .collect::<Vec<_>>();
                assert!(
                    spans
                        .iter()
                        .any(|n| n.text() == Some("La fenêtre donne sur la mer."))
                );
                assert!(
                    spans
                        .iter()
                        .all(|n| n.attribute("id").unwrap().starts_with("kobo."))
                );
            }
        } else if name != "content.opf" {
            let mut original = vec![];
            entry.read_to_end(&mut original).unwrap();
            assert_eq!(original, bytes, "{name}");
        }
    }
    assert!(new.by_name("kobo.js").is_ok());
}

#[test]
fn catalogue_opf_without_a_manifest_imports_metadata_and_relative_cover() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("metadata.opf");
    let cover = read_metadata(&fixture()).unwrap().cover.unwrap();
    fs::write(dir.path().join("cover.jpg"), &cover).unwrap();
    fs::write(&path,r#"<package xmlns="http://www.idpf.org/2007/opf" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf"><metadata><dc:title>The Harbour</dc:title><dc:creator opf:file-as="North, Ada">Ada North</dc:creator><dc:language>fr</dc:language><meta name="calibre:rating" content="9"/><meta name="calibre:title_sort" content="Harbour, The"/></metadata><guide><reference type="cover" href="cover.jpg"/></guide></package>"#).unwrap();
    let m = read_metadata(&path).unwrap();
    assert_eq!(m.title, "The Harbour");
    assert_eq!(m.authors, ["Ada North"]);
    assert_eq!(m.author_sort.as_deref(), Some("North, Ada"));
    assert_eq!(m.title_sort.as_deref(), Some("Harbour, The"));
    assert_eq!(m.rating, Some(9.));
    assert_eq!(m.languages, ["fra"]);
    assert_eq!(m.cover, Some(cover));
}
