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
pub(crate) fn parse_pdf_date_fixed(raw: &str) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    use chrono::TimeZone;
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let body = s
        .strip_prefix("D:")
        .or_else(|| s.strip_prefix("d:"))
        .unwrap_or(s)
        .trim();
    if body.len() >= 5
        && body.as_bytes()[4] == b'-'
        && let Some(dt) = xmp::parse_xmp_date_fixed(body)
    {
        return Some(dt);
    }
    let digits_end = body
        .bytes()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(body.len());
    let digits = &body[..digits_end];
    if !matches!(digits.len(), 4 | 6 | 8 | 10 | 12 | 14) {
        return None;
    }
    let year: i32 = digits[0..4].parse().ok()?;
    let month: u32 = digits.get(4..6).and_then(|v| v.parse().ok()).unwrap_or(1);
    let day: u32 = digits.get(6..8).and_then(|v| v.parse().ok()).unwrap_or(1);
    let hour: u32 = digits.get(8..10).and_then(|v| v.parse().ok()).unwrap_or(0);
    let min: u32 = digits.get(10..12).and_then(|v| v.parse().ok()).unwrap_or(0);
    let sec: u32 = digits.get(12..14).and_then(|v| v.parse().ok()).unwrap_or(0);
    let naive = chrono::NaiveDate::from_ymd_opt(year, month, day)?.and_hms_opt(hour, min, sec)?;
    let tz = body[digits_end..].trim();
    let offset_secs: i32 = if tz.is_empty()
        || tz.eq_ignore_ascii_case("z")
        || matches!(
            tz,
            "Z00'00'" | "Z00'00" | "Z00:00" | "Z0000" | "z00'00'" | "z00'00" | "z00:00" | "z0000"
        ) {
        0
    } else {
        if digits.len() == 4
            && tz.starts_with('-')
            && !tz.contains(['\'', ':'])
            && !(tz.len() == 5 && tz[1..].bytes().all(|b| b.is_ascii_digit()))
        {
            return None;
        }
        let rest = tz.strip_prefix('+').or_else(|| tz.strip_prefix('-'))?;
        let sign = if tz.starts_with('-') { -1 } else { 1 };
        let rest_clean = rest.trim_end_matches('\'');
        let (hh_str, mm_str) = if let Some((h, m)) = rest_clean.split_once(['\'', ':']) {
            (h, m.trim_end_matches('\''))
        } else if rest_clean.len() == 4 && rest_clean.bytes().all(|b| b.is_ascii_digit()) {
            (&rest_clean[..2], &rest_clean[2..4])
        } else {
            (rest_clean, "")
        };
        if hh_str.is_empty()
            || hh_str.len() > 2
            || !hh_str.bytes().all(|b| b.is_ascii_digit())
            || mm_str.len() > 2
            || !mm_str.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let tz_h: i32 = hh_str.parse().ok()?;
        let tz_m: i32 = if mm_str.is_empty() {
            0
        } else {
            mm_str.parse().ok()?
        };
        if !(0..=23).contains(&tz_h) || !(0..=59).contains(&tz_m) {
            return None;
        }
        sign * (tz_h * 3600 + tz_m * 60)
    };
    let offset = chrono::FixedOffset::east_opt(offset_secs)?;
    offset.from_local_datetime(&naive).single()
}

fn parse_pdf_date(raw: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    parse_pdf_date_fixed(raw).map(|dt| dt.with_timezone(&chrono::Utc))
}
struct InfoMetadata {
    title: Option<String>,
    authors: Option<Vec<String>>,
    tags: Vec<String>,
    mod_date: Option<chrono::DateTime<chrono::Utc>>,
}

fn read_info(doc: &Document) -> InfoMetadata {
    let value = |k: &[u8]| {
        info(doc)
            .and_then(|i| i.get(k).ok())
            .and_then(|s| doc.dereference(s).ok().map(|(_, o)| o).or(Some(s)))
            .and_then(|s| lopdf::decode_text_string(s).ok())
            .filter(|s| !s.trim().is_empty())
    };
    let title = value(b"Title");
    let authors = value(b"Author")
        .map(|s| crate::edit::split_authors_with_tweak(&s))
        .filter(|v| !v.is_empty());
    let mut tags: Vec<String> = value(b"Keywords")
        .map(|s| split_comma_tags(&s).map(str::to_owned).collect())
        .unwrap_or_default();
    if let Some(subject) = value(b"Subject")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        && !tags.iter().any(|t| t.eq_ignore_ascii_case(&subject))
    {
        tags.insert(0, subject);
    }
    let mod_date = value(b"ModDate").and_then(|s| parse_pdf_date(&s));
    InfoMetadata {
        title,
        authors,
        tags,
        mod_date,
    }
}

