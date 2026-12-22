//! Edit selected OPF nodes in place within the package document. All other ZIP
//! entries are carried over directly, including their compressed payloads.
use crate::escape_xml_text as xml_escape;
use crate::metadata::{
    DC, OPF, archive_package, attr as opf_attr, element_inner_range, expand_self_closing,
    parse_xml_dtd, resolve, save_edited_with_meta, xml_source,
};
use roxmltree::{Document, Node};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{Cursor, Write},
    ops::Range,
    path::Path,
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

mod fields;

type Edits = Vec<(Range<usize>, String)>;

pub fn split_authors(s: &str) -> Vec<String> {
    let mut authors = Vec::new();
    let mut name = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '&' {
            name.push(c);
        } else if chars.next_if_eq(&'&').is_some() {
            name.push('&');
        } else {
            if !name.trim().is_empty() {
                authors.push(name.trim().to_owned());
            }
            name.clear();
        }
    }
    if !name.trim().is_empty() {
        authors.push(name.trim().to_owned());
    }
    authors
}

pub fn join_authors<S: AsRef<str>>(authors: impl IntoIterator<Item = S>) -> String {
    authors
        .into_iter()
        .map(|a| a.as_ref().replace('&', "&&"))
        .collect::<Vec<_>>()
        .join(" & ")
}

fn metadata_items<'a>(metadata: Node<'a, 'a>) -> Vec<Node<'a, 'a>> {
    let mut items = Vec::new();
    for child in metadata.children().filter(Node::is_element) {
        if matches!(child.tag_name().name(), "dc-metadata" | "x-metadata") {
            items.extend(child.children().filter(Node::is_element));
        } else {
            items.push(child);
        }
    }
    items
}

#[derive(Default)]
struct MetadataAdded {
    dc: String,
    meta: String,
    combined: String,
}

impl MetadataAdded {
    fn push_dc(&mut self, s: &str) {
        self.dc.push_str(s);
        self.combined.push_str(s);
    }
    fn push_meta(&mut self, s: &str) {
        self.meta.push_str(s);
        self.combined.push_str(s);
    }
}

