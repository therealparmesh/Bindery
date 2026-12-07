//! Edit selected OPF nodes in place within the package document. All other ZIP
//! entries are carried over directly, including their compressed payloads.
use crate::metadata::{
    DC, OPF, OPF12, archive_package, is_series_collection, parse_bare_identifier, parse_xml_dtd,
    resolve, xml_source,
};
use ebook_rs::dom::xml_escape;
use roxmltree::{Document, Node};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Cursor, Write},
    ops::Range,
    path::Path,
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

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

pub(crate) fn join_authors(authors: &[String]) -> String {
    authors
        .iter()
        .map(|a| a.replace('&', "&&"))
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

fn opf_attr<'a>(n: Node<'a, 'a>, name: &str) -> Option<&'a str> {
    n.attribute((OPF, name))
        .or_else(|| n.attribute((OPF12, name)))
        .or_else(|| n.attribute(name))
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

fn close_start(source: &str, n: Node<'_, '_>) -> Result<usize, String> {
    let range = n.range();
    source[range.clone()]
        .rfind("</")
        .map(|i| i + range.start)
        .ok_or_else(|| format!("Invalid or empty {} element", n.tag_name().name()))
}
fn insert_before_close(
    edits: &mut Edits,
    source: &str,
    n: Node<'_, '_>,
    value: String,
) -> Result<(), String> {
    let range = n.range();
    let raw = &source[range.clone()];
    if raw.ends_with("/>") {
        let tag_name = raw[1..]
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .ok_or_else(|| format!("Invalid or empty {} element", n.tag_name().name()))?;
        let edit_range = range.end - 2..range.end;
        let close_tag = format!("</{tag_name}>");
        if let Some((_, existing)) = edits.iter_mut().find(|(r, _)| *r == edit_range)
            && existing.ends_with(&close_tag)
        {
            let at = existing.len() - close_tag.len();
            existing.insert_str(at, &value);
        } else {
            edits.push((edit_range, format!(">{value}{close_tag}")));
        }
        return Ok(());
    }
    let pos = close_start(source, n)?;
    edits.push((pos..pos, value));
    Ok(())
}
pub(crate) fn attribute(edits: &mut Edits, source: &str, n: Node<'_, '_>, key: &str, value: &str) {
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
    if let (Some(first), Some(last)) = (n.first_child(), n.last_child()) {
        edits.push((first.range().start..last.range().end, escaped));
        return;
    }
    let raw = &src[n.range()];
    if raw.ends_with("/>") {
        let tag_name = raw[1..]
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or(n.tag_name().name());
        edits.push((
            n.range().end - 2..n.range().end,
            format!(">{escaped}</{tag_name}>"),
        ));
    } else if let Some(pos) = raw.rfind("</") {
        let at = n.range().start + pos;
        edits.push((at..at, escaped));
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
        .map(|i| format!("rune-author-{i}"))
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
/// (e.g. `uri:https://example.com/a,b,isbn:9780140449136`).
pub fn split_identifier_pairs(value: &str) -> Result<Vec<(String, String)>, String> {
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
                    " xmlns:runeopf=\"{OPF}\" runeopf:file-as=\"{}\"",
                    xml_escape(sv)
                )
            }
        };
        for (i, n) in nodes.iter().enumerate() {
            if let Some(val) = values.get(i)
                && n.tag_name().name() == "creator"
                && let Some(first) = n.first_child()
                && let Some(last) = n.last_child()
            {
                let old_text = n.text().map(str::trim);
                edits.push((first.range().start..last.range().end, xml_escape(val)));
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
        let prefix = n.lookup_prefix(OPF).unwrap_or("runeopf");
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
            if let Some(t) = item.first_child() {
                edits.push((t.range(), xml_escape(value)));
            }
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

fn modify_fields(
    doc: &Document<'_>,
    src: &str,
    metadata: Node<'_, '_>,
    fields: &BTreeMap<String, String>,
    edits: &mut Edits,
) -> Result<(), String> {
    let mut added = MetadataAdded::default();
    let is_epub3 = doc
        .root_element()
        .attribute("version")
        .is_some_and(|v| v.split('.').next() == Some("3"));
    let opf_el_prefix = opf_element_prefix(doc);
    let mut strip_marc_prefix = false;
    let mut need_calibre_prefix = false;
    let handles_authors = fields.contains_key("authors") || fields.contains_key("author_sort");
    if handles_authors {
        if is_epub3 {
            strip_marc_prefix = true;
            write_epub3_authors(metadata, opf_el_prefix, fields, edits, &mut added);
        } else {
            write_epub2_authors(src, metadata, fields, edits, &mut added);
        }
    }
    let named = |n: Node<'_, '_>, key: &str| {
        n.tag_name().name() == "meta" && n.attribute("name") == Some(key)
    };
    let mut created_title_id: Option<String> = None;
    let mut replaced_title_node = false;
    let title_cleared = fields.get("title").is_some_and(|v| v.trim().is_empty());
    let handles_epub3_series =
        is_epub3 && (fields.contains_key("series") || fields.contains_key("series_index"));
    if handles_epub3_series {
        let legacy_series_nodes: Vec<_> = metadata_items(metadata)
            .into_iter()
            .filter(|n| named(*n, "calibre:series"))
            .collect();
        let legacy_series_index: Option<String> = metadata_items(metadata)
            .into_iter()
            .find(|n| named(*n, "calibre:series_index"))
            .and_then(|n| n.attribute("content"))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if fields.contains_key("series") {
            for n in &legacy_series_nodes {
                remove(edits, *n, metadata);
            }
        }
        if fields.contains_key("series_index") || fields.contains_key("series") {
            for n in metadata_items(metadata)
                .into_iter()
                .filter(|n| named(*n, "calibre:series_index"))
            {
                remove(edits, n, metadata);
            }
        }
        let existing_series: Vec<_> = metadata_items(metadata)
            .into_iter()
            .filter(|n| is_series_collection(metadata, *n))
            .collect();
        if let Some(series_raw) = fields.get("series") {
            let series_val = series_raw.trim();
            if series_val.is_empty() {
                for n in existing_series {
                    remove(edits, n, metadata);
                }
            } else if let Some(first) = existing_series.first().copied() {
                for extra in existing_series.iter().skip(1) {
                    remove(edits, *extra, metadata);
                }
                replace_element_text(edits, src, first, series_val);
                let id = if let Some(existing_id) = first.attribute("id") {
                    existing_id.to_owned()
                } else {
                    let id = unique_id(doc, "id-series");
                    attribute(edits, src, first, "id", &id);
                    id
                };
                if let Some(idx_raw) = fields.get("series_index") {
                    let idx_val = idx_raw.trim();
                    for p in metadata_items(metadata).into_iter().filter(|p| {
                        p.attribute("property") == Some("group-position")
                            && p.attribute("refines").and_then(|s| s.strip_prefix('#'))
                                == Some(id.as_str())
                    }) {
                        edits.push((p.range(), String::new()));
                    }
                    if !idx_val.is_empty() {
                        added.push_meta(&meta_prop(
                            opf_el_prefix,
                            &format!(
                                " refines=\"#{}\" property=\"group-position\"",
                                xml_escape(&id)
                            ),
                            idx_val,
                        ));
                    }
                } else if let Some(idx_val) = legacy_series_index.as_deref()
                    && !metadata_items(metadata).into_iter().any(|p| {
                        p.attribute("property") == Some("group-position")
                            && p.attribute("refines").and_then(|s| s.strip_prefix('#'))
                                == Some(id.as_str())
                    })
                {
                    added.push_meta(&meta_prop(
                        opf_el_prefix,
                        &format!(
                            " refines=\"#{}\" property=\"group-position\"",
                            xml_escape(&id)
                        ),
                        idx_val,
                    ));
                }
            } else {
                let id = unique_id(doc, "id-series");
                added.push_meta(&meta_prop(
                    opf_el_prefix,
                    &format!(
                        " property=\"belongs-to-collection\" id=\"{}\"",
                        xml_escape(&id)
                    ),
                    series_val,
                ));
                added.push_meta(&meta_prop(
                    opf_el_prefix,
                    &format!(
                        " refines=\"#{}\" property=\"collection-type\"",
                        xml_escape(&id)
                    ),
                    "series",
                ));
                let idx_val = fields
                    .get("series_index")
                    .map(|s| s.trim())
                    .or(legacy_series_index.as_deref())
                    .filter(|s| !s.is_empty());
                if let Some(idx_val) = idx_val {
                    added.push_meta(&meta_prop(
                        opf_el_prefix,
                        &format!(
                            " refines=\"#{}\" property=\"group-position\"",
                            xml_escape(&id)
                        ),
                        idx_val,
                    ));
                }
            }
        } else if let Some(idx_raw) = fields.get("series_index") {
            let idx_val = idx_raw.trim();
            if !existing_series.is_empty() {
                for n in &legacy_series_nodes {
                    remove(edits, *n, metadata);
                }
                let mut allocated_ids = BTreeSet::new();
                for n in existing_series {
                    let id = if let Some(existing_id) = n.attribute("id") {
                        for p in metadata_items(metadata).into_iter().filter(|p| {
                            p.attribute("property") == Some("group-position")
                                && p.attribute("refines").and_then(|s| s.strip_prefix('#'))
                                    == Some(existing_id)
                        }) {
                            edits.push((p.range(), String::new()));
                        }
                        Some(existing_id.to_owned())
                    } else if !idx_val.is_empty() {
                        let new_id = unique_id_avoiding(doc, "id-series", &mut allocated_ids);
                        attribute(edits, src, n, "id", &new_id);
                        Some(new_id)
                    } else {
                        None
                    };
                    if let Some(id) = id
                        && !idx_val.is_empty()
                    {
                        added.push_meta(&meta_prop(
                            opf_el_prefix,
                            &format!(
                                " refines=\"#{}\" property=\"group-position\"",
                                xml_escape(&id)
                            ),
                            idx_val,
                        ));
                    }
                }
            } else if let Some(legacy_name) = legacy_series_nodes
                .iter()
                .find_map(|n| n.attribute("content"))
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                for n in legacy_series_nodes {
                    remove(edits, n, metadata);
                }
                let id = unique_id(doc, "id-series");
                added.push_meta(&meta_prop(
                    opf_el_prefix,
                    &format!(
                        " property=\"belongs-to-collection\" id=\"{}\"",
                        xml_escape(&id)
                    ),
                    legacy_name,
                ));
                added.push_meta(&meta_prop(
                    opf_el_prefix,
                    &format!(
                        " refines=\"#{}\" property=\"collection-type\"",
                        xml_escape(&id)
                    ),
                    "series",
                ));
                if !idx_val.is_empty() {
                    added.push_meta(&meta_prop(
                        opf_el_prefix,
                        &format!(
                            " refines=\"#{}\" property=\"group-position\"",
                            xml_escape(&id)
                        ),
                        idx_val,
                    ));
                }
            }
        }
    }
    for (key, value) in fields {
        if handles_authors && matches!(key.as_str(), "authors" | "author_sort") {
            continue;
        }
        if handles_epub3_series && matches!(key.as_str(), "series" | "series_index") {
            continue;
        }
        let value = value.trim();
        let dc = match key.as_str() {
            "title" | "publisher" => Some(key.as_str()),
            "comments" => Some("description"),
            "pubdate" => Some("date"),
            "tags" => Some("subject"),
            "languages" => Some("language"),
            "authors" => Some("creator"),
            _ => None,
        };
        if let Some(dc) = dc {
            let mut nodes: Vec<_> = metadata_items(metadata)
                .into_iter()
                .filter(|n| {
                    n.tag_name().namespace() == Some(DC)
                        && n.tag_name().name().eq_ignore_ascii_case(dc)
                })
                .collect();
            if dc == "title" {
                nodes = select_main_title(metadata, is_epub3).into_iter().collect();
            }
            if dc == "date" && !is_epub3 {
                nodes.retain(|n| {
                    opf_attr(*n, "event").is_none_or(|e| e.eq_ignore_ascii_case("publication"))
                });
            }
            if dc == "creator" {
                nodes.retain(|n| {
                    opf_attr(*n, "role").is_none_or(|r| r.eq_ignore_ascii_case("aut"))
                        && crate::metadata::refined(metadata, *n, "role")
                            .is_none_or(|r| r.eq_ignore_ascii_case("aut"))
                });
            }
            let author_names;
            let language_codes;
            let values: Vec<_> = match key.as_str() {
                "tags" => value.split(',').collect(),
                "languages" => {
                    // calibre preserves an existing language when no library value was supplied.
                    if value.is_empty() {
                        continue;
                    }
                    language_codes =
                        crate::languages::for_opf(nodes.iter().filter_map(|n| n.text()), value);
                    if language_codes.is_empty() {
                        if !nodes.is_empty() {
                            continue;
                        }
                        vec!["und"]
                    } else {
                        language_codes.iter().map(String::as_str).collect()
                    }
                }
                "authors" => {
                    author_names = split_authors(value);
                    author_names.iter().map(String::as_str).collect()
                }
                _ => vec![value],
            };
            let values: Vec<_> = values
                .into_iter()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .collect();
            // Keep IDs, role refinements and attributes on retained lowercase elements.
            // OPF 1.2 mixed-case elements (e.g. <dc:Title>, <dc:Language>) are replaced with lowercase.
            for (i, n) in nodes.iter().enumerate() {
                let stale_epub3_date_event = is_epub3
                    && dc == "date"
                    && (n.attribute((OPF, "event")).is_some() || n.attribute("event").is_some());
                if let Some(val) = values.get(i)
                    && n.tag_name().name() == dc
                    && !stale_epub3_date_event
                {
                    replace_element_text(edits, src, *n, val);
                } else {
                    remove(edits, *n, metadata);
                    if dc == "title" {
                        replaced_title_node = true;
                    }
                    if let Some(val) = values.get(i) {
                        let extra_attr = if dc == "title"
                            && is_epub3
                            && created_title_id.is_none()
                            && fields
                                .get("title_sort")
                                .is_some_and(|s| !s.trim().is_empty())
                        {
                            let id = unique_id(doc, "id-title");
                            let attr = format!(" id=\"{}\"", xml_escape(&id));
                            created_title_id = Some(id);
                            attr
                        } else {
                            String::new()
                        };
                        added.push_dc(&write_dc(dc, val, &extra_attr));
                    }
                }
            }
            for val in values.iter().skip(nodes.len()) {
                let extra_attr = if dc == "title"
                    && is_epub3
                    && fields
                        .get("title_sort")
                        .is_some_and(|s| !s.trim().is_empty())
                {
                    let id = unique_id(doc, "id-title");
                    let attr = format!(" id=\"{}\"", xml_escape(&id));
                    created_title_id = Some(id);
                    attr
                } else {
                    String::new()
                };
                added.push_dc(&write_dc(dc, val, &extra_attr));
            }
            continue;
        }
        if is_epub3 && key == "title_sort" {
            for n in metadata_items(metadata)
                .into_iter()
                .filter(|n| named(*n, "calibre:title_sort"))
            {
                remove(edits, n, metadata);
            }
            if let Some(ref id) = created_title_id {
                if !value.is_empty() {
                    added.push_meta(&meta_prop(
                        opf_el_prefix,
                        &format!(" refines=\"#{}\" property=\"file-as\"", xml_escape(id)),
                        value,
                    ));
                }
            } else if !title_cleared
                && !replaced_title_node
                && let Some(title_node) = select_main_title(metadata, true)
            {
                if let Some(a) = title_node.attributes().find(|a| a.name() == "file-as") {
                    edits.push((a.range(), String::new()));
                }
                let id = if let Some(existing_id) = title_node.attribute("id") {
                    for item in metadata_items(metadata).into_iter().filter(|m| {
                        m.attribute("property") == Some("file-as")
                            && m.attribute("refines").and_then(|r| r.strip_prefix('#'))
                                == Some(existing_id)
                    }) {
                        edits.push((item.range(), String::new()));
                    }
                    existing_id.to_owned()
                } else if !value.is_empty() {
                    let id = unique_id(doc, "id-title");
                    attribute(edits, src, title_node, "id", &id);
                    id
                } else {
                    String::new()
                };
                if !value.is_empty() && !id.is_empty() {
                    added.push_meta(&meta_prop(
                        opf_el_prefix,
                        &format!(" refines=\"#{}\" property=\"file-as\"", xml_escape(&id)),
                        value,
                    ));
                }
            }
            continue;
        }
        if is_epub3 && key == "rating" {
            for n in metadata_items(metadata).into_iter().filter(|n| {
                named(*n, "calibre:rating")
                    || (n.tag_name().name() == "meta"
                        && n.attribute("property") == Some("calibre:rating"))
            }) {
                remove(edits, n, metadata);
            }
            if !value.is_empty() {
                need_calibre_prefix = true;
                added.push_meta(&meta_prop(
                    opf_el_prefix,
                    " property=\"calibre:rating\"",
                    value,
                ));
            }
            continue;
        }
        if let Some(name) = match key.as_str() {
            "series" => Some("calibre:series"),
            "series_index" => Some("calibre:series_index"),
            "rating" => Some("calibre:rating"),
            "title_sort" => Some("calibre:title_sort"),
            _ => None,
        } {
            for n in metadata_items(metadata)
                .into_iter()
                .filter(|n| named(*n, name))
            {
                remove(edits, n, metadata);
            }
            if !value.is_empty() {
                added.push_meta(&meta_node(opf_el_prefix, name, value));
            }
            continue;
        }
        match key.as_str() {
            "user_metadata" => {
                for n in metadata_items(metadata).into_iter().filter(|n| {
                    n.tag_name().name() == "meta"
                        && (n
                            .attribute("name")
                            .is_some_and(|v| v.starts_with("calibre:user_metadata:"))
                            || n.attribute("property") == Some("calibre:user_metadata"))
                }) {
                    remove(edits, n, metadata);
                }
                if !value.is_empty() {
                    let parsed: serde_json::Map<String, serde_json::Value> =
                        serde_json::from_str(value)
                            .map_err(|e| format!("Invalid user_metadata JSON object: {e}"))?;
                    if !parsed.is_empty() {
                        if is_epub3 {
                            need_calibre_prefix = true;
                            let serialized =
                                serde_json::to_string(&parsed).map_err(|e| e.to_string())?;
                            added.push_meta(&meta_prop(
                                opf_el_prefix,
                                " property=\"calibre:user_metadata\"",
                                &serialized,
                            ));
                        } else {
                            for (col, mut col_val) in parsed {
                                let col_key = if col.starts_with('#') {
                                    col
                                } else {
                                    format!("#{col}")
                                };
                                if let Some(obj) = col_val.as_object_mut()
                                    && !obj.contains_key("is_multiple2")
                                    && let Some(mult_obj) =
                                        obj.get("is_multiple").and_then(|v| v.as_object()).cloned()
                                {
                                    let legacy_multiple = if mult_obj.is_empty() {
                                        serde_json::Value::Null
                                    } else {
                                        mult_obj
                                            .get("cache_to_list")
                                            .cloned()
                                            .unwrap_or(serde_json::Value::Null)
                                    };
                                    obj.insert(
                                        "is_multiple2".to_owned(),
                                        serde_json::Value::Object(mult_obj),
                                    );
                                    obj.insert("is_multiple".to_owned(), legacy_multiple);
                                }
                                let serialized =
                                    serde_json::to_string(&col_val).map_err(|e| e.to_string())?;
                                added.push_meta(&meta_node(
                                    opf_el_prefix,
                                    &format!("calibre:user_metadata:{col_key}"),
                                    &serialized,
                                ));
                            }
                        }
                    }
                }
            }
            "identifiers" | "isbn" => {
                if key == "isbn" && fields.contains_key("identifiers") {
                    continue;
                }
                let mut values = BTreeMap::new();
                if key == "isbn" && !value.is_empty() {
                    values.insert("isbn".to_owned(), value.to_owned());
                }
                if key == "identifiers" {
                    for (kind, val) in split_identifier_pairs(value)? {
                        if !val.trim().is_empty() {
                            values.insert(kind, val);
                        }
                    }
                    if let Some(isbn_raw) = fields.get("isbn") {
                        let isbn_val = isbn_raw.trim();
                        if isbn_val.is_empty() {
                            values.remove("isbn");
                        } else {
                            values.insert("isbn".to_owned(), isbn_val.to_owned());
                        }
                    }
                }
                let unique = doc.root_element().attribute("unique-identifier");
                let opf_scheme_prefix = metadata.lookup_prefix(OPF);
                let format_epub2_id = |kind: &str, val: &str, extra_id: &str| -> String {
                    let scheme_upper = kind.to_ascii_uppercase();
                    let scheme_attr = match opf_scheme_prefix {
                        Some(p) if !p.is_empty() => {
                            format!(" {p}:scheme=\"{}\"", xml_escape(&scheme_upper))
                        }
                        _ => format!(
                            " xmlns:opf=\"{OPF}\" opf:scheme=\"{}\"",
                            xml_escape(&scheme_upper)
                        ),
                    };
                    let formatted = if kind == "uuid"
                        && !val
                            .get(..9)
                            .is_some_and(|s| s.eq_ignore_ascii_case("urn:uuid:"))
                    {
                        format!("urn:uuid:{val}")
                    } else {
                        val.to_owned()
                    };
                    write_dc(
                        "identifier",
                        &formatted,
                        &format!("{extra_id}{scheme_attr}"),
                    )
                };
                for n in metadata_items(metadata).into_iter().filter(|n| {
                    n.tag_name().namespace() == Some(DC)
                        && n.tag_name().name().eq_ignore_ascii_case("identifier")
                }) {
                    let text = n.text().unwrap_or("").trim();
                    let urn = text
                        .get(..4)
                        .filter(|s| s.eq_ignore_ascii_case("urn:"))
                        .and_then(|_| text[4..].split_once(':'));
                    let opf_scheme = opf_attr(n, "scheme").filter(|s| !s.is_empty());
                    let bare = if urn.is_none() && opf_scheme.is_none() {
                        parse_bare_identifier(text)
                    } else {
                        None
                    };
                    let scheme = urn
                        .map(|(s, _)| s)
                        .or(opf_scheme)
                        .or_else(|| bare.map(|(s, _)| s))
                        .unwrap_or("uri")
                        .to_lowercase();
                    if key == "isbn" && scheme != "isbn" {
                        continue;
                    }
                    if let Some(new) = values.remove(&scheme) {
                        let replacement = if urn.is_some() {
                            format!("urn:{scheme}:{new}")
                        } else if bare.is_some() {
                            format!("{scheme}:{new}")
                        } else {
                            new.clone()
                        };
                        if n.tag_name().name() != "identifier" {
                            let id_attr = n
                                .attribute("id")
                                .map(|id| format!(" id=\"{}\"", xml_escape(id)))
                                .unwrap_or_default();
                            remove(edits, n, metadata);
                            if is_epub3 {
                                added.push_dc(&write_dc("identifier", &replacement, &id_attr));
                            } else {
                                added.push_dc(&format_epub2_id(&scheme, &new, &id_attr));
                            }
                        } else {
                            replace_element_text(edits, src, n, &replacement);
                        }
                    } else if n.attribute("id").is_none() || n.attribute("id") != unique {
                        remove(edits, n, metadata);
                    }
                }
                for (kind, val) in values {
                    if is_epub3 {
                        let formatted = match kind.as_str() {
                            "isbn" => {
                                if val
                                    .get(..9)
                                    .is_some_and(|s| s.eq_ignore_ascii_case("urn:isbn:"))
                                {
                                    val
                                } else {
                                    format!("urn:isbn:{val}")
                                }
                            }
                            "uuid" => {
                                if val
                                    .get(..9)
                                    .is_some_and(|s| s.eq_ignore_ascii_case("urn:uuid:"))
                                {
                                    val
                                } else {
                                    format!("urn:uuid:{val}")
                                }
                            }
                            _ => format!("{kind}:{val}"),
                        };
                        added.push_dc(&write_dc("identifier", &formatted, ""));
                    } else {
                        added.push_dc(&format_epub2_id(&kind, &val, ""));
                    }
                }
            }
            _ => return Err(format!("Unsupported embedded metadata field: {key}")),
        }
    }
    if is_epub3 {
        let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        if let Some(modified) = metadata_items(metadata).into_iter().find(|n| {
            n.tag_name().name() == "meta"
                && n.attribute("property") == Some("dcterms:modified")
                && n.attribute("refines").is_none()
        }) {
            replace_element_text(edits, src, modified, &now);
        } else {
            added.push_meta(&meta_prop(
                opf_el_prefix,
                " property=\"dcterms:modified\"",
                &now,
            ));
        }
    }
    update_package_prefix(doc, src, edits, strip_marc_prefix, need_calibre_prefix);
    let dc_container = metadata
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "dc-metadata");
    let x_container = metadata
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "x-metadata");
    if dc_container.is_some() || x_container.is_some() {
        if !added.dc.is_empty() {
            insert_before_close(edits, src, dc_container.unwrap_or(metadata), added.dc)?;
        }
        if !added.meta.is_empty() {
            insert_before_close(edits, src, x_container.unwrap_or(metadata), added.meta)?;
        }
    } else if !added.combined.is_empty() {
        insert_before_close(edits, src, metadata, added.combined)?;
    }
    Ok(())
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
    let id = unique_id(doc, "rune-cover");
    let (href, path) = (0..)
        .find_map(|i| {
            let href = if i == 0 {
                format!("rune-cover.{ext}")
            } else {
                format!("rune-cover-{i}.{ext}")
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
    let path = (0..)
        .map(|i| {
            if i == 0 {
                format!("rune-cover.{ext}")
            } else {
                format!("rune-cover-{i}.{ext}")
            }
        })
        .find(|p| archive.index_for_name(p).is_none() || previous.as_ref() == Some(p))
        .unwrap();
    if root.tag_name().name() == "metadata" {
        insert_before_close(
            edits,
            src,
            root,
            format!("<cover-relpath-from-base>{path}</cover-relpath-from-base>"),
        )?;
    } else {
        insert_before_close(edits, src, meta, meta_node(opf_el_prefix, "cover", &path))?;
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
    let extz = matches!(format.as_str(), "txtz" | "htmlz");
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
    let (package, package_existed, mut src, encoding) = match archive_package(&mut archive, extz) {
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
    let mut edits = vec![];
    modify_fields(&doc, &src, metadata, fields, &mut edits)?;
    let cover_update = match cover {
        Some(value) if extz => extz_cover(&doc, &src, &mut archive, &package, value, &mut edits)?,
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
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut stage = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    {
        let mut writer = ZipWriter::new(stage.as_file_mut());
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
                    SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
                )
                .map_err(|e| e.to_string())?;
            writer.write_all(&cu.bytes).map_err(|e| e.to_string())?;
        }
        writer.finish().map_err(|e| e.to_string())?;
    }
    drop(archive);
    stage.flush().map_err(|e| e.to_string())?;
    stage
        .as_file()
        .set_permissions(original.permissions())
        .map_err(|e| e.to_string())?;
    let now = fs::metadata(path).map_err(|e| e.to_string())?;
    if now.len() != original.len() || now.modified().ok() != original.modified().ok() {
        return Err("This EPUB changed during the edit. Reopen it and try again.".into());
    }
    stage.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}
