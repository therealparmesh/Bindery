//! Selective edits to OPC properties and the package thumbnail. Document parts stay intact.
use crate::escape_xml_text as xml_escape;
use crate::metadata::{
    self, BookMetadata, DC, node_text, parse_xml_dtd, save_edited_with_meta, xml_source,
};
use roxmltree::Document;
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::Write,
    path::Path,
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};
const RELS: &str = "_rels/.rels";
const TYPES: &str = "[Content_Types].xml";
const PR: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const CT: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
const CP: &str = "http://schemas.openxmlformats.org/package/2006/metadata/core-properties";
const EP: &str = "http://schemas.openxmlformats.org/officeDocument/2006/extended-properties";
const CORE: &str = "metadata/core-properties";
const APP: &str = "extended-properties";
const THUMB: &str = "metadata/thumbnail";
type Changes = BTreeMap<String, Vec<u8>>;
type Result<T> = std::result::Result<T, String>;

fn is_rel_kind(rel_type: &str, kind: &str) -> bool {
    rel_type.ends_with(&format!("/{kind}"))
        || (kind == APP && rel_type.ends_with("/extendedProperties"))
}

fn part(rels: &str, kind: &str) -> Result<Option<String>> {
    let d = parse_xml_dtd(rels).map_err(|e| e.to_string())?;
    for r in d.root_element().children().filter(|r| r.is_element()) {
        if r.attribute("Type").is_some_and(|s| is_rel_kind(s, kind)) {
            if r.attribute("TargetMode") == Some("External") {
                return Err("External document property part".into());
            }
            let target = r.attribute("Target").ok_or("Missing relationship target")?;
            return metadata::resolve(
                RELS.trim_start_matches("_rels/"),
                target.trim_start_matches('/'),
            )
            .map(Some)
            .ok_or_else(|| "Invalid document property path".into());
        }
    }
    Ok(None)
}
/// Replace selected direct children while retaining unrelated properties and extension markup.
fn children_in_doc(
    src: &str,
    d: &Document<'_>,
    drop: impl Fn(roxmltree::Node<'_, '_>) -> bool,
    add: &str,
) -> Result<String> {
    let root = d.root_element();
    let mut out = src.to_owned();
    if let Some((range, expanded)) = metadata::expand_self_closing(src, root, add) {
        out.replace_range(range, &expanded);
    } else {
        let range = root.range();
        let end = &src[range.clone()];
        let remove: Vec<_> = root
            .children()
            .filter(|n| n.is_element() && drop(*n))
            .map(|n| n.range())
            .collect();
        let pos = end.rfind("</").ok_or("Missing XML closing tag")? + range.start;
        out.insert_str(pos, add);
        for range in remove.into_iter().rev() {
            out.replace_range(range, "");
        }
    }
    parse_xml_dtd(&out).map_err(|e| e.to_string())?;
    Ok(out)
}
fn children(
    src: &str,
    drop: impl Fn(roxmltree::Node<'_, '_>) -> bool,
    add: &str,
) -> Result<String> {
    let d = parse_xml_dtd(src).map_err(|e| e.to_string())?;
    children_in_doc(src, &d, drop, add)
}
fn relationship(rels: &mut String, kind: &str, target: Option<&str>) -> Result<()> {
    let old = parse_xml_dtd(rels).map_err(|e| e.to_string())?;
    let current = old
        .root_element()
        .children()
        .find(|r| r.attribute("Type").is_some_and(|v| is_rel_kind(v, kind)));
    let id = current
        .and_then(|r| r.attribute("Id"))
        .map(str::to_owned)
        .unwrap_or_else(|| {
            (1..)
                .map(|i| format!("rIdCalibre{i}"))
                .find(|id| {
                    !old.root_element()
                        .children()
                        .any(|r| r.attribute("Id") == Some(id))
                })
                .unwrap()
        });
    let base = if kind == APP {
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
    } else {
        PR
    };
    let typ = current
        .and_then(|r| r.attribute("Type"))
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{base}/{kind}"));
    let add = target.map_or(String::new(), |t| {
        format!(
            "<Relationship xmlns=\"{PR}\" Id=\"{}\" Type=\"{}\" Target=\"{}\"/>",
            xml_escape(&id),
            xml_escape(&typ),
            xml_escape(t)
        )
    });
    *rels = children_in_doc(
        rels,
        &old,
        |r| r.attribute("Type").is_some_and(|v| is_rel_kind(v, kind)),
        &add,
    )?;
    Ok(())
}
fn content_type(types: &mut String, target: &str, mime: &str) -> Result<()> {
    let name = format!("/{target}");
    *types = children(
        types,
        |n| {
            n.tag_name().name() == "Override"
                && n.attribute("PartName")
                    .is_some_and(|s| s.eq_ignore_ascii_case(&name))
        },
        &format!(
            "<Override xmlns=\"{CT}\" PartName=\"{}\" ContentType=\"{mime}\"/>",
            xml_escape(&name)
        ),
    )?;
    Ok(())
}
fn remove_content_type(types: &mut String, target: &str) -> Result<()> {
    let name = format!("/{target}");
    *types = children(
        types,
        |n| {
            n.tag_name().name() == "Override"
                && n.attribute("PartName")
                    .is_some_and(|s| s.eq_ignore_ascii_case(&name))
        },
        "",
    )?;
    Ok(())
}
fn rel_references(rels: &str, target: &str) -> Result<bool> {
    let d = parse_xml_dtd(rels).map_err(|e| e.to_string())?;
    for r in d.root_element().children().filter(|r| r.is_element()) {
        if r.attribute("TargetMode") == Some("External") {
            continue;
        }
        if let Some(t) = r.attribute("Target")
            && let Some(resolved) =
                metadata::resolve(RELS.trim_start_matches("_rels/"), t.trim_start_matches('/'))
            && resolved == target
        {
            return Ok(true);
        }
    }
    Ok(false)
}
fn props(
    z: &mut ZipArchive<File>,
    path: &str,
    kind: &str,
    values: &[(&str, &str, String)],
    changes: &mut Changes,
) -> Result<()> {
    if values.is_empty() {
        return Ok(());
    }
    let (ns, root) = if kind == CORE {
        (CP, "coreProperties")
    } else {
        (EP, "Properties")
    };
    let original = if z.index_for_name(path).is_some() {
        Some(xml_source(z, path)?)
    } else {
        None
    };
    let default = format!("<{root} xmlns=\"{ns}\"/>");
    let source = original
        .as_ref()
        .map_or(default.as_str(), |(s, _)| s.as_str());
    let doc = parse_xml_dtd(source).map_err(|e| e.to_string())?;
    if doc.root_element().tag_name().name() != root {
        return Err("Unexpected document properties part".into());
    }
    let root_ns = doc.root_element().tag_name().namespace();
    let inserted = values
        .iter()
        .map(|(ns, key, val)| {
            let escaped = xml_escape(val);
            if kind == APP {
                match root_ns {
                    Some(app_ns) => {
                        format!("<{key} xmlns=\"{}\">{escaped}</{key}>", xml_escape(app_ns))
                    }
                    None => format!("<{key}>{escaped}</{key}>"),
                }
            } else {
                format!("<{key} xmlns=\"{ns}\">{escaped}</{key}>")
            }
        })
        .collect::<String>();
    let text = children_in_doc(
        source,
        &doc,
        |n| {
            values.iter().any(|(ns, key, _)| {
                if kind == APP {
                    n.tag_name().name() == *key
                } else {
                    n.has_tag_name((*ns, *key))
                }
            })
        },
        &inserted,
    )?;
    changes.insert(
        path.into(),
        original.map_or_else(|| text.as_bytes().to_vec(), |(_, enc)| enc.encode(&text)),
    );
    Ok(())
}
fn properties(doc: &Document<'_>, ns: &str, key: &str) -> Option<String> {
    doc.root_element()
        .children()
        .find(|n| n.has_tag_name((ns, key)))
        .map(node_text)
        .filter(|v| !v.is_empty())
}