fn insert_before_close(
    edits: &mut Edits,
    source: &str,
    n: Node<'_, '_>,
    value: String,
) -> Result<(), String> {
    let range = n.range();
    let raw = &source[range.clone()];
    if let Some((edit_range, expanded)) = expand_self_closing(source, n, &value) {
        let close_start_idx = expanded.rfind("</").unwrap_or(expanded.len());
        let close_tag = &expanded[close_start_idx..];
        if let Some((_, existing)) = edits.iter_mut().find(|(r, _)| *r == edit_range)
            && existing.ends_with(close_tag)
        {
            let at = existing.len() - close_tag.len();
            existing.insert_str(at, &value);
        } else {
            edits.push((edit_range, expanded));
        }
        return Ok(());
    }
    let pos = raw
        .rfind("</")
        .map(|i| i + range.start)
        .ok_or_else(|| format!("Invalid or empty {} element", n.tag_name().name()))?;
    edits.push((pos..pos, value));
    Ok(())
}
fn attribute(edits: &mut Edits, source: &str, n: Node<'_, '_>, key: &str, value: &str) {
    if let Some(a) = n.attributes().find(|a| a.name() == key) {
        edits.push((a.range_value(), xml_escape(value)));
    } else {
        let name_end = n.range().start
            + source[n.range()][1..]
                .find(|c: char| c.is_whitespace() || c == '/' || c == '>')
                .unwrap_or(0)
            + 1;
        edits.push((
            name_end..name_end,
            format!(" {key}=\"{}\"", xml_escape(value)),
        ));
    }
}
fn remove(edits: &mut Edits, n: Node<'_, '_>, metadata: Node<'_, '_>) {
    edits.push((n.range(), String::new()));
    if let Some(id) = n.attribute("id") {
        for item in metadata_items(metadata)
            .into_iter()
            .filter(|m| m.attribute("refines").and_then(|v| v.strip_prefix('#')) == Some(id))
        {
            edits.push((item.range(), String::new()));
        }
    }
}
fn opf_element_prefix<'a>(doc: &'a Document<'a>) -> Option<&'a str> {
    let root = doc.root_element();
    if root.lookup_namespace_uri(None) == Some(OPF) {
        return None;
    }
    root.lookup_prefix(OPF).filter(|p| !p.is_empty())
}
fn opf_tag(prefix: Option<&str>, local: &str) -> String {
    match prefix {
        Some(p) => format!("{p}:{local}"),
        None => local.to_owned(),
    }
}
fn meta_node(prefix: Option<&str>, name: &str, value: &str) -> String {
    let tag = opf_tag(prefix, "meta");
    format!(
        "<{tag} name=\"{}\" content=\"{}\"/>",
        xml_escape(name),
        xml_escape(value)
    )
}
fn meta_prop(prefix: Option<&str>, attrs: &str, value: &str) -> String {
    let tag = opf_tag(prefix, "meta");
    format!("<{tag}{attrs}>{}</{tag}>", xml_escape(value))
}
fn replace_element_text(edits: &mut Edits, src: &str, n: Node<'_, '_>, value: &str) {
    let escaped = xml_escape(value);
    if let Some(inner) = element_inner_range(src, n) {
        edits.push((inner, escaped));
    } else if let Some(edit) = expand_self_closing(src, n, &escaped) {
        edits.push(edit);
    }
}
fn write_dc(key: &str, value: &str, attributes: &str) -> String {
    format!(
        "<dc:{key} xmlns:dc=\"{DC}\"{attributes}>{}</dc:{key}>",
        xml_escape(value)
    )
}
fn unique_id(doc: &Document<'_>, prefix: &str) -> String {
    let mut allocated = BTreeSet::new();
    unique_id_avoiding(doc, prefix, &mut allocated)
}
fn unique_id_avoiding(
    doc: &Document<'_>,
    prefix: &str,
    allocated: &mut BTreeSet<String>,
) -> String {
    let used: BTreeSet<_> = doc
        .descendants()
        .filter_map(|n| n.attribute("id"))
        .collect();
    let candidate = if !used.contains(prefix) && !allocated.contains(prefix) {
        prefix.to_owned()
    } else {
        (1..)
            .map(|i| format!("{prefix}-{i}"))
            .find(|s| !used.contains(s.as_str()) && !allocated.contains(s.as_str()))
            .unwrap()
    };
    allocated.insert(candidate.clone());
    candidate
}
fn write_epub3_authors(
    metadata: Node<'_, '_>,
    opf_el_prefix: Option<&str>,
    fields: &BTreeMap<String, String>,
    edits: &mut Edits,
    added: &mut MetadataAdded,
) {
    use crate::metadata::{epub3_author_role, epub3_creator_has_role, epub3_existing_authors};
    for n in metadata_items(metadata).into_iter().filter(|n| {
        n.tag_name().name() == "meta"
            && n.attribute("name")
                .is_some_and(|v| v.eq_ignore_ascii_case("calibre:author_sort"))
    }) {
        remove(edits, n, metadata);
    }
    let names = match fields.get("authors") {
        Some(s) => split_authors(s),
        None => epub3_existing_authors(metadata),
    };
    let sorts = fields
        .get("author_sort")
        .map(|s| split_authors(s))
        .unwrap_or_default();
    // Stock replaces authors and unroled creators first. It replaces editors only
    // when they were the book's sole source of authorship.
    if fields.contains_key("authors") || !names.is_empty() {
        for role in ["aut", "edt"] {
            let creators: Vec<_> = metadata_items(metadata)
                .into_iter()
                .filter(|n| {
                    n.has_tag_name((DC, "creator"))
                        && n.attribute((OPF, "role"))
                            .filter(|s| !s.is_empty())
                            .is_none_or(|s| s.eq_ignore_ascii_case(role))
                        && (!epub3_creator_has_role(metadata, *n)
                            || epub3_author_role(metadata, *n, role))
                })
                .collect();
            if !creators.is_empty() {
                for n in creators {
                    remove(edits, n, metadata);
                }
                break;
            }
        }
    }
    let used: BTreeSet<_> = metadata
        .document()
        .descendants()
        .filter_map(|n| n.attribute("id"))
        .collect();
    let mut ids = (1..)
        .map(|i| format!("bindery-author-{i}"))
        .filter(|s| !used.contains(s.as_str()));
    let ns_attr = if opf_el_prefix.is_some() {
        String::new()
    } else {
        format!(" xmlns=\"{OPF}\"")
    };
    for (i, name) in names.iter().enumerate() {
        let id = ids.next().unwrap();
        added.push_dc(&write_dc("creator", name, &format!(" id=\"{id}\"")));
        added.push_meta(&meta_prop(
            opf_el_prefix,
            &format!(r##"{ns_attr} refines="#{id}" property="role" scheme="marc:relators""##),
            "aut",
        ));
        if let Some(sort) = sorts.get(i) {
            added.push_meta(&meta_prop(
                opf_el_prefix,
                &format!(r##"{ns_attr} refines="#{id}" property="file-as""##),
                sort,
            ));
        }
    }
}
/// Split a comma-separated `scheme:value` identifier list while keeping commas inside values
/// (e.g. `uri:https://example.com/a,b,isbn:9780140449136`). Also accepts a JSON object map
/// (`{"scheme":"value"}`) for lossless structured roundtrips.
pub fn split_identifier_pairs(value: &str) -> Result<Vec<(String, String)>, String> {
    let trimmed = value.trim();
    if trimmed.starts_with('{')
        && let Ok(map) = serde_json::from_str::<BTreeMap<String, String>>(trimmed)
    {
        return Ok(map
            .into_iter()
            .filter_map(|(k, v)| {
                let k = k.trim().to_ascii_lowercase();
                let v = v.trim().to_owned();
                (!k.is_empty() && !v.is_empty()).then_some((k, v))
            })
            .collect());
    }
    let mut pairs: Vec<(String, String)> = Vec::new();
    for raw in value.split(',') {
        let part = raw.trim();
        if part.is_empty() {
            continue;
        }
        let is_new = part.split_once(':').is_some_and(|(k, _)| {
            let k = k.trim();
            !k.is_empty()
                && k.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        });
        if is_new {
            let (kind, val) = part.split_once(':').unwrap_or_default();
            pairs.push((kind.trim().to_ascii_lowercase(), val.trim().to_owned()));
        } else if let Some(last) = pairs.last_mut() {
            last.1.push(',');
            last.1.push_str(raw);
        } else {
            return Err(format!("Identifier needs a type: {part}"));
        }
    }
    Ok(pairs)
}

fn remove_property_token(edits: &mut Edits, src: &str, node: Node<'_, '_>, token: &str) {
    let Some(attr) = node.attributes().find(|a| a.name() == "properties") else {
        return;
    };
    let remaining: Vec<_> = attr
        .value()
        .split_whitespace()
        .filter(|v| *v != token)
        .collect();
    if remaining.is_empty() {
        let mut start = attr.range().start;
        while start > node.range().start && src.as_bytes()[start - 1].is_ascii_whitespace() {
            start -= 1;
        }
        edits.push((start..attr.range().end, String::new()));
    } else {
        edits.push((attr.range_value(), xml_escape(&remaining.join(" "))));
    }
}

fn write_epub2_authors(
    src: &str,
    metadata: Node<'_, '_>,
    fields: &BTreeMap<String, String>,
    edits: &mut Edits,
    added: &mut MetadataAdded,
) {
    let nodes: Vec<_> = metadata_items(metadata)
        .into_iter()
        .filter(|n| {
            n.tag_name().namespace() == Some(DC)
                && n.tag_name().name().eq_ignore_ascii_case("creator")
                && opf_attr(*n, "role").is_none_or(|r| r.eq_ignore_ascii_case("aut"))
                && crate::metadata::refined(metadata, *n, "role")
                    .is_none_or(|r| r.eq_ignore_ascii_case("aut"))
        })
        .collect();
    let author_sort = fields.get("author_sort").map(|s| s.trim());
    if let Some(authors_raw) = fields.get("authors") {
        let values: Vec<String> = split_authors(authors_raw.trim())
            .into_iter()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .collect();
        let mut sort_applied = false;
        let opf_prefix = metadata.lookup_prefix(OPF);
        let file_as_attrs = |sort_val: Option<&str>| -> String {
            let Some(sv) = sort_val.filter(|s| !s.is_empty()) else {
                return String::new();
            };
            if let Some(prefix) = opf_prefix {
                format!(" {prefix}:file-as=\"{}\"", xml_escape(sv))
            } else {
                format!(
                    " xmlns:binderyopf=\"{OPF}\" binderyopf:file-as=\"{}\"",
                    xml_escape(sv)
                )
            }
        };
        for (i, n) in nodes.iter().enumerate() {
            if let Some(val) = values.get(i)
                && n.tag_name().name() == "creator"
                && element_inner_range(src, *n).is_some()
            {
                let old_text = n.text().map(str::trim);
                replace_element_text(edits, src, *n, val);
                if i == 0 {
                    if let Some(sv) = author_sort {
                        if sv.is_empty() {
                            clear_file_as(edits, src, metadata, *n);
                        } else {
                            apply_file_as(edits, src, metadata, *n, sv);
                        }
                        sort_applied = true;
                    } else if old_text != Some(val.as_str()) {
                        clear_file_as(edits, src, metadata, *n);
                    }
                } else {
                    clear_file_as(edits, src, metadata, *n);
                }
            } else {
                remove(edits, *n, metadata);
                if let Some(val) = values.get(i) {
                    let extra = if !sort_applied && i == 0 {
                        sort_applied = author_sort.is_some_and(|s| !s.is_empty());
                        file_as_attrs(author_sort)
                    } else {
                        String::new()
                    };
                    added.push_dc(&write_dc("creator", val, &extra));
                }
            }
        }
        for (offset, val) in values.iter().skip(nodes.len()).enumerate() {
            let extra = if !sort_applied && nodes.is_empty() && offset == 0 {
                sort_applied = author_sort.is_some_and(|s| !s.is_empty());
                file_as_attrs(author_sort)
            } else {
                String::new()
            };
            added.push_dc(&write_dc("creator", val, &extra));
        }
    } else if let Some(sv) = author_sort {
        for (i, n) in nodes.into_iter().enumerate() {
            if i == 0 && !sv.is_empty() {
                apply_file_as(edits, src, metadata, n, sv);
            } else {
                clear_file_as(edits, src, metadata, n);
            }
        }
    }
    if author_sort.is_some() {
        for n in metadata_items(metadata).into_iter().filter(|n| {
            n.tag_name().name() == "meta"
                && n.attribute("name")
                    .is_some_and(|v| v.eq_ignore_ascii_case("calibre:author_sort"))
        }) {
            remove(edits, n, metadata);
        }
    }
}

fn clear_file_as(edits: &mut Edits, src: &str, metadata: Node<'_, '_>, n: Node<'_, '_>) {
    if let Some(a) = n.attributes().find(|a| a.name() == "file-as") {
        let mut start = a.range().start;
        while start > n.range().start && src.as_bytes()[start - 1].is_ascii_whitespace() {
            start -= 1;
        }
        edits.push((start..a.range().end, String::new()));
    }
    if let Some(id) = n.attribute("id") {
        for item in metadata_items(metadata).into_iter().filter(|m| {
            m.attribute("property") == Some("file-as")
                && m.attribute("refines").and_then(|r| r.strip_prefix('#')) == Some(id)
        }) {
            edits.push((item.range(), String::new()));
        }
    }
}

fn apply_file_as(
    edits: &mut Edits,
    src: &str,
    metadata: Node<'_, '_>,
    n: Node<'_, '_>,
    value: &str,
) {
    if let Some(a) = n.attributes().find(|a| a.name() == "file-as") {
        edits.push((a.range_value(), xml_escape(value)));
    } else {
        let pos = n.range().start
            + src[n.range()][1..]
                .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
                .unwrap_or(0)
            + 1;
        let prefix = n.lookup_prefix(OPF).unwrap_or("binderyopf");
        let decl = if n.lookup_prefix(OPF).is_some() {
            String::new()
        } else {
            format!(" xmlns:{prefix}=\"{OPF}\"")
        };
        edits.push((
            pos..pos,
            format!("{decl} {prefix}:file-as=\"{}\"", xml_escape(value)),
        ));
    }
    if let Some(id) = n.attribute("id") {
        for item in metadata_items(metadata).into_iter().filter(|m| {
            m.attribute("property") == Some("file-as")
                && m.attribute("refines").and_then(|r| r.strip_prefix('#')) == Some(id)
        }) {
            replace_element_text(edits, src, item, value);
        }
    }
}

fn select_main_title<'a>(metadata: Node<'a, 'a>, is_epub3: bool) -> Option<Node<'a, 'a>> {
    let titles: Vec<_> = metadata_items(metadata)
        .into_iter()
        .filter(|n| {
            n.tag_name().namespace() == Some(DC)
                && n.tag_name().name().eq_ignore_ascii_case("title")
        })
        .collect();
    if is_epub3 {
        if let Some(main) = titles.iter().copied().find(|n| {
            crate::metadata::refined(metadata, *n, "title-type")
                .is_some_and(|t| t.eq_ignore_ascii_case("main"))
        }) {
            return Some(main);
        }
        if let Some(unrefined) = titles
            .iter()
            .copied()
            .find(|n| crate::metadata::refined(metadata, *n, "title-type").is_none())
        {
            return Some(unrefined);
        }
    }
    titles.into_iter().next()
}

fn update_package_prefix(
    doc: &Document<'_>,
    src: &str,
    edits: &mut Edits,
    strip_marc: bool,
    need_calibre: bool,
) {
    if !strip_marc && !need_calibre {
        return;
    }
    let root = doc.root_element();
    let existing = root.attribute_node("prefix");
    let orig = existing.map(|a| a.value()).unwrap_or("");
    let mut updated = orig.to_owned();
    if strip_marc {
        static MARC: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"(^|\s)marc: \s*\S+").expect("MARC prefix declaration")
        });
        if MARC.is_match(&updated) {
            updated = MARC.replace_all(&updated, "").trim().to_owned();
        }
    }
    if need_calibre && !updated.split_whitespace().any(|t| t == "calibre:") {
        if !updated.is_empty() {
            updated.push(' ');
        }
        updated.push_str("calibre: https://calibre-ebook.com");
    }
    if updated == orig {
        return;
    }
    if let Some(attr) = existing {
        if updated.trim().is_empty() {
            edits.push((attr.range(), String::new()));
        } else {
            edits.push((attr.range_value(), xml_escape(updated.trim())));
        }
    } else if !updated.trim().is_empty() {
        attribute(edits, src, root, "prefix", updated.trim());
    }
}

