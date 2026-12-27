use std::{
    fs,
    io::{Cursor, Read, Write},
    path::Path,
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

pub const CONTAINER_XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;

pub fn solid_image(w: u32, h: u32, rgb: [u8; 3], fmt: image::ImageFormat) -> Vec<u8> {
    let mut out = Vec::new();
    image::RgbImage::from_pixel(w, h, image::Rgb(rgb))
        .write_to(&mut Cursor::new(&mut out), fmt)
        .unwrap();
    out
}

pub fn png_bytes(w: u32, h: u32) -> Vec<u8> {
    solid_image(w, h, [20, 110, 200], image::ImageFormat::Png)
}

pub fn jpeg_bytes(w: u32, h: u32) -> Vec<u8> {
    solid_image(w, h, [100, 50, 150], image::ImageFormat::Jpeg)
}

pub fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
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

pub fn write_epub(path: &Path, opf: &str, extra: &[(&str, &[u8])]) {
    let file = fs::File::create(path).unwrap();
    let mut writer = ZipWriter::new(file);
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let defl = SimpleFileOptions::default();
    writer.start_file("mimetype", stored).unwrap();
    writer.write_all(b"application/epub+zip").unwrap();
    writer.start_file("META-INF/container.xml", defl).unwrap();
    writer.write_all(CONTAINER_XML.as_bytes()).unwrap();
    writer.start_file("content.opf", defl).unwrap();
    writer.write_all(opf.as_bytes()).unwrap();
    for (name, data) in extra {
        writer.start_file(*name, defl).unwrap();
        writer.write_all(data).unwrap();
    }
    writer.finish().unwrap();
}

pub fn read_zip_string(path: &Path, name: &str) -> String {
    let mut z = ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    let mut s = String::new();
    z.by_name(name).unwrap().read_to_string(&mut s).unwrap();
    s
}

pub fn read_zip_bytes(path: &Path, name: &str) -> Vec<u8> {
    let mut z = ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    let mut v = Vec::new();
    z.by_name(name).unwrap().read_to_end(&mut v).unwrap();
    v
}

pub fn build_pdb(name: &[u8], type_creator: [u8; 8], records: &[&[u8]]) -> Vec<u8> {
    let mut pdb = vec![0u8; 78 + records.len() * 8];
    let n = name.len().min(31);
    pdb[..n].copy_from_slice(&name[..n]);
    pdb[60..68].copy_from_slice(&type_creator);
    pdb[76..78].copy_from_slice(&(records.len() as u16).to_be_bytes());
    let mut offset = pdb.len() as u32;
    for (i, rec) in records.iter().enumerate() {
        let at = 78 + i * 8;
        pdb[at..at + 4].copy_from_slice(&offset.to_be_bytes());
        pdb[at + 5..at + 8].copy_from_slice(&((i as u32 + 1).to_be_bytes()[1..4]));
        offset += rec.len() as u32;
    }
    for rec in records {
        pdb.extend_from_slice(rec);
    }
    pdb
}

pub fn sample_pdf_doc(text: &str) -> lopdf::Document {
    use lopdf::{
        Object, Stream,
        content::{Content, Operation},
        dictionary,
    };
    let mut doc = lopdf::Document::with_version("1.4");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let resources_id = doc.add_object(dictionary! {
        "Font" => dictionary! { "F1" => font_id },
    });
    let content = Content {
        operations: vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 12.into()]),
            Operation::new("Td", vec![72.into(), 720.into()]),
            Operation::new("Tj", vec![Object::string_literal(text)]),
            Operation::new("ET", vec![]),
        ],
    };
    let content_id = doc.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "Resources" => resources_id,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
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
    doc
}

pub fn sample_pdf(path: &Path, text: &str) {
    let mut doc = sample_pdf_doc(text);
    doc.save(path).unwrap();
}
