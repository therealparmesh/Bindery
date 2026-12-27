//! Add an incremental Info/XMP revision; publisher pages and the original revision are retained.
mod xmp;
use crate::metadata::{BookMetadata, save_edited, split_comma_tags};
use lopdf::{Dictionary, Document, IncrementalDocument, Object, Stream, dictionary};
use std::{collections::BTreeMap, fs, path::Path, sync::Arc};
type Result<T> = std::result::Result<T, String>;
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
pub(crate) const FIELDS: &[&str] = &[
    "title",
    "authors",
    "publisher",
    "tags",
    "comments",
    "languages",
    "identifiers",
    "pubdate",
    "series",
    "series_index",
    "rating",
    "author_sort",
    "title_sort",
    "user_metadata",
];
fn packet(doc: &Document) -> Result<Option<Vec<u8>>> {
    let catalog = doc.catalog().map_err(err)?;
    if !catalog.has(b"Metadata") {
        return Ok(None);
    }
    let reference = catalog.get(b"Metadata").map_err(err)?;
    let obj = doc.dereference(reference).map_err(err)?.1;
    if matches!(obj, Object::Null) {
        return Ok(None);
    }
    let stream = obj.as_stream().map_err(err)?;
    Ok(Some(
        stream
            .get_plain_content_with_limit(16 * 1024 * 1024)
            .map_err(err)?,
    ))
}
fn info(doc: &Document) -> Option<&Dictionary> {
    doc.trailer
        .get(b"Info")
        .ok()
        .and_then(|v| doc.dereference(v).ok()?.1.as_dict().ok())
}
fn picture(bytes: Vec<u8>) -> Option<Vec<u8>> {
    use hayro::{hayro_interpret::InterpreterSettings, hayro_syntax::Pdf};
    let pdf = Pdf::new(Arc::new(bytes)).ok()?;
    let page = pdf.pages().first()?;
    let (w, h) = page.render_dimensions();
    if !w.is_finite() || !h.is_finite() || w < 1. || h < 1. {
        return None;
    }
    let scale = (150.0_f32 / 72.0).min(2400. / w.max(h));
    if w * scale < 1. || h * scale < 1. {
        return None;
    }
    let pix = hayro::render(
        page,
        &hayro::RenderCache::new(),
        &InterpreterSettings::default(),
        &hayro::RenderSettings::default(),
        &hayro::PixmapSettings {
            x_scale: scale,
            y_scale: scale,
            ..Default::default()
        },
    );
    // Composite the premultiplied RGBA surface onto the white stock page background.
    let rgb: Vec<_> = pix
        .data_as_u8_slice()
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| {
            [
                p[0].saturating_add(255 - p[3]),
                p[1].saturating_add(255 - p[3]),
                p[2].saturating_add(255 - p[3]),
            ]
        })
        .collect();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85)
        .encode(
            &rgb,
            pix.width().into(),
            pix.height().into(),
            image::ExtendedColorType::Rgb8,
        )
        .ok()?;
    Some(out)
}
pub(crate) fn read(path: &Path) -> Result<BookMetadata> {
    let bytes = fs::read(path).map_err(err)?;
    let doc = Document::load_mem(&bytes).map_err(err)?;
    let value = |k: &[u8]| {
        info(&doc)
            .and_then(|i| i.get(k).ok())
            .and_then(|s| doc.dereference(s).ok().map(|(_, o)| o).or(Some(s)))
            .and_then(|s| lopdf::decode_text_string(s).ok())
            .filter(|s| !s.trim().is_empty())
    };
    let mut m = BookMetadata {
        title: value(b"Title").unwrap_or_default(),
        authors: value(b"Author")
            .map(|s| crate::edit::split_authors_with_tweak(&s))
            .unwrap_or_else(|| vec!["Unknown".into()]),
        tags: value(b"Keywords")
            .map(|s| split_comma_tags(&s).map(str::to_owned).collect())
            .unwrap_or_default(),
        ..Default::default()
    };
    if let Some(subject) = value(b"Subject")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        && !m.tags.iter().any(|t| t.eq_ignore_ascii_case(&subject))
    {
        m.tags.insert(0, subject);
    }
    if let Some(content) = packet(&doc).ok().flatten() {
        xmp::read(&content, &mut m);
    }
    drop(doc);
    m.cover = picture(bytes);
    Ok(m)
}
pub(crate) fn edit(path: &Path, fields: &BTreeMap<String, String>) -> Result<()> {
    if let Some(k) = fields.keys().find(|k| !FIELDS.contains(&k.as_str())) {
        return Err(format!("PDF cannot write {k}"));
    }
    if fields.is_empty() {
        return Ok(());
    }
    let bytes = fs::read(path).map_err(err)?;
    let doc = Document::load_mem(&bytes).map_err(err)?;
    if doc.is_encrypted() {
        return Err("Cannot edit metadata in an encrypted PDF".into());
    }
    let previous = packet(&doc)?;
    let content = xmp::update(previous.as_deref(), fields)?;
    let root = doc
        .trailer
        .get(b"Root")
        .and_then(Object::as_reference)
        .map_err(err)?;
    let mut catalog = doc.catalog().map_err(err)?.clone();
    let mut properties = info(&doc).cloned().unwrap_or_default();
    for (key, pdf_key) in [
        ("title", "Title"),
        ("authors", "Author"),
        ("tags", "Keywords"),
    ] {
        if let Some(value) = fields.get(key) {
            let stored = match key {
                "authors" => crate::edit::join_authors(crate::edit::split_authors(value)),
                "tags" => split_comma_tags(value).collect::<Vec<_>>().join(", "),
                _ => value.trim().to_owned(),
            };
            if stored.is_empty() {
                properties.remove(pdf_key.as_bytes());
            } else {
                properties.set(pdf_key, lopdf::text_string(&stored));
            }
            if key == "tags" {
                properties.remove(b"Subject");
            }
        }
    }
    let mut next = IncrementalDocument::create_from(bytes, doc);
    let aid = next.new_document.add_object(properties);
    let mid = next.new_document.add_object(Stream::new(
        dictionary! {"Type"=>"Metadata","Subtype"=>"XML"},
        content,
    ));
    catalog.set("Metadata", mid);
    next.new_document.set_object(root, catalog);
    next.new_document.trailer.set("Info", aid);
    save_edited(path, |file| next.save_to(file).map_err(err))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_pdf(metadata_obj: Option<Object>, author: Option<&str>) -> Vec<u8> {
        let mut doc = Document::with_version("1.4");
        let pages_id = doc.new_object_id();
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![Object::Reference(page_id)],
                "Count" => 1,
            }),
        );
        let mut catalog = dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        };
        if let Some(meta) = metadata_obj {
            catalog.set("Metadata", meta);
        }
        let catalog_id = doc.add_object(catalog);
        let mut info = dictionary! {
            "Title" => lopdf::text_string("NullMeta"),
        };
        if let Some(a) = author {
            info.set("Author", lopdf::text_string(a));
        }
        let info_id = doc.add_object(info);
        doc.trailer.set("Root", catalog_id);
        doc.trailer.set("Info", info_id);
        let mut out = Vec::new();
        doc.save_to(&mut out).unwrap();
        out
    }

    #[test]
    fn catalog_metadata_null_reads_and_edits_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        // Direct /Metadata null
        let direct = dir.path().join("direct_null.pdf");
        fs::write(&direct, minimal_pdf(Some(Object::Null), None)).unwrap();
        assert_eq!(read(&direct).unwrap().title, "NullMeta");
        edit(
            &direct,
            &BTreeMap::from([("title".into(), "Updated Direct".into())]),
        )
        .unwrap();
        assert_eq!(read(&direct).unwrap().title, "Updated Direct");

        // Indirect /Metadata -> Object::Null
        let mut doc = Document::load_mem(&minimal_pdf(None, None)).unwrap();
        let null_id = doc.add_object(Object::Null);
        let root_id = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
        doc.get_object_mut(root_id)
            .unwrap()
            .as_dict_mut()
            .unwrap()
            .set("Metadata", Object::Reference(null_id));
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        let indirect = dir.path().join("indirect_null.pdf");
        fs::write(&indirect, bytes).unwrap();
        assert_eq!(read(&indirect).unwrap().title, "NullMeta");
        edit(
            &indirect,
            &BTreeMap::from([("title".into(), "Updated Indirect".into())]),
        )
        .unwrap();
        assert_eq!(read(&indirect).unwrap().title, "Updated Indirect");
    }

    #[test]
    fn read_splits_pdf_info_author_with_tweak_regex() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("authors.pdf");
        fs::write(&path, minimal_pdf(None, Some("Alice and Bob with Carol"))).unwrap();
        assert_eq!(read(&path).unwrap().authors, vec!["Alice", "Bob", "Carol"]);
    }
}