pub(crate) fn read(path: &Path) -> Result<BookMetadata> {
    let bytes = fs::read(path).map_err(err)?;
    let doc = Document::load_mem(&bytes).map_err(err)?;
    let info_meta = read_info(&doc);
    let mut m = BookMetadata::default();
    let xmp_date = packet(&doc)
        .ok()
        .flatten()
        .and_then(|content| xmp::read(&content, &mut m));
    let prefer_info = matches!(
        (info_meta.mod_date, xmp_date),
        (Some(info_dt), Some(xmp_dt)) if info_dt > xmp_dt
    );
    if let Some(title) = info_meta.title
        && (prefer_info || m.title.is_empty())
    {
        m.title = title;
    }
    if let Some(authors) = info_meta.authors {
        if prefer_info || m.authors.is_empty() {
            m.authors = authors;
        }
    } else if m.authors.is_empty() {
        m.authors.push("Unknown".into());
    }
    if !info_meta.tags.is_empty() && (prefer_info || m.tags.is_empty()) {
        m.tags = info_meta.tags;
    }
    drop(doc);
    m.cover = picture(bytes);
    Ok(m)
}
pub(crate) fn edit(path: &Path, fields: &BTreeMap<String, String>) -> Result<()> {
    edit_with_options(path, fields, false)
}
pub(crate) fn edit_with_options(
    path: &Path,
    fields: &BTreeMap<String, String>,
    merge_identifiers: bool,
) -> Result<()> {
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
    let info_meta = read_info(&doc);
    let xmp_date = previous
        .as_deref()
        .and_then(|content| xmp::read(content, &mut BookMetadata::default()));
    let prefer_info = matches!(
        (info_meta.mod_date, xmp_date),
        (Some(info_dt), Some(xmp_dt)) if info_dt > xmp_dt
    ) || previous
        .as_deref()
        .is_some_and(xmp::has_nitro_corrupt_title);
    let seeded;
    let xmp_fields = if prefer_info {
        let mut merged = fields.clone();
        if !merged.contains_key("title")
            && let Some(title) = info_meta.title
        {
            merged.insert("title".into(), title);
        }
        if !merged.contains_key("authors")
            && let Some(authors) = info_meta.authors
        {
            merged.insert("authors".into(), crate::edit::join_authors(authors));
        }
        if !merged.contains_key("tags") && !info_meta.tags.is_empty() {
            merged.insert("tags".into(), info_meta.tags.join(", "));
        }
        seeded = merged;
        &seeded
    } else {
        fields
    };
    let content = xmp::update(previous.as_deref(), xmp_fields, merge_identifiers)?;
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

    fn pdf_with_info_and_xmp(info_entries: &[(&str, &str)], xmp_xml: &str) -> Vec<u8> {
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
        let xmp_id = doc.add_object(Stream::new(
            dictionary! {"Type" => "Metadata", "Subtype" => "XML"},
            xmp_xml.as_bytes().to_vec(),
        ));
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
            "Metadata" => xmp_id,
        });
        let mut info = Dictionary::new();
        for &(k, v) in info_entries {
            info.set(k, lopdf::text_string(v));
        }
        let info_id = doc.add_object(info);
        doc.trailer.set("Root", catalog_id);
        doc.trailer.set("Info", info_id);
        let mut out = Vec::new();
        doc.save_to(&mut out).unwrap();
        out
    }

    #[test]
    fn pdf_info_mod_date_newer_than_xmp_retains_info_title_authors_and_tags() {
        let dir = tempfile::tempdir().unwrap();

        let xmp = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
            <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
                <rdf:Description rdf:about=""
                    xmlns:dc="http://purl.org/dc/elements/1.1/"
                    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
                    xmp:MetadataDate="2024-05-10T12:00:00Z"
                    xmp:ModifyDate="2024-05-10T14:00:00Z">
                    <dc:title><rdf:Alt><rdf:li xml:lang="x-default">Older XMP Title</rdf:li></rdf:Alt></dc:title>
                    <dc:creator><rdf:Seq><rdf:li>Older XMP Author</rdf:li></rdf:Seq></dc:creator>
                    <dc:subject><rdf:Bag><rdf:li>OldTag</rdf:li></rdf:Bag></dc:subject>
                    <dc:publisher><rdf:Bag><rdf:li>XMP Publisher</rdf:li></rdf:Bag></dc:publisher>
                </rdf:Description>
            </rdf:RDF>
        </x:xmpmeta>"#;

        // 1. Info ModDate (15:00Z via -05'00' offset = 10:00-05:00 -> 15:00Z) > max(12:00Z, 14:00Z):
        // Info title, authors, tags win; XMP-only publisher is still retained.
        let newer_info = dir.path().join("newer_info.pdf");
        fs::write(
            &newer_info,
            pdf_with_info_and_xmp(
                &[
                    ("Title", "Newer Info Title"),
                    ("Author", "Info Author"),
                    ("Keywords", "InfoTag1, InfoTag2"),
                    ("ModDate", "D:20240510100000-05'00'"),
                ],
                xmp,
            ),
        )
        .unwrap();
        let meta = read(&newer_info).unwrap();
        assert_eq!(meta.title, "Newer Info Title");
        assert_eq!(meta.authors, vec!["Info Author"]);
        assert_eq!(meta.tags, vec!["InfoTag1", "InfoTag2"]);
        assert_eq!(meta.publisher.as_deref(), Some("XMP Publisher"));

        // 2. Info ModDate strictly between MetadataDate (12:00Z) and ModifyDate (14:00Z):
        // max(MetadataDate, ModifyDate) is 14:00Z >= 13:00Z, so XMP wins.
        let older_than_modify = dir.path().join("older_than_modify.pdf");
        fs::write(
            &older_than_modify,
            pdf_with_info_and_xmp(
                &[
                    ("Title", "Stale Info Title"),
                    ("Author", "Stale Info Author"),
                    ("Keywords", "StaleTag"),
                    ("ModDate", "D:20240510130000Z"),
                ],
                xmp,
            ),
        )
        .unwrap();
        let meta2 = read(&older_than_modify).unwrap();
        assert_eq!(meta2.title, "Older XMP Title");
        assert_eq!(meta2.authors, vec!["Older XMP Author"]);
        assert_eq!(meta2.tags, vec!["OldTag"]);

        // 3. Equal instant (14:00Z == 14:00Z): XMP wins (must be strictly newer).
        let equal_instant = dir.path().join("equal_instant.pdf");
        fs::write(
            &equal_instant,
            pdf_with_info_and_xmp(
                &[
                    ("Title", "Equal Info Title"),
                    ("Author", "Equal Info Author"),
                    ("Keywords", "EqualTag"),
                    ("ModDate", "D:20240510160000+02'00'"),
                ],
                xmp,
            ),
        )
        .unwrap();
        let meta3 = read(&equal_instant).unwrap();
        assert_eq!(meta3.title, "Older XMP Title");
        assert_eq!(meta3.authors, vec!["Older XMP Author"]);
        assert_eq!(meta3.tags, vec!["OldTag"]);

        // 4. Info ModDate is newer, but Info omits Author and Keywords:
        // Info Title wins, while absent Info fields fall back to XMP.
        let partial_info = dir.path().join("partial_info.pdf");
        fs::write(
            &partial_info,
            pdf_with_info_and_xmp(
                &[
                    ("Title", "Partial Newer Title"),
                    ("ModDate", "D:20240510150000Z"),
                ],
                xmp,
            ),
        )
        .unwrap();
        let meta4 = read(&partial_info).unwrap();
        assert_eq!(meta4.title, "Partial Newer Title");
        assert_eq!(meta4.authors, vec!["Older XMP Author"]);
        assert_eq!(meta4.tags, vec!["OldTag"]);
    }

    #[test]
    fn partial_edit_preserves_newer_info_title_authors_and_tags_when_xmp_is_stale() {
        let dir = tempfile::tempdir().unwrap();
        let xmp = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
            <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
                <rdf:Description rdf:about=""
                    xmlns:dc="http://purl.org/dc/elements/1.1/"
                    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
                    xmp:MetadataDate="2024-05-10T12:00:00Z">
                    <dc:title><rdf:Alt><rdf:li xml:lang="x-default">Stale XMP Title</rdf:li></rdf:Alt></dc:title>
                    <dc:creator><rdf:Seq><rdf:li>Stale XMP Author</rdf:li></rdf:Seq></dc:creator>
                    <dc:subject><rdf:Bag><rdf:li>StaleTag</rdf:li></rdf:Bag></dc:subject>
                </rdf:Description>
            </rdf:RDF>
        </x:xmpmeta>"#;

        // 1. Partial edit (publisher only) carries newer Info Title/Author/Keywords into XMP.
        let full = dir.path().join("newer_info_partial_edit.pdf");
        fs::write(
            &full,
            pdf_with_info_and_xmp(
                &[
                    ("Title", "Newer Info Title"),
                    ("Author", "Alice and Bob"),
                    ("Keywords", "InfoTag1, InfoTag2"),
                    ("ModDate", "D:20240510150000Z"),
                ],
                xmp,
            ),
        )
        .unwrap();
        edit(
            &full,
            &BTreeMap::from([("publisher".into(), "Acme".into())]),
        )
        .unwrap();
        let after = read(&full).unwrap();
        assert_eq!(after.title, "Newer Info Title");
        assert_eq!(after.authors, vec!["Alice", "Bob"]);
        assert_eq!(after.tags, vec!["InfoTag1", "InfoTag2"]);
        assert_eq!(after.publisher.as_deref(), Some("Acme"));

        // 2. When newer Info omits Author/Keywords, partial edit keeps Info Title without clearing XMP fields.
        let partial = dir.path().join("newer_info_missing_fields_edit.pdf");
        fs::write(
            &partial,
            pdf_with_info_and_xmp(
                &[
                    ("Title", "Partial Newer Title"),
                    ("ModDate", "D:20240510150000Z"),
                ],
                xmp,
            ),
        )
        .unwrap();
        edit(
            &partial,
            &BTreeMap::from([("publisher".into(), "Acme".into())]),
        )
        .unwrap();
        let after_partial = read(&partial).unwrap();
        assert_eq!(after_partial.title, "Partial Newer Title");
        assert_eq!(after_partial.authors, vec!["Stale XMP Author"]);
        assert_eq!(after_partial.tags, vec!["StaleTag"]);
        assert_eq!(after_partial.publisher.as_deref(), Some("Acme"));
    }

    #[test]
    fn partial_edit_on_nitro_corrupted_xmp_preserves_info_title_and_writes_new_fields() {
        let dir = tempfile::tempdir().unwrap();
        let nitro_xmp = r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
    <rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/">
      <xmp:CreateDate>2010-11-11T21:31:17+02:00</xmp:CreateDate>
      <xmp:CreatorTool>\376\377\000A\000p\000p</xmp:CreatorTool>
    </rdf:Description>
    <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/">
      <dc:title><rdf:Alt><rdf:li xml:lang="x-default">\376\377\000O\000l\000d</rdf:li></rdf:Alt></dc:title>
    </rdf:Description>
  </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#;
        let path = dir.path().join("nitro.pdf");
        fs::write(
            &path,
            pdf_with_info_and_xmp(
                &[("Title", "Clean Title"), ("Author", "Clean Author")],
                nitro_xmp,
            ),
        )
        .unwrap();

        edit(
            &path,
            &BTreeMap::from([("publisher".into(), "Acme".into())]),
        )
        .unwrap();

        let after = read(&path).unwrap();
        assert_eq!(after.title, "Clean Title");
        assert_eq!(after.authors, vec!["Clean Author"]);
        assert_eq!(after.publisher.as_deref(), Some("Acme"));
        assert_eq!(after.pubdate.as_deref(), Some("2010-11-11T21:31:17+02:00"));

        let doc = Document::load(&path).unwrap();
        let raw_xmp = String::from_utf8(packet(&doc).unwrap().unwrap()).unwrap();
        assert!(
            !raw_xmp.contains(r"\376\377"),
            "repaired XMP packet must not contain Nitro BOM escapes: {raw_xmp}"
        );
    }

    #[test]
    fn parse_pdf_date_fixed_accepts_year_only_negative_offsets_and_rejects_invalid_iso_months() {
        for raw in [
            "D:2024-05'00'",
            "2024-05'00'",
            "D:2024-0500",
            "D:2024-05:00",
        ] {
            let dt = parse_pdf_date_fixed(raw).unwrap_or_else(|| panic!("failed to parse {raw}"));
            assert_eq!(dt.to_rfc3339(), "2024-01-01T00:00:00-05:00");
        }
        for invalid in [
            "2024-13",
            "2024-00",
            "2024-23",
            "2024-0",
            "D:2024-13",
            "D:2024-00",
            "D:2024-+05'00'",
            "D:20240510++05'00'",
            "D:20240510-05'+30'",
            "2024-+05",
        ] {
            assert!(
                parse_pdf_date_fixed(invalid).is_none(),
                "invalid PDF date must be rejected: {invalid}"
            );
        }
    }
}
