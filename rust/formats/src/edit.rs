//! Edit selected OPF nodes in place within the package document. All other ZIP
//! entries are carried over directly, including their compressed payloads.
use crate::metadata::{DC, OPF, archive_package, resolve, xml_source};
use ebook_rs::dom::xml_escape;
use roxmltree::{Document, Node};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::Write,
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
        for item in metadata
            .children()
            .filter(|m| m.attribute("refines").and_then(|v| v.strip_prefix('#')) == Some(id))
        {
            edits.push((item.range(), String::new()));
        }
    }
}
fn meta_node(name: &str, value: &str) -> String {
    format!("<meta name=\"{name}\" content=\"{}\"/>", xml_escape(value))
}
fn write_dc(key: &str, value: &str, attributes: &str) -> String {
    format!(
        "<dc:{key} xmlns:dc=\"{DC}\"{attributes}>{}</dc:{key}>",
        xml_escape(value)
    )
}
fn unique_id(doc: &Document<'_>, prefix: &str) -> String {
    let used: BTreeSet<_> = doc
        .descendants()
        .filter_map(|n| n.attribute("id"))
        .collect();
    if !used.contains(prefix) {
        return prefix.to_owned();
    }
    (1..)
        .map(|i| format!("{prefix}-{i}"))
        .find(|s| !used.contains(s.as_str()))
        .unwrap()
}
fn write_epub3_authors(
    metadata: Node<'_, '_>,
    fields: &BTreeMap<String, String>,
    edits: &mut Edits,
    added: &mut String,
) {
    use crate::metadata::{epub3_author_role, epub3_creator_has_role, opf_metadata};
    let names = fields
        .get("authors")
        .map(|s| split_authors(s))
        .unwrap_or_else(|| opf_metadata(metadata).authors);
    let sorts = fields
        .get("author_sort")
        .map(|s| split_authors(s))
        .unwrap_or_default();
    // Restore the reserved MARC binding before emitting marc:relators, as
    // calibre does even if the publisher declared a different namespace.
    if let Some(prefix) = metadata.document().root_element().attribute_node("prefix") {
        static MARC: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"(^|\s)marc: \s*\S+").expect("MARC prefix declaration")
        });
        if MARC.is_match(prefix.value()) {
            let remaining = MARC.replace_all(prefix.value(), "");
            if remaining.trim().is_empty() {
                edits.push((prefix.range(), String::new()));
            } else {
                edits.push((prefix.range_value(), xml_escape(remaining.trim())));
            }
        }
    }
    // Stock replaces authors and unroled creators first. It replaces editors only
    // when they were the book's sole source of authorship.
    for role in ["aut", "edt"] {
        let creators: Vec<_> = metadata
            .children()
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
    let used: BTreeSet<_> = metadata
        .document()
        .descendants()
        .filter_map(|n| n.attribute("id"))
        .collect();
    let mut ids = (1..)
        .map(|i| format!("rune-author-{i}"))
        .filter(|s| !used.contains(s.as_str()));
    for (i, name) in names.iter().enumerate() {
        let id = ids.next().unwrap();
        added.push_str(&write_dc("creator", name, &format!(" id=\"{id}\"")));
        added.push_str(&format!(r##"<meta xmlns="{OPF}" refines="#{id}" property="role" scheme="marc:relators">aut</meta>"##));
        if let Some(sort) = sorts.get(i) {
            added.push_str(&format!(
                r##"<meta xmlns="{OPF}" refines="#{id}" property="file-as">{}</meta>"##,
                xml_escape(sort)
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
    added: &mut String,
) {
    let mut nodes: Vec<_> = metadata
        .children()
        .filter(|n| {
            n.tag_name().namespace() == Some(DC)
                && n.tag_name().name().eq_ignore_ascii_case("creator")
                && n.attribute((OPF, "role"))
                    .or_else(|| n.attribute("role"))
                    .is_none_or(|r| r == "aut")
                && crate::metadata::refined(metadata, *n, "role").is_none_or(|r| r == "aut")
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
                && let Some(first) = n.first_child()
                && let Some(last) = n.last_child()
            {
                edits.push((first.range().start..last.range().end, xml_escape(val)));
                if i == 0
                    && let Some(sv) = author_sort
                    && !sv.is_empty()
                {
                    apply_file_as(edits, src, metadata, *n, sv);
                    sort_applied = true;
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
                    added.push_str(&write_dc("creator", val, &extra));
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
            added.push_str(&write_dc("creator", val, &extra));
        }
    } else if let Some(sv) = author_sort
        && !sv.is_empty()
        && let Some(first) = nodes.drain(..).next()
    {
        apply_file_as(edits, src, metadata, first, sv);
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
        for item in metadata.children().filter(|m| {
            m.attribute("property") == Some("file-as")
                && m.attribute("refines").and_then(|r| r.strip_prefix('#')) == Some(id)
        }) {
            if let Some(t) = item.first_child() {
                edits.push((t.range(), xml_escape(value)));
            }
        }
    }
}

fn modify_fields(
    doc: &Document<'_>,
    src: &str,
    metadata: Node<'_, '_>,
    fields: &BTreeMap<String, String>,
    edits: &mut Edits,
) -> Result<(), String> {
    let mut added = String::new();
    let is_epub3 = doc
        .root_element()
        .attribute("version")
        .is_some_and(|v| v.split('.').next() == Some("3"));
    let handles_authors = fields.contains_key("authors") || fields.contains_key("author_sort");
    if handles_authors {
        if is_epub3 {
            write_epub3_authors(metadata, fields, edits, &mut added);
        } else {
            write_epub2_authors(src, metadata, fields, edits, &mut added);
        }
    }
    let named = |n: Node<'_, '_>, key: &str| {
        n.tag_name().name() == "meta" && n.attribute("name") == Some(key)
    };
    for (key, value) in fields {
        if handles_authors && matches!(key.as_str(), "authors" | "author_sort") {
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
            let mut nodes: Vec<_> = metadata
                .children()
                .filter(|n| {
                    n.tag_name().namespace() == Some(DC)
                        && n.tag_name().name().eq_ignore_ascii_case(dc)
                })
                .collect();
            if dc == "title" {
                nodes.truncate(1);
            }
            if dc == "creator" {
                nodes.retain(|n| {
                    n.attribute((OPF, "role"))
                        .or_else(|| n.attribute("role"))
                        .is_none_or(|r| r == "aut")
                        && crate::metadata::refined(metadata, *n, "role").is_none_or(|r| r == "aut")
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
                    language_codes.iter().map(String::as_str).collect()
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
            // Keep IDs, role refinements and attributes on retained elements.
            for (i, n) in nodes.iter().enumerate() {
                if let Some(val) = values.get(i)
                    && let Some(first) = n.first_child()
                    && let Some(last) = n.last_child()
                {
                    edits.push((first.range().start..last.range().end, xml_escape(val)));
                } else {
                    remove(edits, *n, metadata);
                    if let Some(val) = values.get(i) {
                        added.push_str(&write_dc(dc, val, ""));
                    }
                }
            }
            for val in values.iter().skip(nodes.len()) {
                added.push_str(&write_dc(dc, val, ""));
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
            for n in metadata.children().filter(|n| named(*n, name)) {
                remove(edits, n, metadata);
            }
            if !value.is_empty() {
                added.push_str(&meta_node(name, value));
            }
            if key == "series" || key == "series_index" {
                for n in metadata.children().filter(|n| {
                    n.attribute("property") == Some("belongs-to-collection")
                        && crate::metadata::refined(metadata, *n, "collection-type").as_deref()
                            == Some("series")
                }) {
                    if key == "series" {
                        if value.is_empty() {
                            remove(edits, n, metadata);
                        } else if let Some(text) = n.first_child() {
                            edits.push((text.range(), xml_escape(value)));
                        }
                    } else if !fields.get("series").is_some_and(|s| s.trim().is_empty())
                        && let Some(id) = n.attribute("id")
                    {
                        for p in metadata.children().filter(|p| {
                            p.attribute("property") == Some("group-position")
                                && p.attribute("refines").and_then(|s| s.strip_prefix('#'))
                                    == Some(id)
                        }) {
                            edits.push((p.range(), String::new()));
                        }
                        if !value.is_empty() {
                            added.push_str(&format!(
                                "<meta refines=\"#{}\" property=\"group-position\">{}</meta>",
                                xml_escape(id),
                                xml_escape(value)
                            ));
                        }
                    }
                }
            }
            continue;
        }
        match key.as_str() {
            "identifiers" | "isbn" => {
                let mut values = BTreeMap::new();
                if key == "isbn" && !value.is_empty() {
                    values.insert("isbn".to_owned(), value.to_owned());
                }
                if key == "identifiers" {
                    for (kind, val) in split_identifier_pairs(value)? {
                        values.insert(kind, val);
                    }
                }
                let unique = doc.root_element().attribute("unique-identifier");
                for n in metadata
                    .children()
                    .filter(|n| n.has_tag_name((DC, "identifier")))
                {
                    let text = n.text().unwrap_or("");
                    let urn = text
                        .get(..4)
                        .filter(|s| s.eq_ignore_ascii_case("urn:"))
                        .and_then(|_| text[4..].split_once(':'));
                    let scheme = n
                        .attribute((OPF, "scheme"))
                        .or_else(|| urn.map(|(s, _)| s))
                        .unwrap_or("uri")
                        .to_lowercase();
                    if key == "isbn" && scheme != "isbn" {
                        continue;
                    }
                    if let Some(new) = values.remove(&scheme) {
                        if let Some(t) = n.first_child() {
                            edits.push((
                                t.range(),
                                if urn.is_some() {
                                    xml_escape(&format!("urn:{scheme}:{new}"))
                                } else {
                                    xml_escape(&new)
                                },
                            ));
                        }
                    } else if n.attribute("id").is_none() || n.attribute("id") != unique {
                        remove(edits, n, metadata);
                    }
                }
                for (kind, val) in values {
                    added.push_str(&write_dc("identifier", &format!("urn:{kind}:{val}"), ""));
                }
            }
            "author_sort" => {
                let n = metadata
                    .children()
                    .find(|n| n.has_tag_name((DC, "creator")));
                if let Some(n) = n
                    && !fields.get("authors").is_some_and(|v| v.trim().is_empty())
                {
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
                        for item in metadata.children().filter(|m| {
                            m.attribute("property") == Some("file-as")
                                && m.attribute("refines").and_then(|r| r.strip_prefix('#'))
                                    == Some(id)
                        }) {
                            if let Some(t) = item.first_child() {
                                edits.push((t.range(), xml_escape(value)));
                            }
                        }
                    }
                }
            }
            _ => return Err(format!("Unsupported embedded metadata field: {key}")),
        }
    }
    if !added.is_empty() {
        insert_before_close(edits, src, metadata, added)?;
    }
    Ok(())
}

fn modify_cover(
    doc: &Document<'_>,
    src: &str,
    package: &str,
    archive: &mut ZipArchive<File>,
    cover: Option<&[u8]>,
    edits: &mut Edits,
) -> Result<Option<String>, String> {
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
    let metas: Vec<_> = metadata
        .children()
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
    let media = format.to_mime_type();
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
    {
        if item.attribute("media-type") != Some(media) {
            attribute(edits, src, item, "media-type", media);
        }
        if !metas.iter().any(|m| m.attribute("content") == Some(id)) {
            for m in metas {
                edits.push((m.range(), String::new()));
            }
            insert_before_close(edits, src, metadata, meta_node("cover", id))?;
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
        return Ok(resource);
    }
    let id = unique_id(doc, "rune-cover");
    let ext = format.extensions_str()[0];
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
    insert_before_close(
        edits,
        src,
        manifest,
        format!("<item id=\"{id}\" href=\"{href}\" media-type=\"{media}\"{property}/>"),
    )?;
    for n in metas {
        edits.push((n.range(), String::new()));
    }
    insert_before_close(edits, src, metadata, meta_node("cover", &id))?;
    Ok(Some(path))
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
) -> Result<Option<String>, String> {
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
    let ext = match image::guess_format(bytes).map_err(|e| e.to_string())? {
        image::ImageFormat::Jpeg => "jpg",
        image::ImageFormat::Png => "png",
        _ => return Err("Use a PNG or JPEG archive cover".into()),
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
        insert_before_close(edits, src, meta, meta_node("cover", &path))?;
    }
    Ok(Some(path))
}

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
    let package = archive_package(&mut archive, extz)?;
    let (mut src, encoding) = xml_source(&mut archive, &package)?;
    let doc = crate::metadata::parse_xml_dtd(&src).map_err(|e| e.to_string())?;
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
    let cover_path = match cover {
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
    Document::parse(&src).map_err(|e| format!("Invalid modified OPF: {e}"))?;
    let package_bytes = encoding.encode(&src);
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
        for i in 0..archive.len() {
            let entry = archive.by_index(i).map_err(|e| e.to_string())?;
            let name = entry.name().map_err(|e| e.to_string())?.into_owned();
            let data = if name == package {
                Some(package_bytes.as_slice())
            } else if cover_path.as_ref() == Some(&name) {
                wrote_cover = true;
                cover.flatten()
            } else {
                None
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
        if !wrote_cover && let (Some(name), Some(data)) = (cover_path, cover.flatten()) {
            writer
                .start_file(
                    name,
                    SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
                )
                .map_err(|e| e.to_string())?;
            writer.write_all(data).map_err(|e| e.to_string())?;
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