pub(crate) fn read(path: &Path) -> Result<BookMetadata> {
    let mut z =
        ZipArchive::new(File::open(path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let rels = metadata::xml(&mut z, RELS)?;
    let mut m = BookMetadata::default();
    if let Some(core) = part(&rels, CORE)? {
        let xml = metadata::xml(&mut z, &core)?;
        let d = parse_xml_dtd(&xml).map_err(|e| e.to_string())?;
        m.title = properties(&d, DC, "title").unwrap_or_default();
        m.authors = crate::split_authors(properties(&d, DC, "creator").as_deref().unwrap_or(""));
        if let Some(id) = properties(&d, DC, "identifier") {
            metadata::identifier(&mut m.identifiers, None, id.trim());
        }
        m.comments = properties(&d, DC, "description");
        m.tags = properties(&d, CP, "keywords")
            .unwrap_or_default()
            .split([',', ';', ':'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        m.languages = properties(&d, DC, "language")
            .into_iter()
            .map(|l| metadata::language(&l))
            .collect();
    }
    if let Some(app) = part(&rels, APP)? {
        let xml = metadata::xml(&mut z, &app)?;
        let d = parse_xml_dtd(&xml).map_err(|e| e.to_string())?;
        m.publisher = d
            .root_element()
            .children()
            .find(|n| n.tag_name().name() == "Company")
            .map(node_text)
            .filter(|s| !s.is_empty());
    }
    if let Some(t) = part(&rels, THUMB)? {
        m.cover = metadata::entry(&mut z, &t, 32 << 20)
            .ok()
            .filter(|b| image::guess_format(b).is_ok());
    }
    if m.cover.is_none() {
        let mut media: Vec<String> = (0..z.len())
            .filter_map(|i| {
                let entry = z.by_index(i).ok()?;
                if entry.is_dir() || entry.size() > 32 << 20 {
                    return None;
                }
                let name = entry.name().ok()?.into_owned();
                name.starts_with("word/media/").then_some(name)
            })
            .collect();
        media.sort_by(|a, b| {
            let a_cov = !a.to_ascii_lowercase().contains("cover");
            let b_cov = !b.to_ascii_lowercase().contains("cover");
            a_cov.cmp(&b_cov).then_with(|| a.cmp(b))
        });
        m.cover = media.into_iter().find_map(|name| {
            metadata::entry(&mut z, &name, 32 << 20)
                .ok()
                .filter(|b| image::guess_format(b).is_ok())
        });
    }
    Ok(m)
}

pub(crate) fn edit(
    path: &Path,
    fields: &BTreeMap<String, String>,
    cover: Option<Option<&[u8]>>,
) -> Result<()> {
    let info = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !info.is_file() {
        return Err("Choose a regular Word document".into());
    }
    if fields.is_empty() && cover.is_none() {
        return Ok(());
    }
    let mut z =
        ZipArchive::new(File::open(path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let (original_rels, re) = xml_source(&mut z, RELS)?;
    let (original_types, ce) = xml_source(&mut z, TYPES)?;
    let (mut rels, mut types) = (original_rels.clone(), original_types.clone());
    let mut changes = Changes::new();
    let mut core = vec![];
    let mut app = vec![];
    for (key, value) in fields {
        let v = value.clone();
        match key.as_str() {
            "title" => core.push((DC, "title", v)),
            "authors" => core.push((
                DC,
                "creator",
                crate::edit::join_authors(crate::edit::split_authors(value)),
            )),
            "comments" => core.push((DC, "description", v)),
            "tags" => core.push((CP, "keywords", v)),
            "languages" => {
                let v = value
                    .split(',')
                    .map(str::trim)
                    .find(|s| !s.is_empty())
                    .unwrap_or("");
                core.push((DC, "language", metadata::bcp47_or_short(v)));
            }
            "publisher" => app.push((EP, "Company", v)),
            k => return Err(format!("Word document properties do not support {k}")),
        }
    }
    for (kind, default, mime, values) in [
        (
            CORE,
            "docProps/core.xml",
            "application/vnd.openxmlformats-package.core-properties+xml",
            core,
        ),
        (
            APP,
            "docProps/app.xml",
            "application/vnd.openxmlformats-officedocument.extended-properties+xml",
            app,
        ),
    ] {
        if values.is_empty() {
            continue;
        }
        let p = part(&rels, kind)?.unwrap_or_else(|| default.into());
        props(&mut z, &p, kind, &values, &mut changes)?;
        relationship(&mut rels, kind, Some(&p))?;
        content_type(&mut types, &p, mime)?;
    }
    let mut removed_parts = HashSet::new();
    if let Some(cover) = cover {
        let previous = part(&rels, THUMB)?;
        let name = if let Some(bytes) = cover {
            let (mime, ext, payload) =
                match image::guess_format(bytes).map_err(|e| e.to_string())? {
                    image::ImageFormat::Png => ("image/png", "png", bytes.to_vec()),
                    image::ImageFormat::Jpeg => ("image/jpeg", "jpg", bytes.to_vec()),
                    image::ImageFormat::Gif | image::ImageFormat::WebP => {
                        let img = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
                        let mut out = std::io::Cursor::new(Vec::new());
                        image::DynamicImage::ImageRgb8(img.to_rgb8())
                            .write_to(&mut out, image::ImageFormat::Jpeg)
                            .map_err(|e| e.to_string())?;
                        ("image/jpeg", "jpg", out.into_inner())
                    }
                    _ => return Err("Choose a JPEG, PNG, GIF, or WebP document thumbnail".into()),
                };
            let p = (0..)
                .map(|i| {
                    if i == 0 {
                        format!("docProps/calibre-cover.{ext}")
                    } else {
                        format!("docProps/calibre-cover-{i}.{ext}")
                    }
                })
                .find(|n| z.index_for_name(n).is_none() || previous.as_ref() == Some(n))
                .unwrap();
            content_type(&mut types, &p, mime)?;
            changes.insert(p.clone(), payload);
            Some(p)
        } else {
            None
        };
        relationship(&mut rels, THUMB, name.as_deref())?;
        if let Some(old) = previous
            && name.as_deref() != Some(old.as_str())
            && !rel_references(&rels, &old)?
        {
            remove_content_type(&mut types, &old)?;
            removed_parts.insert(old);
        }
    }
    if rels != original_rels {
        changes.insert(RELS.into(), re.encode(&rels));
    }
    if types != original_types {
        changes.insert(TYPES.into(), ce.encode(&types));
    }
    save_edited_with_meta(
        path,
        &info,
        Some((true, "Document changed during the edit")),
        move |out| {
            let mut writer = ZipWriter::new(out);
            writer
                .set_raw_comment(z.comment().to_vec().into_boxed_slice())
                .map_err(|e| e.to_string())?;
            let mut seen = HashSet::new();
            for i in 0..z.len() {
                let f = z.by_index(i).map_err(|e| e.to_string())?;
                let key = f.name().map_err(|e| e.to_string())?.into_owned();
                if !seen.insert(key.clone()) {
                    return Err(format!("Duplicate document part {key}"));
                }
                if removed_parts.contains(&key) {
                    continue;
                }
                if let Some(bytes) = changes.remove(&key) {
                    writer
                        .start_file(key, f.options())
                        .map_err(|e| e.to_string())?;
                    writer.write_all(&bytes).map_err(|e| e.to_string())?;
                } else {
                    writer.raw_copy_file(f).map_err(|e| e.to_string())?;
                }
            }
            for (key, data) in changes {
                writer
                    .start_file(key, SimpleFileOptions::default())
                    .map_err(|e| e.to_string())?;
                writer.write_all(&data).map_err(|e| e.to_string())?;
            }
            writer.finish().map_err(|e| e.to_string())?;
            drop(z);
            Ok(())
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_docx(path: &Path, app_xml: Option<&str>) {
        let file = File::create(path).unwrap();
        let mut z = ZipWriter::new(file);
        let opts = SimpleFileOptions::default();
        let rels = if app_xml.is_some() {
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties" Target="docProps/app.xml"/></Relationships>"#
        } else {
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#
        };
        z.start_file(RELS, opts).unwrap();
        z.write_all(rels.as_bytes()).unwrap();
        z.start_file(TYPES, opts).unwrap();
        z.write_all(
            br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#,
        )
        .unwrap();
        if let Some(app) = app_xml {
            z.start_file("docProps/app.xml", opts).unwrap();
            z.write_all(app.as_bytes()).unwrap();
        }
        z.finish().unwrap();
    }

    fn read_app_xml(path: &Path) -> String {
        let mut z = ZipArchive::new(File::open(path).unwrap()).unwrap();
        metadata::xml(&mut z, "docProps/app.xml").unwrap()
    }

    #[test]
    fn edit_publisher_replaces_company_matching_app_root_namespace() {
        const STRICT_EP: &str = "http://purl.oclc.org/ooxml/officeDocument/extendedProperties";
        let dir = tempfile::tempdir().unwrap();

        let strict = dir.path().join("strict.docx");
        write_docx(
            &strict,
            Some(&format!(
                r#"<Properties xmlns="{STRICT_EP}"><Company>Old Strict</Company><Application>Word</Application></Properties>"#
            )),
        );
        edit(
            &strict,
            &BTreeMap::from([("publisher".into(), "New Strict".into())]),
            None,
        )
        .unwrap();
        assert_eq!(
            read(&strict).unwrap().publisher.as_deref(),
            Some("New Strict")
        );
        let strict_xml = read_app_xml(&strict);
        let strict_doc = parse_xml_dtd(&strict_xml).unwrap();
        let companies: Vec<_> = strict_doc
            .root_element()
            .children()
            .filter(|n| n.tag_name().name() == "Company")
            .collect();
        assert_eq!(companies.len(), 1);
        assert_eq!(companies[0].tag_name().namespace(), Some(STRICT_EP));
        assert!(
            strict_doc
                .root_element()
                .children()
                .any(|n| n.tag_name().name() == "Application")
        );

        let plain = dir.path().join("plain.docx");
        write_docx(
            &plain,
            Some("<Properties><Company>Old Plain</Company></Properties>"),
        );
        edit(
            &plain,
            &BTreeMap::from([("publisher".into(), "New Plain".into())]),
            None,
        )
        .unwrap();
        assert_eq!(
            read(&plain).unwrap().publisher.as_deref(),
            Some("New Plain")
        );
        let plain_xml = read_app_xml(&plain);
        assert!(plain_xml.contains("<Company>New Plain</Company>"));
        let plain_doc = parse_xml_dtd(&plain_xml).unwrap();
        let companies: Vec<_> = plain_doc
            .root_element()
            .children()
            .filter(|n| n.tag_name().name() == "Company")
            .collect();
        assert_eq!(companies.len(), 1);
        assert_eq!(companies[0].tag_name().namespace(), None);

        let fresh = dir.path().join("fresh.docx");
        write_docx(&fresh, None);
        edit(
            &fresh,
            &BTreeMap::from([("publisher".into(), "Fresh Pub".into())]),
            None,
        )
        .unwrap();
        assert_eq!(
            read(&fresh).unwrap().publisher.as_deref(),
            Some("Fresh Pub")
        );
        let fresh_xml = read_app_xml(&fresh);
        let fresh_doc = parse_xml_dtd(&fresh_xml).unwrap();
        let companies: Vec<_> = fresh_doc
            .root_element()
            .children()
            .filter(|n| n.tag_name().name() == "Company")
            .collect();
        assert_eq!(companies.len(), 1);
        assert_eq!(companies[0].tag_name().namespace(), Some(EP));
    }

    #[test]
    fn strict_ooxml_extended_properties_relationship_is_read_and_preserved_without_duplication() {
        const STRICT_REL: &str =
            "http://purl.oclc.org/ooxml/officeDocument/relationships/extendedProperties";
        const STRICT_EP: &str = "http://purl.oclc.org/ooxml/officeDocument/extendedProperties";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("strict-rel.docx");
        let file = File::create(&path).unwrap();
        let mut z = ZipWriter::new(file);
        let opts = SimpleFileOptions::default();
        z.start_file(RELS, opts).unwrap();
        z.write_all(
            format!(
                r#"<Relationships xmlns="{PR}"><Relationship Id="rIdStrictApp" Type="{STRICT_REL}" Target="docProps/strict-app.xml"/></Relationships>"#
            )
            .as_bytes(),
        )
        .unwrap();
        z.start_file(TYPES, opts).unwrap();
        z.write_all(
            br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#,
        )
        .unwrap();
        z.start_file("docProps/strict-app.xml", opts).unwrap();
        z.write_all(
            format!(
                r#"<Properties xmlns="{STRICT_EP}"><Company>Original Strict Pub</Company></Properties>"#
            )
            .as_bytes(),
        )
        .unwrap();
        z.finish().unwrap();

        assert_eq!(
            read(&path).unwrap().publisher.as_deref(),
            Some("Original Strict Pub")
        );

        edit(
            &path,
            &BTreeMap::from([("publisher".into(), "Updated Strict Pub".into())]),
            None,
        )
        .unwrap();
        assert_eq!(
            read(&path).unwrap().publisher.as_deref(),
            Some("Updated Strict Pub")
        );

        let mut z = ZipArchive::new(File::open(&path).unwrap()).unwrap();
        let rels_xml = metadata::xml(&mut z, RELS).unwrap();
        let rels_doc = parse_xml_dtd(&rels_xml).unwrap();
        let rels: Vec<_> = rels_doc
            .root_element()
            .children()
            .filter(|n| n.is_element())
            .collect();
        assert_eq!(rels.len(), 1);
        assert_eq!(rels[0].attribute("Id"), Some("rIdStrictApp"));
        assert_eq!(rels[0].attribute("Type"), Some(STRICT_REL));
        assert_eq!(rels[0].attribute("Target"), Some("docProps/strict-app.xml"));
        assert!(z.index_for_name("docProps/app.xml").is_none());
    }
}