struct CoverUpdate {
    path: String,
    bytes: Vec<u8>,
    extra_entries: Vec<(String, Vec<u8>)>,
}

fn transcode_to_jpeg(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let img = image::load_from_memory(bytes)
        .map_err(|e| format!("Could not decode cover image: {e}"))?
        .to_rgb8();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90)
        .encode_image(&img)
        .map_err(|e| format!("Could not encode JPEG cover: {e}"))?;
    Ok(out)
}

fn image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

fn update_svg_cover_wrapper(
    archive: &mut ZipArchive<File>,
    doc: &Document<'_>,
    package: &str,
    cover_path: &str,
    width: u32,
    height: u32,
) -> Option<(String, Vec<u8>)> {
    let mut candidates = Vec::new();
    for n in doc
        .descendants()
        .filter(|n| n.tag_name().name() == "reference" && n.attribute("type") == Some("cover"))
    {
        if let Some(href) = n.attribute("href").and_then(|h| resolve(package, h))
            && !candidates.contains(&href)
        {
            candidates.push(href);
        }
    }
    if let Some(first_idref) = doc
        .descendants()
        .find(|n| n.tag_name().name() == "itemref")
        .and_then(|n| n.attribute("idref"))
        && let Some(item) = doc.descendants().find(|n| {
            n.tag_name().name() == "item"
                && n.attribute("id") == Some(first_idref)
                && matches!(
                    n.attribute("media-type"),
                    Some("application/xhtml+xml" | "text/html")
                )
        })
        && let Some(href) = item.attribute("href").and_then(|h| resolve(package, h))
        && !candidates.contains(&href)
    {
        candidates.push(href);
    }
    for xhtml_path in candidates {
        let Ok((mut xhtml_src, xhtml_enc)) = xml_source(archive, &xhtml_path) else {
            continue;
        };
        let Ok(xhtml_doc) = parse_xml_dtd(&xhtml_src) else {
            continue;
        };
        let images: Vec<_> = xhtml_doc
            .descendants()
            .filter(|n| n.is_element() && matches!(n.tag_name().name(), "image" | "img"))
            .collect();
        if images.len() != 1 || images[0].tag_name().name() != "image" {
            continue;
        }
        let img = images[0];
        let Some(svg) = img
            .ancestors()
            .find(|a| a.is_element() && a.tag_name().name() == "svg")
        else {
            continue;
        };
        let img_href = img
            .attributes()
            .find(|a| a.name() == "href")
            .map(|a| a.value());
        let matches_cover = img_href.is_some_and(|href| {
            resolve(&xhtml_path, href).as_deref() == Some(cover_path)
                || href.rsplit('/').next() == cover_path.rsplit('/').next()
        });
        if !matches_cover {
            continue;
        }
        let mut xhtml_edits: Edits = Vec::new();
        if let Some(vb) = svg.attributes().find(|a| a.name() == "viewBox") {
            xhtml_edits.push((vb.range_value(), format!("0 0 {width} {height}")));
        }
        if let Some(w_attr) = img.attributes().find(|a| a.name() == "width") {
            xhtml_edits.push((w_attr.range_value(), width.to_string()));
        }
        if let Some(h_attr) = img.attributes().find(|a| a.name() == "height") {
            xhtml_edits.push((h_attr.range_value(), height.to_string()));
        }
        if xhtml_edits.is_empty() {
            return None;
        }
        xhtml_edits.sort_by_key(|(r, _)| (r.start, r.end));
        xhtml_edits.dedup();
        let mut before = xhtml_src.len();
        let mut valid = true;
        for (range, value) in xhtml_edits.into_iter().rev() {
            if range.end > before {
                valid = false;
                break;
            }
            before = range.start;
            xhtml_src.replace_range(range, &value);
        }
        if valid && parse_xml_dtd(&xhtml_src).is_ok() {
            return Some((xhtml_path, xhtml_enc.encode(&xhtml_src)));
        }
    }
    None
}

