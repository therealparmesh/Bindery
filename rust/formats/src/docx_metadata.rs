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
const OFFICE_DOC: &str = "officeDocument";
const STYLES_REL: &str = "styles";
type Changes = BTreeMap<String, Vec<u8>>;
type Result<T> = std::result::Result<T, String>;

fn find_zip_name_ci(z: &mut ZipArchive<File>, target: &str) -> Option<String> {
    if z.index_for_name(target).is_some() {
        return Some(target.to_owned());
    }
    for i in 0..z.len() {
        if let Ok(entry) = z.by_index(i)
            && let Ok(name) = entry.name()
            && name.eq_ignore_ascii_case(target)
        {
            return Some(name.into_owned());
        }
    }
    None
}

fn part_name_matches(existing: &str, target: &str) -> bool {
    existing
        .trim_start_matches('/')
        .eq_ignore_ascii_case(target.trim_start_matches('/'))
}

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
fn set_content_type(types: &mut String, target: &str, mime: Option<&str>) -> Result<()> {
    let add = mime.map_or(String::new(), |m| {
        let name = format!("/{}", target.trim_start_matches('/'));
        format!(
            "<Override xmlns=\"{CT}\" PartName=\"{}\" ContentType=\"{m}\"/>",
            xml_escape(&name)
        )
    });
    *types = children(
        types,
        |n| {
            n.tag_name().name() == "Override"
                && n.attribute("PartName")
                    .is_some_and(|s| part_name_matches(s, target))
        },
        &add,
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
            && resolved.eq_ignore_ascii_case(target)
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
    raw_tags: Option<&str>,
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
    let kept_subject = if kind == CORE
        && let Some(tags_str) = raw_tags
    {
        doc.root_element()
            .children()
            .find(|n| n.has_tag_name((DC, "subject")))
            .and_then(|n| {
                let norm = node_text(n).replace(',', "_");
                (!norm.is_empty() && metadata::split_comma_tags(tags_str).any(|t| t == norm))
                    .then(|| (n.range(), norm))
            })
    } else {
        None
    };
    let inserted = values
        .iter()
        .filter_map(|(ns, key, val)| {
            let owned;
            let effective = if *ns == CP
                && *key == "keywords"
                && let Some(tags_str) = raw_tags
            {
                let kept = kept_subject.as_ref().map(|(_, s)| s.as_str());
                owned = format_docx_keywords(
                    metadata::split_comma_tags(tags_str).filter(|t| kept != Some(*t)),
                );
                owned.as_str()
            } else {
                val.as_str()
            };
            if effective.trim().is_empty() {
                return None;
            }
            let escaped = xml_escape(effective);
            Some(if kind == APP {
                match root_ns {
                    Some(app_ns) => {
                        format!("<{key} xmlns=\"{}\">{escaped}</{key}>", xml_escape(app_ns))
                    }
                    None => format!("<{key}>{escaped}</{key}>"),
                }
            } else {
                format!("<{key} xmlns=\"{ns}\">{escaped}</{key}>")
            })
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
                        || (*ns == CP
                            && *key == "keywords"
                            && n.has_tag_name((DC, "subject"))
                            && kept_subject
                                .as_ref()
                                .is_none_or(|(kept_range, _)| *kept_range != n.range()))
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

fn unescape_ooxml_cr(s: &str) -> String {
    static OOXML_CR: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)_x000d_\r?\n?").unwrap());
    OOXML_CR.replace_all(s, "\n").into_owned()
}

fn rels_path_for(part_path: &str) -> String {
    match part_path.rsplit_once('/') {
        Some((dir, file)) => format!("{dir}/_rels/{file}.rels"),
        None => format!("_rels/{part_path}.rels"),
    }
}

fn parse_part_rels(
    z: &mut ZipArchive<File>,
    part_path: &str,
) -> BTreeMap<String, (String, String)> {
    let mut map = BTreeMap::new();
    let rels_file = rels_path_for(part_path);
    let Some(actual) = find_zip_name_ci(z, &rels_file) else {
        return map;
    };
    let Ok(xml) = metadata::xml(z, &actual) else {
        return map;
    };
    let Ok(doc) = parse_xml_dtd(&xml) else {
        return map;
    };
    for r in doc.root_element().children().filter(|n| n.is_element()) {
        if r.attribute("TargetMode") == Some("External") {
            continue;
        }
        let (Some(id), Some(target)) = (r.attribute("Id"), r.attribute("Target")) else {
            continue;
        };
        let resolved = if let Some(abs) = target.strip_prefix('/') {
            metadata::resolve("", abs)
        } else {
            metadata::resolve(part_path, target)
        };
        if let Some(path) = resolved {
            let kind = r.attribute("Type").unwrap_or_default().to_owned();
            map.insert(id.to_owned(), (kind, path));
        }
    }
    map
}

fn first_document_image(
    z: &mut ZipArchive<File>,
    doc_path: &str,
    doc_rels: &BTreeMap<String, (String, String)>,
) -> Option<Vec<u8>> {
    let actual_doc = find_zip_name_ci(z, doc_path)?;
    let xml = metadata::xml(z, &actual_doc).ok()?;
    let doc = parse_xml_dtd(&xml).ok()?;
    for node in doc.descendants().filter(|n| n.is_element()) {
        let local = node.tag_name().name();
        let rel_id = if local == "drawing" {
            node.descendants()
                .find(|d| d.is_element() && d.tag_name().name() == "blip")
                .and_then(|b| {
                    b.attributes()
                        .find(|a| a.name() == "embed")
                        .map(|a| a.value())
                })
        } else if local == "pict" {
            node.descendants()
                .find(|d| d.is_element() && d.tag_name().name() == "imagedata")
                .and_then(|img| {
                    img.attributes()
                        .find(|a| a.name() == "id")
                        .map(|a| a.value())
                })
        } else {
            None
        };
        if let Some(rid) = rel_id
            && let Some((_, target)) = doc_rels.get(rid)
            && let Some(actual_target) = find_zip_name_ci(z, target)
            && let Ok(bytes) = metadata::entry(z, &actual_target, 32 << 20)
            && image::guess_format(&bytes).is_ok()
            && let Some((w, h)) = crate::cover::oriented_dimensions(&bytes)
            && w > 0
            && h > 0
            && (0.8..=1.8).contains(&(f64::from(h) / f64::from(w)))
            && u64::from(w) * u64::from(h) >= 160_000
        {
            return Some(bytes);
        }
    }
    None
}

fn styles_default_language(
    z: &mut ZipArchive<File>,
    doc_rels: &BTreeMap<String, (String, String)>,
) -> Option<String> {
    let styles_path = doc_rels
        .values()
        .find(|(kind, _)| is_rel_kind(kind, STYLES_REL))
        .map(|(_, path)| path.as_str())
        .unwrap_or("word/styles.xml");
    let actual_styles = find_zip_name_ci(z, styles_path)?;
    let xml = metadata::xml(z, &actual_styles).ok()?;
    let doc = parse_xml_dtd(&xml).ok()?;
    let defaults = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "docDefaults")?;
    let lang_el = defaults
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "lang")?;
    for key in ["val", "eastAsia", "bidi"] {
        if let Some(code) = lang_el
            .attributes()
            .find(|a| a.name() == key)
            .map(|a| a.value().trim())
            .and_then(crate::languages::canonical)
            .filter(|&c| c != "und")
        {
            return Some(code.to_owned());
        }
    }
    None
}

const KEYWORD_SEPARATORS: [char; 4] = [',', ';', '\u{FF0C}', '\u{FF1B}'];

pub(crate) fn read(path: &Path) -> Result<BookMetadata> {
    let mut z =
        ZipArchive::new(File::open(path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let rels_name = find_zip_name_ci(&mut z, RELS).unwrap_or_else(|| RELS.to_owned());
    let rels = metadata::xml(&mut z, &rels_name)?;
    let mut m = BookMetadata::default();
    let core_part = match part(&rels, CORE)? {
        Some(t) => find_zip_name_ci(&mut z, &t),
        None => find_zip_name_ci(&mut z, "docProps/core.xml"),
    };
    if let Some(core) = core_part {
        let xml = metadata::xml(&mut z, &core)?;
        let d = parse_xml_dtd(&xml).map_err(|e| e.to_string())?;
        m.title = properties(&d, DC, "title").unwrap_or_default();
        m.authors = crate::edit::split_authors_with_tweak(
            properties(&d, DC, "creator").as_deref().unwrap_or(""),
        );
        if let Some(id) = properties(&d, DC, "identifier") {
            metadata::identifier(&mut m.identifiers, None, id.trim());
        }
        m.comments = properties(&d, DC, "description").map(|s| unescape_ooxml_cr(&s));
        let mut tags = Vec::new();
        if let Some(raw) = properties(&d, CP, "keywords") {
            for tag in raw
                .split(KEYWORD_SEPARATORS)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if !tags.iter().any(|t: &String| t == tag) {
                    tags.push(tag.to_owned());
                }
            }
        }
        if let Some(subject) = properties(&d, DC, "subject") {
            let tag = subject.trim().replace(',', "_");
            if !tag.is_empty() && !tags.iter().any(|t| t == &tag) {
                tags.push(tag);
            }
        }
        m.tags = tags;
        for node in d.descendants().filter(|n| n.has_tag_name((DC, "language"))) {
            let text = node_text(node);
            if let Some(code) = crate::languages::canonical(&text).filter(|&c| c != "und")
                && !m.languages.iter().any(|existing| existing == code)
            {
                m.languages.push(code.to_owned());
            }
        }
    }
    let app_part = match part(&rels, APP)? {
        Some(t) => find_zip_name_ci(&mut z, &t),
        None => find_zip_name_ci(&mut z, "docProps/app.xml"),
    };
    if let Some(app) = app_part {
        let xml = metadata::xml(&mut z, &app)?;
        let d = parse_xml_dtd(&xml).map_err(|e| e.to_string())?;
        m.publisher = d
            .root_element()
            .children()
            .find(|n| n.tag_name().name() == "Company")
            .map(node_text)
            .filter(|s| !s.is_empty());
    }
    if let Some(t) = part(&rels, THUMB)?.and_then(|t| find_zip_name_ci(&mut z, &t)) {
        m.cover = metadata::entry(&mut z, &t, 32 << 20)
            .ok()
            .filter(|b| image::guess_format(b).is_ok());
    }
    let doc_path = part(&rels, OFFICE_DOC)
        .ok()
        .flatten()
        .unwrap_or_else(|| "word/document.xml".to_owned());
    let doc_rels = if m.languages.is_empty() || m.cover.is_none() {
        parse_part_rels(&mut z, &doc_path)
    } else {
        BTreeMap::new()
    };
    if m.languages.is_empty()
        && let Some(lang) = styles_default_language(&mut z, &doc_rels)
    {
        m.languages.push(lang);
    }
    if m.cover.is_none() {
        m.cover = first_document_image(&mut z, &doc_path, &doc_rels);
    }
    Ok(m)
}

fn format_docx_keywords<'a>(tags: impl IntoIterator<Item = &'a str>) -> String {
    tags.into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|t| t.replace(KEYWORD_SEPARATORS, "_"))
        .collect::<Vec<_>>()
        .join(", ")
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
    let rels_name = find_zip_name_ci(&mut z, RELS).unwrap_or_else(|| RELS.to_owned());
    let types_name = find_zip_name_ci(&mut z, TYPES).unwrap_or_else(|| TYPES.to_owned());
    let (original_rels, re) = xml_source(&mut z, &rels_name)?;
    let (original_types, ce) = xml_source(&mut z, &types_name)?;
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
            "tags" => {
                let joined = format_docx_keywords(metadata::split_comma_tags(value));
                core.push((CP, "keywords", joined));
            }
            "languages" => {
                let normalized = metadata::split_comma_tags(value)
                    .find_map(|v| {
                        let iso3 = metadata::canonical_language_opt(v)?;
                        (iso3 != "und").then(|| {
                            crate::languages::bcp47(v).unwrap_or_else(|| {
                                crate::languages::short_code(&iso3)
                                    .unwrap_or(&iso3)
                                    .to_owned()
                            })
                        })
                    })
                    .unwrap_or_default();
                core.push((DC, "language", normalized));
            }
            "publisher" => app.push((EP, "Company", v)),
            k => return Err(format!("Word document properties do not support {k}")),
        }
    }
    let raw_tags = fields.get("tags").map(String::as_str);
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
        let rel_target = part(&rels, kind)?;
        let existing_zip = match rel_target.as_deref() {
            Some(t) => find_zip_name_ci(&mut z, t),
            None => find_zip_name_ci(&mut z, default),
        };
        let all_empty = values.iter().all(|(_, _, v)| v.trim().is_empty());
        if kind == APP && existing_zip.is_none() && all_empty {
            continue;
        }
        let p = existing_zip
            .or(rel_target)
            .unwrap_or_else(|| default.to_owned());
        props(
            &mut z,
            &p,
            kind,
            &values,
            (kind == CORE).then_some(raw_tags).flatten(),
            &mut changes,
        )?;
        relationship(&mut rels, kind, Some(&p))?;
        set_content_type(&mut types, &p, Some(mime))?;
    }
    let mut removed_parts = HashSet::new();
    if let Some(cover) = cover {
        let previous = part(&rels, THUMB)?;
        let previous_zip = previous
            .as_deref()
            .and_then(|t| find_zip_name_ci(&mut z, t));
        let name = if let Some(bytes) = cover {
            let (mime, ext, payload) =
                match image::guess_format(bytes).map_err(|e| e.to_string())? {
                    image::ImageFormat::Png => ("image/png", "png", bytes.to_vec()),
                    image::ImageFormat::Jpeg => ("image/jpeg", "jpg", bytes.to_vec()),
                    image::ImageFormat::Gif | image::ImageFormat::WebP => {
                        let img = crate::cover::decode_oriented(bytes)?;
                        ("image/jpeg", "jpg", crate::cover::encode_jpeg(&img, 90)?)
                    }
                    _ => return Err("Choose a JPEG, PNG, GIF, or WebP document thumbnail".into()),
                };
            let mut p = (0..)
                .map(|i| {
                    if i == 0 {
                        format!("docProps/calibre-cover.{ext}")
                    } else {
                        format!("docProps/calibre-cover-{i}.{ext}")
                    }
                })
                .find(|n| {
                    find_zip_name_ci(&mut z, n).is_none()
                        || previous
                            .as_deref()
                            .is_some_and(|prev| prev.eq_ignore_ascii_case(n))
                })
                .unwrap();
            if let Some(prev_zip) = previous_zip.as_ref()
                && prev_zip.eq_ignore_ascii_case(&p)
            {
                p = prev_zip.clone();
            }
            set_content_type(&mut types, &p, Some(mime))?;
            changes.insert(p.clone(), payload);
            Some(p)
        } else {
            None
        };
        relationship(&mut rels, THUMB, name.as_deref())?;
        if let Some(old) = previous
            && !name
                .as_deref()
                .is_some_and(|n| n.eq_ignore_ascii_case(&old))
            && !rel_references(&rels, &old)?
        {
            set_content_type(&mut types, &old, None)?;
            removed_parts.insert(previous_zip.unwrap_or(old));
        }
    }
    if rels != original_rels {
        changes.insert(rels_name, re.encode(&rels));
    }
    if types != original_types {
        changes.insert(types_name, ce.encode(&types));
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

    fn png_of_size(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            w,
            h,
            image::Rgb([40, 80, 120]),
        ))
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .unwrap();
        out
    }

    #[test]
    fn docx_cover_enforces_calibre_aspect_area_gate_and_omits_media_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let small = png_of_size(100, 120); // 12_000 px < 160_000
        let banner = png_of_size(1000, 200); // aspect 0.2 < 0.8
        let cover = png_of_size(400, 500); // 200_000 px, aspect 1.25

        // First two drawings fail size/aspect gate; third w:pict qualifies.
        let qualified = dir.path().join("qualified.docx");
        {
            let mut z = ZipWriter::new(File::create(&qualified).unwrap());
            let o = SimpleFileOptions::default();
            z.start_file(TYPES, o).unwrap();
            z.write_all(
                br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#,
            )
            .unwrap();
            z.start_file(RELS, o).unwrap();
            z.write_all(br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rDoc" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#).unwrap();
            z.start_file("word/_rels/document.xml.rels", o).unwrap();
            z.write_all(br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rSmall" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/small.png"/><Relationship Id="rBanner" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/banner.png"/><Relationship Id="rCover" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/cover.png"/></Relationships>"#).unwrap();
            z.start_file("word/document.xml", o).unwrap();
            z.write_all(br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:v="urn:schemas-microsoft-com:vml" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:body><w:p><w:r><w:drawing><a:blip r:embed="rSmall"/></w:drawing><w:drawing><a:blip r:embed="rBanner"/></w:drawing><w:pict><v:shape><v:imagedata r:id="rCover"/></v:shape></w:pict></w:r></w:p></w:body></w:document>"#).unwrap();
            z.start_file("word/media/small.png", o).unwrap();
            z.write_all(&small).unwrap();
            z.start_file("word/media/banner.png", o).unwrap();
            z.write_all(&banner).unwrap();
            z.start_file("word/media/cover.png", o).unwrap();
            z.write_all(&cover).unwrap();
            z.finish().unwrap();
        }
        assert_eq!(
            read(&qualified).unwrap().cover.as_deref(),
            Some(cover.as_slice())
        );

        // No docProps thumbnail and no qualifying drawing: unreferenced word/media/cover.png is NOT picked up.
        let unreferenced = dir.path().join("unreferenced.docx");
        {
            let mut z = ZipWriter::new(File::create(&unreferenced).unwrap());
            let o = SimpleFileOptions::default();
            z.start_file(TYPES, o).unwrap();
            z.write_all(
                br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#,
            )
            .unwrap();
            z.start_file(RELS, o).unwrap();
            z.write_all(br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#).unwrap();
            z.start_file("word/document.xml", o).unwrap();
            z.write_all(br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>No images</w:t></w:r></w:p></w:body></w:document>"#).unwrap();
            z.start_file("word/media/cover.png", o).unwrap();
            z.write_all(&cover).unwrap();
            z.finish().unwrap();
        }
        assert_eq!(read(&unreferenced).unwrap().cover, None);
    }

    #[test]
    fn docx_splits_authors_with_tweak_and_escapes_commas_in_keywords() {
        assert_eq!(
            format_docx_keywords(["Sci-Fi, Space", "Classic", "  "]),
            "Sci-Fi_ Space, Classic"
        );

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("authors.docx");
        {
            let mut z = ZipWriter::new(File::create(&path).unwrap());
            let o = SimpleFileOptions::default();
            z.start_file(TYPES, o).unwrap();
            z.write_all(
                br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#,
            )
            .unwrap();
            z.start_file(RELS, o).unwrap();
            z.write_all(br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="r1" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/></Relationships>"#).unwrap();
            z.start_file("docProps/core.xml", o).unwrap();
            z.write_all(br#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:creator>Alice and Bob with Carol</dc:creator></cp:coreProperties>"#).unwrap();
            z.finish().unwrap();
        }
        assert_eq!(read(&path).unwrap().authors, vec!["Alice", "Bob", "Carol"]);

        edit(
            &path,
            &BTreeMap::from([("languages".into(), "und, fr".into())]),
            None,
        )
        .unwrap();
        assert_eq!(read(&path).unwrap().languages, vec!["fra"]);

        // Unrecognized first language token must not shadow a valid subsequent language.
        edit(
            &path,
            &BTreeMap::from([("languages".into(), "xx-garbage, de".into())]),
            None,
        )
        .unwrap();
        assert_eq!(read(&path).unwrap().languages, vec!["deu"]);
    }

    #[test]
    fn docx_keywords_preserve_colons_escape_all_four_separators_and_keep_subject_unsplit() {
        assert_eq!(
            format_docx_keywords(["a:b", "c;d", "e，f", "g；h", "i,j"]),
            "a:b, c_d, e_f, g_h, i_j"
        );

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tags.docx");
        {
            let mut z = ZipWriter::new(File::create(&path).unwrap());
            let o = SimpleFileOptions::default();
            z.start_file(TYPES, o).unwrap();
            z.write_all(
                br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#,
            )
            .unwrap();
            z.start_file(RELS, o).unwrap();
            z.write_all(br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="r1" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/></Relationships>"#).unwrap();
            z.start_file("docProps/core.xml", o).unwrap();
            z.write_all(
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><cp:keywords>Genre:SciFi; Space，Opera；Classic</cp:keywords><dc:subject>History, Modern: Europe</dc:subject></cp:coreProperties>"#.as_bytes(),
            )
            .unwrap();
            z.finish().unwrap();
        }
        assert_eq!(
            read(&path).unwrap().tags,
            vec![
                "Genre:SciFi",
                "Space",
                "Opera",
                "Classic",
                "History_ Modern: Europe"
            ]
        );

        // Editing tags while keeping the normalized dc:subject value preserves <dc:subject> intact
        // without duplicating it in <cp:keywords>.
        edit(
            &path,
            &BTreeMap::from([("tags".into(), "Genre:SciFi, History_ Modern: Europe".into())]),
            None,
        )
        .unwrap();
        assert_eq!(
            read(&path).unwrap().tags,
            vec!["Genre:SciFi", "History_ Modern: Europe"]
        );
        {
            let mut z = ZipArchive::new(File::open(&path).unwrap()).unwrap();
            let core_xml = metadata::xml(&mut z, "docProps/core.xml").unwrap();
            assert!(
                core_xml.contains("<dc:subject>History, Modern: Europe</dc:subject>"),
                "dc:subject should remain intact when its normalized tag is kept: {core_xml}"
            );
            assert!(
                core_xml.contains(">Genre:SciFi<"),
                "cp:keywords should only contain the non-subject tags: {core_xml}"
            );
            assert!(
                !core_xml.contains("History_ Modern: Europe"),
                "kept dc:subject must not be duplicated into cp:keywords: {core_xml}"
            );
        }

        // Editing tags without the dc:subject value removes <dc:subject>.
        edit(
            &path,
            &BTreeMap::from([(
                "tags".into(),
                "Genre:SciFi, Semi;Tag, Full，Width；Tag".into(),
            )]),
            None,
        )
        .unwrap();
        assert_eq!(
            read(&path).unwrap().tags,
            vec!["Genre:SciFi", "Semi_Tag", "Full_Width_Tag"]
        );
        {
            let mut z = ZipArchive::new(File::open(&path).unwrap()).unwrap();
            let core_xml = metadata::xml(&mut z, "docProps/core.xml").unwrap();
            assert!(
                !core_xml.contains("subject"),
                "dc:subject should be removed when omitted from edited tags: {core_xml}"
            );
        }
    }

    #[test]
    fn docx_read_filters_unrecognized_languages_and_falls_back_to_styles() {
        let dir = tempfile::tempdir().unwrap();
        let write_docx = |name: &str, core_langs: &str, styles_xml: Option<&str>| {
            let path = dir.path().join(name);
            let mut z = ZipWriter::new(File::create(&path).unwrap());
            let o = SimpleFileOptions::default();
            z.start_file(TYPES, o).unwrap();
            z.write_all(
                br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#,
            )
            .unwrap();
            z.start_file(RELS, o).unwrap();
            z.write_all(
                br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="r1" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/></Relationships>"#,
            )
            .unwrap();
            z.start_file("docProps/core.xml", o).unwrap();
            z.write_all(
                format!(
                    r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/">{core_langs}</cp:coreProperties>"#
                )
                .as_bytes(),
            )
            .unwrap();
            if let Some(styles) = styles_xml {
                z.start_file("word/styles.xml", o).unwrap();
                z.write_all(styles.as_bytes()).unwrap();
            }
            z.finish().unwrap();
            path
        };

        // Unrecognized core.xml dc:language falls back to word/styles.xml, and unrecognized w:val
        // falls through to w:eastAsia.
        let fallback = write_docx(
            "fallback.docx",
            "<dc:language>xx-garbage</dc:language>",
            Some(
                r#"<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:docDefaults><w:rPrDefault><w:rPr><w:lang w:val="xx-bad" w:eastAsia="ja-JP"/></w:rPr></w:rPrDefault></w:docDefaults></w:styles>"#,
            ),
        );
        assert_eq!(read(&fallback).unwrap().languages, vec!["jpn"]);

        // All dc:language elements in core.xml are scanned, filtered, and deduplicated.
        let multi = write_docx(
            "multi.docx",
            "<dc:language>xx-garbage</dc:language><dc:language>und</dc:language><dc:language>fr</dc:language><dc:language>fra</dc:language><dc:language>en-US</dc:language>",
            None,
        );
        assert_eq!(read(&multi).unwrap().languages, vec!["fra", "eng"]);

        // Unrecognized languages in both core.xml and word/styles.xml yield [].
        let all_invalid = write_docx(
            "all_invalid.docx",
            "<dc:language>xx-garbage</dc:language>",
            Some(
                r#"<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:docDefaults><w:rPrDefault><w:rPr><w:lang w:val="xx-bad" w:eastAsia="und" w:bidi="zz-invalid"/></w:rPr></w:rPrDefault></w:docDefaults></w:styles>"#,
            ),
        );
        assert!(read(&all_invalid).unwrap().languages.is_empty());
    }

    #[test]
    fn docx_cover_replace_preserves_existing_thumbnail_casing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cased.docx");
        let jpg1 = crate::cover::encode_jpeg(
            &image::DynamicImage::ImageRgb8(crate::cover::generate("One", "Author").unwrap()),
            85,
        )
        .unwrap();
        let jpg2 = crate::cover::encode_jpeg(
            &image::DynamicImage::ImageRgb8(crate::cover::generate("Two", "Author").unwrap()),
            85,
        )
        .unwrap();
        {
            let mut z = ZipWriter::new(File::create(&path).unwrap());
            let o = SimpleFileOptions::default();
            z.start_file(TYPES, o).unwrap();
            z.write_all(
                br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="jpeg" ContentType="image/jpeg"/></Types>"#,
            )
            .unwrap();
            z.start_file(RELS, o).unwrap();
            z.write_all(
                br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="r1" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/thumbnail" Target="docProps/Calibre-Cover.JPG"/></Relationships>"#,
            )
            .unwrap();
            z.start_file("docProps/Calibre-Cover.JPG", o).unwrap();
            z.write_all(&jpg1).unwrap();
            z.finish().unwrap();
        }
        edit(&path, &BTreeMap::new(), Some(Some(&jpg2))).unwrap();
        let mut z = ZipArchive::new(File::open(&path).unwrap()).unwrap();
        let names: Vec<String> = (0..z.len())
            .map(|i| z.by_index(i).unwrap().name().unwrap().into_owned())
            .collect();
        let thumb_entries: Vec<&String> = names
            .iter()
            .filter(|n| n.eq_ignore_ascii_case("docProps/calibre-cover.jpg"))
            .collect();
        assert_eq!(thumb_entries, vec!["docProps/Calibre-Cover.JPG"]);
        assert_eq!(read(&path).unwrap().cover.as_deref(), Some(jpg2.as_slice()));
    }
}