fn modify_cover(
    doc: &Document<'_>,
    src: &str,
    package: &str,
    archive: &mut ZipArchive<File>,
    cover: Option<&[u8]>,
    edits: &mut Edits,
) -> Result<Option<CoverUpdate>, String> {
    let opf_el_prefix = opf_element_prefix(doc);
    let metadata = doc
        .root_element()
        .children()
        .find(|n| n.tag_name().name() == "metadata")
        .ok_or("Missing EPUB metadata")?;
    let manifest = doc
        .root_element()
        .children()
        .find(|n| n.tag_name().name() == "manifest")
        .ok_or("Missing EPUB manifest")?;
    let meta_target = metadata
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "x-metadata")
        .unwrap_or(metadata);
    let metas: Vec<_> = metadata_items(metadata)
        .into_iter()
        .filter(|n| n.attribute("name") == Some("cover"))
        .collect();
    let old_id = metas.first().and_then(|n| n.attribute("content"));
    let mut items = manifest
        .children()
        .filter(|n| n.tag_name().name() == "item");
    let old = items
        .clone()
        .find(|n| {
            n.attribute("properties")
                .is_some_and(|v| v.split_whitespace().any(|p| p == "cover-image"))
        })
        .or_else(|| items.find(|n| old_id.is_some() && n.attribute("id") == old_id));
    let Some(bytes) = cover else {
        for n in metas {
            edits.push((n.range(), String::new()));
        }
        if let Some(item) = old {
            remove_property_token(edits, src, item, "cover-image");
        }
        for n in doc
            .descendants()
            .filter(|n| n.tag_name().name() == "reference" && n.attribute("type") == Some("cover"))
        {
            edits.push((n.range(), String::new()));
        }
        return Ok(None);
    };
    let format =
        image::guess_format(bytes).map_err(|e| format!("Unrecognized cover image: {e}"))?;
    if !matches!(
        format,
        image::ImageFormat::Png
            | image::ImageFormat::Jpeg
            | image::ImageFormat::Gif
            | image::ImageFormat::WebP
    ) {
        return Err("Use a PNG, JPEG, GIF or WebP cover.".into());
    }
    let epub3 = doc
        .root_element()
        .attribute("version")
        .is_some_and(|v| v.starts_with('3'));
    let resource = crate::metadata::cover_resource(archive, doc, package);
    let actual = resource.as_ref().and_then(|path| {
        manifest.children().find(|n| {
            n.tag_name().name() == "item"
                && n.attribute("href")
                    .and_then(|href| resolve(package, href))
                    .as_ref()
                    == Some(path)
        })
    });
    if let Some(previous) = old
        && Some(previous) != actual
    {
        remove_property_token(edits, src, previous, "cover-image");
    }
    if let Some(item) = actual
        && let Some(id) = item.attribute("id")
        && let Some(path) = resource
    {
        let existing_ext = path
            .rsplit('.')
            .next()
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        let needs_jpeg = matches!(format, image::ImageFormat::WebP | image::ImageFormat::Gif)
            || (matches!(existing_ext.as_str(), "jpg" | "jpeg")
                && format != image::ImageFormat::Jpeg);
        let (final_bytes, media) = if needs_jpeg {
            (transcode_to_jpeg(bytes)?, "image/jpeg")
        } else {
            (bytes.to_vec(), format.to_mime_type())
        };
        if item.attribute("media-type") != Some(media) {
            attribute(edits, src, item, "media-type", media);
        }
        if !metas.iter().any(|m| m.attribute("content") == Some(id)) {
            for m in metas {
                edits.push((m.range(), String::new()));
            }
            insert_before_close(
                edits,
                src,
                meta_target,
                meta_node(opf_el_prefix, "cover", id),
            )?;
        }
        let mut properties = item
            .attribute("properties")
            .unwrap_or("")
            .split_whitespace()
            .collect::<Vec<_>>();
        if epub3 && !properties.contains(&"cover-image") {
            properties.push("cover-image");
            attribute(edits, src, item, "properties", &properties.join(" "));
        }
        let mut extra_entries = Vec::new();
        if let Some((w, h)) = image_dimensions(&final_bytes)
            && let Some(updated_wrapper) =
                update_svg_cover_wrapper(archive, doc, package, &path, w, h)
        {
            extra_entries.push(updated_wrapper);
        }
        return Ok(Some(CoverUpdate {
            path,
            bytes: final_bytes,
            extra_entries,
        }));
    }
    let (final_bytes, ext, media) =
        if matches!(format, image::ImageFormat::WebP | image::ImageFormat::Gif) {
            (transcode_to_jpeg(bytes)?, "jpg", "image/jpeg")
        } else {
            let ext = if format == image::ImageFormat::Jpeg {
                "jpg"
            } else {
                format.extensions_str()[0]
            };
            (bytes.to_vec(), ext, format.to_mime_type())
        };
    let id = unique_id(doc, "bindery-cover");
    let (href, path) = (0..)
        .find_map(|i| {
            let href = if i == 0 {
                format!("bindery-cover.{ext}")
            } else {
                format!("bindery-cover-{i}.{ext}")
            };
            let path = resolve(package, &href)?;
            archive
                .index_for_name(&path)
                .is_none()
                .then_some((href, path))
        })
        .ok_or("Could not allocate an EPUB cover path")?;
    let property = if epub3 {
        " properties=\"cover-image\""
    } else {
        ""
    };
    let item_tag = opf_tag(opf_el_prefix, "item");
    insert_before_close(
        edits,
        src,
        manifest,
        format!("<{item_tag} id=\"{id}\" href=\"{href}\" media-type=\"{media}\"{property}/>"),
    )?;
    for n in metas {
        edits.push((n.range(), String::new()));
    }
    insert_before_close(
        edits,
        src,
        meta_target,
        meta_node(opf_el_prefix, "cover", &id),
    )?;
    Ok(Some(CoverUpdate {
        path,
        bytes: final_bytes,
        extra_entries: Vec::new(),
    }))
}

// TXT/HTML archives may have only a metadata section, with the artwork named
// directly in a calibre meta or cover-relpath-from-base element.
fn extz_cover(
    doc: &Document<'_>,
    src: &str,
    archive: &mut ZipArchive<File>,
    package: &str,
    cover: Option<&[u8]>,
    edits: &mut Edits,
) -> Result<Option<CoverUpdate>, String> {
    let opf_el_prefix = opf_element_prefix(doc);
    let root = doc.root_element();
    let meta = root
        .children()
        .find(|n| n.tag_name().name() == "metadata")
        .or_else(|| {
            root.children()
                .find(|n| n.tag_name().name() == "dc-metadata")
        })
        .or_else(|| (root.tag_name().name() == "metadata").then_some(root))
        .ok_or("Missing book metadata")?;
    let previous = crate::metadata::extz_art(doc, package);
    for n in root.descendants().filter(|n| n.is_element()) {
        match n.tag_name().name() {
            "meta" if n.attribute("name") == Some("cover") => {
                edits.push((n.range(), String::new()))
            }
            "reference" if n.attribute("type") == Some("cover") => {
                edits.push((n.range(), String::new()))
            }
            "cover-relpath-from-base" => edits.push((n.range(), String::new())),
            "item"
                if n.attribute("properties")
                    .is_some_and(|v| v.split_whitespace().any(|s| s == "cover-image")) =>
            {
                remove_property_token(edits, src, n, "cover-image");
            }
            _ => (),
        }
    }
    let Some(bytes) = cover else { return Ok(None) };
    let (final_bytes, ext) = match image::guess_format(bytes).map_err(|e| e.to_string())? {
        image::ImageFormat::Jpeg => (bytes.to_vec(), "jpg"),
        image::ImageFormat::Png => (bytes.to_vec(), "png"),
        image::ImageFormat::WebP | image::ImageFormat::Gif => (transcode_to_jpeg(bytes)?, "jpg"),
        _ => return Err("Use a PNG, JPEG, GIF or WebP archive cover".into()),
    };
    let (href, path) = (0..)
        .find_map(|i| {
            let href = if i == 0 {
                format!("bindery-cover.{ext}")
            } else {
                format!("bindery-cover-{i}.{ext}")
            };
            let path = resolve(package, &href)?;
            (archive.index_for_name(&path).is_none() || previous.as_ref() == Some(&path))
                .then_some((href, path))
        })
        .ok_or("Could not allocate an archive cover path")?;
    if root.tag_name().name() == "metadata" {
        insert_before_close(
            edits,
            src,
            root,
            format!("<cover-relpath-from-base>{href}</cover-relpath-from-base>"),
        )?;
    } else {
        insert_before_close(edits, src, meta, meta_node(opf_el_prefix, "cover", &href))?;
    }
    Ok(Some(CoverUpdate {
        path,
        bytes: final_bytes,
        extra_entries: Vec::new(),
    }))
}

const MINIMAL_EXTZ_OPF: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"utf-8\"?>",
    "<package xmlns=\"http://www.idpf.org/2007/opf\" version=\"2.0\" unique-identifier=\"uuid_id\">",
    "<metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:opf=\"http://www.idpf.org/2007/opf\">",
    "</metadata>",
    "</package>"
);

/// Change the indicated fields in the EPUB itself. Cover removal clears the
/// cover designations while retaining artwork referenced by the book's pages.
pub fn edit_epub(
    path: &Path,
    fields: &BTreeMap<String, String>,
    cover: Option<Option<&[u8]>>,
) -> Result<(), String> {
    let format = crate::format(path)?;
    let extz = matches!(format.as_str(), "txtz" | "htmlz" | "oebzip");
    if !extz && !matches!(format.as_str(), "epub" | "kepub") {
        return Err("Embedded edits require EPUB or KEPUB.".into());
    }
    if fields.is_empty() && cover.is_none() {
        return Ok(());
    }
    let file = File::open(path).map_err(|e| e.to_string())?;
    let original = file.metadata().map_err(|e| e.to_string())?;
    let mut archive = ZipArchive::new(file).map_err(|e| e.to_string())?;
    if archive.index_for_name("META-INF/signatures.xml").is_some() {
        return Err("Editing would invalidate this EPUB’s digital signatures.".into());
    }
    let (package, package_existed, mut src, encoding) =
        match archive_package(&mut archive, extz, format == "oebzip") {
            Ok(pkg) => {
                let (s, enc) = xml_source(&mut archive, &pkg)?;
                (pkg, true, s, enc)
            }
            Err(_) if extz => {
                let (s, enc) =
                    crate::metadata::decode_xml(MINIMAL_EXTZ_OPF.as_bytes(), "metadata.opf")?;
                ("metadata.opf".to_owned(), false, s, enc)
            }
            Err(e) => return Err(e),
        };
    let doc = parse_xml_dtd(&src).map_err(|e| e.to_string())?;
    let metadata = doc
        .root_element()
        .children()
        .find(|n| n.tag_name().name() == "metadata")
        .or_else(|| {
            doc.root_element()
                .children()
                .find(|n| n.tag_name().name() == "dc-metadata")
        })
        .or_else(|| {
            (doc.root_element().tag_name().name() == "metadata").then(|| doc.root_element())
        })
        .ok_or("Missing EPUB metadata")?;
    let mut edits = fields::modify_fields(metadata, fields)?;
    let has_epub_structure = doc
        .root_element()
        .children()
        .any(|n| n.tag_name().name() == "metadata")
        && doc
            .root_element()
            .children()
            .any(|n| n.tag_name().name() == "manifest");
    let cover_update = match cover {
        Some(value) if extz && !(format == "oebzip" && has_epub_structure) => {
            extz_cover(&doc, &src, &mut archive, &package, value, &mut edits)?
        }
        Some(value) => modify_cover(&doc, &src, &package, &mut archive, value, &mut edits)?,
        None => None,
    };
    edits.sort_by_key(|(r, _)| (r.start, r.end));
    edits.dedup();
    let mut before = src.len();
    for (range, value) in edits.into_iter().rev() {
        if range.end > before {
            return Err("Overlapping EPUB metadata edits".into());
        }
        before = range.start;
        src.replace_range(range, &value);
    }
    parse_xml_dtd(&src).map_err(|e| format!("Invalid modified OPF: {e}"))?;
    let package_bytes = encoding.encode(&src);
    let extra_map: BTreeMap<String, Vec<u8>> = cover_update
        .as_ref()
        .map(|cu| cu.extra_entries.iter().cloned().collect())
        .unwrap_or_default();
    save_edited_with_meta(
        path,
        &original,
        Some((
            false,
            "This EPUB changed during the edit. Reopen it and try again.",
        )),
        move |out| {
            let mut writer = ZipWriter::new(out);
            writer
                .set_raw_comment(archive.comment().to_vec().into_boxed_slice())
                .map_err(|e| e.to_string())?;
            let mut wrote_cover = false;
            let mut wrote_package = false;
            for i in 0..archive.len() {
                let entry = archive.by_index(i).map_err(|e| e.to_string())?;
                let name = entry.name().map_err(|e| e.to_string())?.into_owned();
                let data = if name == package {
                    wrote_package = true;
                    Some(package_bytes.as_slice())
                } else if cover_update.as_ref().is_some_and(|cu| cu.path == name) {
                    wrote_cover = true;
                    cover_update.as_ref().map(|cu| cu.bytes.as_slice())
                } else {
                    extra_map.get(&name).map(Vec::as_slice)
                };
                if let Some(data) = data {
                    writer
                        .start_file(name, entry.options())
                        .map_err(|e| e.to_string())?;
                    writer.write_all(data).map_err(|e| e.to_string())?;
                } else {
                    writer.raw_copy_file(entry).map_err(|e| e.to_string())?;
                }
            }
            if !package_existed && !wrote_package {
                writer
                    .start_file(
                        &package,
                        SimpleFileOptions::default()
                            .compression_method(zip::CompressionMethod::Deflated),
                    )
                    .map_err(|e| e.to_string())?;
                writer
                    .write_all(&package_bytes)
                    .map_err(|e| e.to_string())?;
            }
            if !wrote_cover && let Some(cu) = &cover_update {
                writer
                    .start_file(
                        &cu.path,
                        SimpleFileOptions::default()
                            .compression_method(zip::CompressionMethod::Stored),
                    )
                    .map_err(|e| e.to_string())?;
                writer.write_all(&cu.bytes).map_err(|e| e.to_string())?;
            }
            writer.finish().map_err(|e| e.to_string())?;
            drop(archive);
            Ok(())
        },
    )
}
