//! Read and edit OpenDocument Text (`meta.xml`) metadata, matching calibre 9.20's ODT writer.
use crate::escape_xml_text as esc;
use crate::metadata::{
    BookMetadata, is_undefined_pubdate, node_text, save_edited, split_comma_tags,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Write,
    path::Path,
};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

const OFFICENS: &str = "urn:oasis:names:tc:opendocument:xmlns:office:1.0";
const METANS: &str = "urn:oasis:names:tc:opendocument:xmlns:meta:1.0";
const DCNS: &str = "http://purl.org/dc/elements/1.1/";
const MANIFESTNS: &str = "urn:oasis:names:tc:opendocument:xmlns:manifest:1.0";
const DRAWNS: &str = "urn:oasis:names:tc:opendocument:xmlns:drawing:1.0";
const XLINKNS: &str = "http://www.w3.org/1999/xlink";

pub(crate) const FIELDS: &[&str] = &[
    "title",
    "title_sort",
    "authors",
    "author_sort",
    "comments",
    "tags",
    "languages",
    "pubdate",
    "publisher",
    "series",
    "series_index",
    "identifiers",
    "rating",
];

fn normalize_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn empty_meta(version: Option<&str>) -> String {
    let ver = esc(version.unwrap_or("1.3"));
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><office:document-meta xmlns:office="{OFFICENS}" xmlns:meta="{METANS}" xmlns:dc="{DCNS}" office:version="{ver}"><office:meta/></office:document-meta>"#
    )
}

fn extract_cover(zip: &mut ZipArchive<File>) -> Option<Vec<u8>> {
    const LIMIT: u64 = 32 << 20;
    if zip.index_for_name("content.xml").is_some()
        && let Ok(bytes) = crate::metadata::entry(zip, "content.xml", 16 * 1024 * 1024)
        && let Ok(raw) = crate::decode_xml_text(&bytes, "content.xml")
        && let Ok(doc) = crate::metadata::parse_xml_dtd(&raw)
        && let Some(frame) = doc.descendants().find(|n| {
            n.is_element()
                && n.tag_name().name() == "frame"
                && n.tag_name().namespace().is_none_or(|ns| ns == DRAWNS)
                && n.attribute((DRAWNS, "name"))
                    .or_else(|| n.attribute("name"))
                    .is_some_and(|name| name.eq_ignore_ascii_case("opf.cover"))
        })
        && let Some(href) = frame
            .descendants()
            .find(|n| {
                n.is_element()
                    && n.tag_name().name() == "image"
                    && n.tag_name().namespace().is_none_or(|ns| ns == DRAWNS)
            })
            .and_then(|img| {
                img.attribute((XLINKNS, "href"))
                    .or_else(|| img.attribute("href"))
            })
            .and_then(|h| crate::metadata::resolve("content.xml", h.trim().trim_start_matches('/')))
        && let Ok(cover_bytes) = crate::metadata::entry(zip, &href, LIMIT)
        && image::guess_format(&cover_bytes).is_ok()
    {
        return Some(cover_bytes);
    }
    let mut candidates: Vec<(u8, String)> = (0..zip.len())
        .filter_map(|i| {
            let entry = zip.by_index(i).ok()?;
            if entry.is_dir() || entry.size() > LIMIT {
                return None;
            }
            let name = entry.name().ok()?.into_owned();
            if name.starts_with("Pictures/") {
                let rank = if name.to_ascii_lowercase().contains("cover") {
                    0
                } else {
                    1
                };
                Some((rank, name))
            } else if name == "Thumbnails/thumbnail.png" {
                Some((2, name))
            } else {
                None
            }
        })
        .collect();
    candidates.sort();
    candidates.into_iter().find_map(|(_, name)| {
        crate::metadata::entry(zip, &name, LIMIT)
            .ok()
            .filter(|bytes| image::guess_format(bytes).is_ok())
    })
}

pub(crate) fn read(path: &Path) -> Result<BookMetadata, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut zip = ZipArchive::new(file).map_err(|e| e.to_string())?;
    if zip.index_for_name("meta.xml").is_none() {
        return Ok(BookMetadata {
            cover: extract_cover(&mut zip),
            ..Default::default()
        });
    }
    let bytes = crate::metadata::entry(&mut zip, "meta.xml", 16 * 1024 * 1024)?;
    let raw = crate::decode_xml_text(&bytes, "meta.xml")?;
    let doc = crate::metadata::parse_xml_dtd(&raw).map_err(|e| e.to_string())?;
    let find = |ns: &str, name: &str| -> Option<String> {
        doc.descendants()
            .find(|n| n.tag_name().namespace() == Some(ns) && n.tag_name().name() == name)
            .map(|n| normalize_ws(&node_text(n)))
            .filter(|s| !s.is_empty())
    };
    let mut user_defined: BTreeMap<String, String> = BTreeMap::new();
    for node in doc.descendants().filter(|n| {
        n.tag_name().namespace() == Some(METANS) && n.tag_name().name() == "user-defined"
    }) {
        if let Some(name) = node.attribute((METANS, "name")) {
            let val = node_text(node);
            if !val.is_empty() {
                user_defined.insert(name.to_ascii_lowercase(), val);
            }
        }
    }
    let opfmeta = user_defined
        .get("opf.metadata")
        .is_some_and(|v| v.eq_ignore_ascii_case("true"));

    let mut meta = BookMetadata::default();
    if let Some(t) = find(DCNS, "title") {
        meta.title = t;
    }
    let raw_authors = if opfmeta {
        user_defined
            .get("opf.authors")
            .cloned()
            .or_else(|| find(METANS, "initial-creator"))
            .or_else(|| find(DCNS, "creator"))
    } else {
        find(METANS, "initial-creator").or_else(|| find(DCNS, "creator"))
    };
    if let Some(a) = raw_authors {
        let list = crate::edit::split_authors_with_tweak(&a);
        if !list.is_empty() {
            meta.authors = list;
        }
    }
    if let Some(id) = find(DCNS, "identifier") {
        crate::metadata::identifier(&mut meta.identifiers, None, &id);
    }
    if let Some(d) = doc
        .descendants()
        .find(|n| n.tag_name().namespace() == Some(DCNS) && n.tag_name().name() == "description")
        .map(node_text)
        .filter(|s| !s.is_empty())
    {
        meta.comments = Some(d);
    }
    let mut tags = Vec::new();
    for node in doc.descendants().filter(|n| {
        (n.tag_name().namespace() == Some(METANS)
            && matches!(n.tag_name().name(), "keyword" | "keywords"))
            || (n.tag_name().namespace() == Some(DCNS) && n.tag_name().name() == "subject")
    }) {
        let text = node_text(node);
        for part in text.split([',', ';']) {
            let t = normalize_ws(part);
            if !t.is_empty() && !tags.contains(&t) {
                tags.push(t);
            }
        }
    }
    meta.tags = tags;
    if let Some(code) = find(DCNS, "language")
        .and_then(|lang| crate::languages::canonical(&lang))
        .filter(|&c| c != "und")
    {
        meta.languages = vec![code.to_owned()];
    }
    if opfmeta {
        if let Some(v) = user_defined.get("opf.titlesort") {
            meta.title_sort = Some(v.clone());
        }
        if let Some(v) = user_defined.get("opf.authorsort") {
            meta.author_sort = Some(v.clone());
        }
        if let Some(v) = user_defined.get("opf.pubdate")
            && !is_undefined_pubdate(v)
        {
            meta.pubdate = Some(v.clone());
        }
        if let Some(v) = user_defined.get("opf.publisher") {
            meta.publisher = Some(v.clone());
        }
        if let Some(v) = user_defined.get("opf.series") {
            meta.series = Some(v.clone());
        }
        if let Some(v) = user_defined
            .get("opf.seriesindex")
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|v| v.is_finite())
        {
            meta.series_index = Some(v);
        }
        if let Some(v) = user_defined.get("opf.identifiers")
            && let Ok(map) = serde_json::from_str::<BTreeMap<String, String>>(v)
        {
            meta.identifiers = map
                .into_iter()
                .filter(|(k, v)| !k.trim().is_empty() && !v.trim().is_empty())
                .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
                .collect();
        }
        if let Some(v) = user_defined
            .get("opf.rating")
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|v| v.is_finite() && (0.0..=10.0).contains(v))
        {
            meta.rating = Some(v);
        }
        if let Some(code) = user_defined
            .get("opf.language")
            .and_then(|v| crate::languages::canonical(v))
            .filter(|&c| c != "und")
        {
            meta.languages = vec![code.to_owned()];
        }
        if !meta.identifiers.contains_key("isbn")
            && let Some(isbn) = user_defined
                .get("opf.isbn")
                .and_then(|raw| crate::metadata::normalize_isbn_value(raw))
        {
            meta.identifiers.insert("isbn".into(), isbn);
        }
    }
    let nocover = user_defined
        .get("opf.nocover")
        .is_some_and(|v| v.eq_ignore_ascii_case("true"));
    if !nocover {
        meta.cover = extract_cover(&mut zip);
    }
    Ok(meta)
}

fn serialize_node(
    node: roxmltree::Node<'_, '_>,
    skip: &dyn Fn(roxmltree::Node<'_, '_>) -> bool,
    in_scope: &BTreeMap<Option<String>, String>,
    out: &mut String,
) {
    if skip(node) {
        return;
    }
    match node.node_type() {
        roxmltree::NodeType::Element => {
            let tag = qualified_name(node);
            out.push('<');
            out.push_str(&tag);
            let mut next_scope = in_scope.clone();
            let mut seen_prefixes: BTreeSet<Option<&str>> = BTreeSet::new();
            for ns in node.namespaces() {
                let name = ns.name();
                if name == Some("xml") || !seen_prefixes.insert(name) {
                    continue;
                }
                let effective = node.lookup_namespace_uri(name).unwrap_or(ns.uri());
                if let Some(prefix) = name {
                    let key = Some(prefix.to_owned());
                    if next_scope.get(&key).map(String::as_str) != Some(effective) {
                        out.push_str(" xmlns:");
                        out.push_str(prefix);
                        out.push_str("=\"");
                        out.push_str(&esc(effective));
                        out.push('"');
                        next_scope.insert(key, effective.to_owned());
                    }
                }
            }
            if !tag.contains(':') {
                let elem_ns = node.tag_name().namespace();
                let current_default = next_scope.get(&None).map(String::as_str);
                if elem_ns != current_default {
                    let uri = elem_ns.unwrap_or("");
                    out.push_str(" xmlns=\"");
                    out.push_str(&esc(uri));
                    out.push('"');
                    if uri.is_empty() {
                        next_scope.remove(&None);
                    } else {
                        next_scope.insert(None, uri.to_owned());
                    }
                }
            }
            for attr in node.attributes() {
                let aname = qualified_attr(node, attr);
                out.push(' ');
                out.push_str(&aname);
                out.push_str("=\"");
                out.push_str(&esc(attr.value()));
                out.push('"');
            }
            if node.children().next().is_none() {
                out.push_str("/>");
            } else {
                out.push('>');
                for child in node.children() {
                    serialize_node(child, skip, &next_scope, out);
                }
                out.push_str("</");
                out.push_str(&tag);
                out.push('>');
            }
        }
        roxmltree::NodeType::Text => {
            if let Some(t) = node.text() {
                out.push_str(&esc(t));
            }
        }
        roxmltree::NodeType::Comment => {
            if let Some(c) = node.text() {
                out.push_str("<!--");
                out.push_str(c);
                out.push_str("-->");
            }
        }
        roxmltree::NodeType::PI => {
            if let Some(pi) = node.pi() {
                out.push_str("<?");
                out.push_str(pi.target);
                if let Some(val) = pi.value {
                    out.push(' ');
                    out.push_str(val);
                }
                out.push_str("?>");
            }
        }
        _ => {}
    }
}

fn prefix_for(ns: &str) -> Option<&'static str> {
    match ns {
        OFFICENS => Some("office"),
        METANS => Some("meta"),
        DCNS => Some("dc"),
        MANIFESTNS => Some("manifest"),
        _ => None,
    }
}

fn qualified_name(node: roxmltree::Node<'_, '_>) -> String {
    let local = node.tag_name().name();
    if let Some(ns) = node.tag_name().namespace()
        && let Some(p) = node.lookup_prefix(ns).or_else(|| prefix_for(ns))
        && !p.is_empty()
    {
        return format!("{p}:{local}");
    }
    local.to_owned()
}

fn qualified_attr(node: roxmltree::Node<'_, '_>, attr: roxmltree::Attribute<'_, '_>) -> String {
    let local = attr.name();
    if let Some(ns) = attr.namespace()
        && let Some(p) = node.lookup_prefix(ns).or_else(|| prefix_for(ns))
        && !p.is_empty()
    {
        return format!("{p}:{local}");
    }
    local.to_owned()
}

fn read_identifiers_from_doc(doc: &roxmltree::Document<'_>) -> BTreeMap<String, String> {
    let mut identifiers = BTreeMap::new();
    if let Some(id) = doc
        .descendants()
        .find(|n| n.tag_name().namespace() == Some(DCNS) && n.tag_name().name() == "identifier")
        .map(|n| normalize_ws(&node_text(n)))
        .filter(|s| !s.is_empty())
    {
        crate::metadata::identifier(&mut identifiers, None, &id);
    }
    let mut user_defined: BTreeMap<String, String> = BTreeMap::new();
    for node in doc.descendants().filter(|n| {
        n.tag_name().namespace() == Some(METANS) && n.tag_name().name() == "user-defined"
    }) {
        if let Some(name) = node.attribute((METANS, "name")) {
            let val = node_text(node);
            if !val.is_empty() {
                user_defined.insert(name.to_ascii_lowercase(), val);
            }
        }
    }
    if user_defined
        .get("opf.metadata")
        .is_some_and(|v| v.eq_ignore_ascii_case("true"))
    {
        if let Some(v) = user_defined.get("opf.identifiers")
            && let Ok(map) = serde_json::from_str::<BTreeMap<String, String>>(v)
        {
            identifiers = map
                .into_iter()
                .filter(|(k, v)| !k.trim().is_empty() && !v.trim().is_empty())
                .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
                .collect();
        }
        if !identifiers.contains_key("isbn")
            && let Some(isbn) = user_defined
                .get("opf.isbn")
                .and_then(|raw| crate::metadata::normalize_isbn_value(raw))
        {
            identifiers.insert("isbn".into(), isbn);
        }
    }
    identifiers
}

fn update_meta_xml(
    raw: &str,
    fields: &BTreeMap<String, String>,
    merge_identifiers: bool,
) -> Result<Vec<u8>, String> {
    let doc = crate::metadata::parse_xml_dtd(raw).map_err(|e| e.to_string())?;
    let root = doc.root_element();
    let version_attr = root
        .attribute((OFFICENS, "version"))
        .map(|v| format!(r#" office:version="{}""#, esc(v)))
        .unwrap_or_default();
    let mut remove_tags: Vec<(&str, &str)> = Vec::new();
    let mut remove_um: Vec<&str> = Vec::new();
    let mut added = String::new();
    let mut sentinel = false;

    let mut add_um = |buf: &mut String, rm: &mut Vec<&str>, name: &str, val: &str, vtype: &str| {
        if !sentinel {
            sentinel = true;
            rm.push("opf.metadata");
            buf.push_str(r#"<meta:user-defined meta:name="opf.metadata" meta:value-type="boolean">true</meta:user-defined>"#);
        }
        buf.push_str(&format!(
            r#"<meta:user-defined meta:name="{}" meta:value-type="{vtype}">{}</meta:user-defined>"#,
            esc(name),
            esc(val)
        ));
    };

    if let Some(v) = fields.get("title") {
        remove_tags.push((DCNS, "title"));
        if !v.trim().is_empty() {
            added.push_str(&format!("<dc:title>{}</dc:title>", esc(v.trim())));
        }
    }
    if let Some(ts) = fields.get("title_sort") {
        remove_um.push("opf.titlesort");
        if !ts.trim().is_empty() {
            add_um(
                &mut added,
                &mut remove_um,
                "opf.titlesort",
                ts.trim(),
                "string",
            );
        }
    }
    if let Some(v) = fields.get("authors") {
        remove_tags.push((METANS, "initial-creator"));
        remove_tags.push((DCNS, "creator"));
        remove_um.push("opf.authors");
        let list = crate::edit::split_authors(v);
        if !list.is_empty() {
            let val = crate::edit::join_authors(&list);
            added.push_str(&format!(
                "<meta:initial-creator>{}</meta:initial-creator><dc:creator>{}</dc:creator>",
                esc(&val),
                esc(&val)
            ));
            add_um(&mut added, &mut remove_um, "opf.authors", &val, "string");
        }
    }
    if let Some(aus) = fields.get("author_sort") {
        remove_um.push("opf.authorsort");
        if !aus.trim().is_empty() {
            add_um(
                &mut added,
                &mut remove_um,
                "opf.authorsort",
                aus.trim(),
                "string",
            );
        }
    }
    if let Some(v) = fields.get("comments") {
        remove_tags.push((DCNS, "description"));
        if !v.trim().is_empty() {
            added.push_str(&format!("<dc:description>{}</dc:description>", esc(v)));
        }
    }
    if let Some(v) = fields.get("tags") {
        remove_tags.push((METANS, "keyword"));
        remove_tags.push((METANS, "keywords"));
        remove_tags.push((DCNS, "subject"));
        let joined = split_comma_tags(v).collect::<Vec<_>>().join(", ");
        if !joined.is_empty() {
            added.push_str(&format!("<meta:keyword>{}</meta:keyword>", esc(&joined)));
        }
    }
    if let Some(v) = fields.get("languages") {
        let lang = split_comma_tags(v).find_map(|raw| {
            let iso3 = crate::metadata::canonical_language_opt(raw)?;
            (iso3 != "und").then(|| {
                crate::languages::short_code(&iso3)
                    .unwrap_or(&iso3)
                    .to_owned()
            })
        });
        remove_tags.push((DCNS, "language"));
        remove_um.push("opf.language");
        if let Some(lang) = lang {
            added.push_str(&format!("<dc:language>{}</dc:language>", esc(&lang)));
        }
    }
    if let Some(v) = fields.get("pubdate") {
        remove_um.push("opf.pubdate");
        let trimmed = v.trim();
        if !trimmed.is_empty() && !is_undefined_pubdate(trimmed) {
            let day = trimmed
                .split('T')
                .next()
                .unwrap_or(trimmed)
                .split(' ')
                .next()
                .unwrap_or(trimmed);
            add_um(&mut added, &mut remove_um, "opf.pubdate", day, "date");
        }
    }
    if let Some(v) = fields.get("publisher") {
        remove_um.push("opf.publisher");
        if !v.trim().is_empty() {
            add_um(
                &mut added,
                &mut remove_um,
                "opf.publisher",
                v.trim(),
                "string",
            );
        }
    }
    if let Some(v) = fields.get("series") {
        remove_um.push("opf.series");
        remove_um.push("opf.seriesindex");
        if !v.trim().is_empty() {
            add_um(&mut added, &mut remove_um, "opf.series", v.trim(), "string");
            let existing_idx = doc
                .descendants()
                .find(|n| {
                    n.tag_name().namespace() == Some(METANS)
                        && n.tag_name().name() == "user-defined"
                        && n.attribute((METANS, "name"))
                            .is_some_and(|name| name.eq_ignore_ascii_case("opf.seriesindex"))
                })
                .map(node_text)
                .filter(|s| !s.is_empty());
            let idx = fields
                .get("series_index")
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .or(existing_idx.as_deref())
                .unwrap_or("1.0");
            add_um(&mut added, &mut remove_um, "opf.seriesindex", idx, "string");
        }
    } else if let Some(idx) = fields.get("series_index") {
        remove_um.push("opf.seriesindex");
        if !idx.trim().is_empty() {
            add_um(
                &mut added,
                &mut remove_um,
                "opf.seriesindex",
                idx.trim(),
                "string",
            );
        }
    }
    if let Some(v) = fields.get("identifiers") {
        remove_tags.push((DCNS, "identifier"));
        remove_um.push("opf.identifiers");
        remove_um.push("opf.isbn");
        let mut map = if merge_identifiers {
            read_identifiers_from_doc(&doc)
        } else {
            BTreeMap::new()
        };
        for (k, val) in crate::edit::split_identifier_pairs(v)? {
            if !k.is_empty() && !val.is_empty() {
                map.insert(k, val);
            }
        }
        if !map.is_empty() {
            let encoded = serde_json::to_string(&map).map_err(|e| e.to_string())?;
            add_um(
                &mut added,
                &mut remove_um,
                "opf.identifiers",
                &encoded,
                "string",
            );
        }
    }
    if let Some(v) = fields.get("rating") {
        remove_um.push("opf.rating");
        if let Ok(r) = v.trim().parse::<f64>()
            && r.is_finite()
            && r > 0.0
            && r <= 10.0
        {
            let formatted = if (r.fract()).abs() < 1e-9 {
                format!("{}", r as i64)
            } else {
                format!("{r:.1}")
            };
            add_um(
                &mut added,
                &mut remove_um,
                "opf.rating",
                &formatted,
                "string",
            );
        }
    }

    let mut inner = String::new();
    let skip = |n: roxmltree::Node<'_, '_>| -> bool {
        if !n.is_element() {
            return false;
        }
        let ns = n.tag_name().namespace().unwrap_or_default();
        let name = n.tag_name().name();
        if remove_tags
            .iter()
            .any(|&(rns, rname)| ns == rns && name == rname)
        {
            return true;
        }
        if ns == METANS && name == "user-defined" {
            let uname = n
                .attribute((METANS, "name"))
                .unwrap_or_default()
                .to_ascii_lowercase();
            if remove_um.iter().any(|&u| u == uname) {
                return true;
            }
        }
        false
    };
    let meta_el = doc
        .descendants()
        .find(|n| n.tag_name().namespace() == Some(OFFICENS) && n.tag_name().name() == "meta");
    // Preserve namespace declarations from root and <office:meta> (e.g. xmlns:xlink, xmlns:ooo).
    let mut ns_map: BTreeMap<String, String> = BTreeMap::new();
    ns_map.insert("office".into(), OFFICENS.into());
    ns_map.insert("meta".into(), METANS.into());
    ns_map.insert("dc".into(), DCNS.into());
    for node in std::iter::once(doc.root_element()).chain(meta_el) {
        for ns in node.namespaces() {
            if let Some(prefix) = ns.name()
                && prefix != "xml"
            {
                let uri = node.lookup_namespace_uri(Some(prefix)).unwrap_or(ns.uri());
                ns_map
                    .entry(prefix.to_owned())
                    .or_insert_with(|| uri.to_owned());
            }
        }
    }
    let root_scope: BTreeMap<Option<String>, String> = ns_map
        .iter()
        .map(|(k, v)| (Some(k.clone()), v.clone()))
        .collect();
    if let Some(meta_el) = meta_el {
        for child in meta_el.children() {
            serialize_node(child, &skip, &root_scope, &mut inner);
        }
    }
    let ns_decls: String = ns_map
        .iter()
        .map(|(k, v)| format!(" xmlns:{k}=\"{}\"", esc(v)))
        .collect();
    let out = format!(
        r#"<?xml version="1.0" encoding="utf-8"?><office:document-meta{ns_decls}{version_attr}><office:meta>{inner}{added}</office:meta></office:document-meta>"#,
    );
    roxmltree::Document::parse(&out)
        .map_err(|e| format!("Refusing to write malformed ODT meta.xml: {e}"))?;
    Ok(out.into_bytes())
}

fn ensure_manifest_has_meta(raw: &[u8]) -> Result<(Option<Vec<u8>>, Option<String>), String> {
    let (text, encoding) = crate::metadata::decode_xml(raw, "META-INF/manifest.xml")?;
    let doc = crate::metadata::parse_xml_dtd(&text)
        .map_err(|e| format!("Invalid ODT META-INF/manifest.xml: {e}"))?;
    let root = doc.root_element();
    let version = root
        .attribute((MANIFESTNS, "version"))
        .or_else(|| root.attribute("version"))
        .map(str::to_owned);
    let has_meta = doc.descendants().any(|n| {
        n.tag_name().namespace() == Some(MANIFESTNS)
            && n.tag_name().name() == "file-entry"
            && n.attribute((MANIFESTNS, "full-path"))
                .or_else(|| n.attribute("full-path"))
                == Some("meta.xml")
    });
    if has_meta {
        return Ok((None, version));
    }
    let entry = match root.lookup_prefix(MANIFESTNS).filter(|p| !p.is_empty()) {
        Some(p)
            if root.lookup_namespace_uri(None) == Some(MANIFESTNS)
                && !text[root.range()].starts_with(&format!("<{p}:")) =>
        {
            format!(r#"<file-entry {p}:full-path="meta.xml" {p}:media-type="text/xml"/>"#)
        }
        Some(p) => {
            format!(r#"<{p}:file-entry {p}:full-path="meta.xml" {p}:media-type="text/xml"/>"#)
        }
        None => {
            let p = ["manifest", "m", "mf"]
                .into_iter()
                .find(|cand| root.lookup_namespace_uri(Some(cand)).is_none())
                .unwrap_or("manifest");
            if root.lookup_namespace_uri(None) == Some(MANIFESTNS) {
                format!(
                    r#"<file-entry xmlns:{p}="{MANIFESTNS}" {p}:full-path="meta.xml" {p}:media-type="text/xml"/>"#
                )
            } else {
                format!(
                    r#"<{p}:file-entry xmlns:{p}="{MANIFESTNS}" {p}:full-path="meta.xml" {p}:media-type="text/xml"/>"#
                )
            }
        }
    };
    if let Some((range, expanded)) = crate::metadata::expand_self_closing(&text, root, &entry) {
        let mut updated = text.clone();
        updated.replace_range(range, &expanded);
        return Ok((Some(encoding.encode(&updated)), version));
    }
    let root_raw = &text[root.range()];
    if let Some(rel_idx) = root_raw.rfind("</") {
        let idx = root.range().start + rel_idx;
        let mut updated = String::with_capacity(text.len() + entry.len());
        updated.push_str(&text[..idx]);
        updated.push_str(&entry);
        updated.push_str(&text[idx..]);
        return Ok((Some(encoding.encode(&updated)), version));
    }
    Ok((None, version))
}

pub(crate) fn edit(path: &Path, fields: &BTreeMap<String, String>) -> Result<(), String> {
    edit_with_options(path, fields, false)
}

pub(crate) fn edit_with_options(
    path: &Path,
    fields: &BTreeMap<String, String>,
    merge_identifiers: bool,
) -> Result<(), String> {
    if let Some(k) = fields.keys().find(|k| !FIELDS.contains(&k.as_str())) {
        return Err(format!("ODT cannot write {k}"));
    }
    if fields.is_empty() {
        return Ok(());
    }
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut zip = ZipArchive::new(file).map_err(|e| e.to_string())?;
    let mut manifest_replacement = None;
    let raw_meta = if zip.index_for_name("meta.xml").is_some() {
        let bytes = crate::metadata::entry(&mut zip, "meta.xml", 16 * 1024 * 1024)?;
        crate::decode_xml_text(&bytes, "meta.xml")?
    } else {
        let mut version = None;
        if zip.index_for_name("META-INF/manifest.xml").is_some() {
            let m = crate::metadata::entry(&mut zip, "META-INF/manifest.xml", 16 * 1024 * 1024)?;
            let (updated, ver) = ensure_manifest_has_meta(&m)?;
            manifest_replacement = updated;
            version = ver;
        }
        empty_meta(version.as_deref())
    };
    let updated_meta = update_meta_xml(&raw_meta, fields, merge_identifiers)?;

    save_edited(path, move |out_file| {
        let mut writer = ZipWriter::new(out_file);
        writer
            .set_raw_comment(zip.comment().to_vec().into_boxed_slice())
            .map_err(|e| e.to_string())?;
        let mut wrote_meta = false;
        for i in 0..zip.len() {
            let item = zip.by_index(i).map_err(|e| e.to_string())?;
            let name = item.name().map_err(|e| e.to_string())?.into_owned();
            if name == "meta.xml" {
                wrote_meta = true;
                writer
                    .start_file("meta.xml", item.options())
                    .map_err(|e| e.to_string())?;
                writer.write_all(&updated_meta).map_err(|e| e.to_string())?;
                continue;
            }
            if name == "META-INF/manifest.xml"
                && let Some(new_manifest) = &manifest_replacement
            {
                writer
                    .start_file("META-INF/manifest.xml", item.options())
                    .map_err(|e| e.to_string())?;
                writer.write_all(new_manifest).map_err(|e| e.to_string())?;
                continue;
            }
            writer.raw_copy_file(item).map_err(|e| e.to_string())?;
        }
        if !wrote_meta {
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            writer
                .start_file("meta.xml", opts)
                .map_err(|e| e.to_string())?;
            writer.write_all(&updated_meta).map_err(|e| e.to_string())?;
        }
        writer.finish().map_err(|e| e.to_string())?;
        drop(zip);
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn series_rename_preserves_seriesindex_with_preceding_xml_comment() {
        let raw = format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
            <office:document-meta xmlns:office="{OFFICENS}" xmlns:meta="{METANS}" xmlns:dc="{DCNS}" office:version="1.3">
                <office:meta>
                    <meta:user-defined meta:name="opf.metadata" meta:value-type="boolean">true</meta:user-defined>
                    <meta:user-defined meta:name="opf.series" meta:value-type="string">Old Series</meta:user-defined>
                    <meta:user-defined meta:name="opf.seriesindex" meta:value-type="string"><!-- kept --> 4.5 </meta:user-defined>
                </office:meta>
            </office:document-meta>"#
        );

        let updated = update_meta_xml(
            &raw,
            &BTreeMap::from([("series".into(), "Renamed Series".into())]),
            false,
        )
        .unwrap();
        let text = String::from_utf8(updated).unwrap();
        let doc = crate::metadata::parse_xml_dtd(&text).unwrap();
        let idx = doc
            .descendants()
            .find(|n| {
                n.tag_name().namespace() == Some(METANS)
                    && n.tag_name().name() == "user-defined"
                    && n.attribute((METANS, "name")) == Some("opf.seriesindex")
            })
            .map(node_text);
        assert_eq!(idx.as_deref(), Some("4.5"));
    }

    #[test]
    fn odt_filters_undefined_pubdate_sentinels_on_read_and_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sentinel.odt");
        let meta_xml = format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
            <office:document-meta xmlns:office="{OFFICENS}" xmlns:meta="{METANS}" xmlns:dc="{DCNS}" office:version="1.3">
                <office:meta>
                    <dc:title>Book</dc:title>
                    <meta:user-defined meta:name="opf.metadata" meta:value-type="boolean">true</meta:user-defined>
                    <meta:user-defined meta:name="opf.pubdate" meta:value-type="date">0101-01-01</meta:user-defined>
                </office:meta>
            </office:document-meta>"#
        );
        {
            let mut z = ZipWriter::new(File::create(&path).unwrap());
            z.start_file("meta.xml", SimpleFileOptions::default())
                .unwrap();
            z.write_all(meta_xml.as_bytes()).unwrap();
            z.finish().unwrap();
        }
        assert_eq!(read(&path).unwrap().pubdate, None);

        // Set a real date, then write an undefined sentinel <= 0101 and confirm it clears opf.pubdate.
        edit(
            &path,
            &BTreeMap::from([("pubdate".into(), "0102-01-01T00:00:00Z".into())]),
        )
        .unwrap();
        assert_eq!(read(&path).unwrap().pubdate.as_deref(), Some("0102-01-01"));

        for undef in [
            "0101-01-01T00:00:00Z",
            "0100-12-31T23:00:00+00:00",
            "0001-01-01",
            "0000-01-01",
        ] {
            edit(&path, &BTreeMap::from([("pubdate".into(), undef.into())])).unwrap();
            assert_eq!(
                read(&path).unwrap().pubdate,
                None,
                "sentinel {undef} must be cleared"
            );
        }
    }

    #[test]
    fn odt_honors_opf_nocover_and_splits_authors_with_tweak() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nocover.odt");
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(4, 4, image::Rgb([1, 2, 3])))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let meta_xml = format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
            <office:document-meta xmlns:office="{OFFICENS}" xmlns:meta="{METANS}" xmlns:dc="{DCNS}">
                <office:meta>
                    <dc:title>No Cover</dc:title>
                    <dc:creator>Alice and Bob with Carol</dc:creator>
                    <meta:user-defined meta:name="opf.nocover" meta:value-type="boolean">TRUE</meta:user-defined>
                </office:meta>
            </office:document-meta>"#
        );
        {
            let mut z = ZipWriter::new(File::create(&path).unwrap());
            let o = SimpleFileOptions::default();
            z.start_file("meta.xml", o).unwrap();
            z.write_all(meta_xml.as_bytes()).unwrap();
            z.start_file("Pictures/cover.png", o).unwrap();
            z.write_all(&png).unwrap();
            z.finish().unwrap();
        }
        let meta = read(&path).unwrap();
        assert_eq!(meta.cover, None);
        assert_eq!(meta.authors, vec!["Alice", "Bob", "Carol"]);
    }

    #[test]
    fn odt_preserves_absent_office_version_on_edit() {
        let raw = format!(
            r#"<?xml version="1.0" encoding="utf-8"?><office:document-meta xmlns:office="{OFFICENS}" xmlns:meta="{METANS}" xmlns:dc="{DCNS}"><office:meta><dc:title>Legacy 1.0</dc:title></office:meta></office:document-meta>"#
        );
        let updated = update_meta_xml(
            &raw,
            &BTreeMap::from([("title".into(), "Updated".into())]),
            false,
        )
        .unwrap();
        let text = String::from_utf8(updated).unwrap();
        assert!(
            !text.contains("office:version"),
            "unexpected office:version in {text}"
        );
        let doc = crate::metadata::parse_xml_dtd(&text).unwrap();
        assert_eq!(doc.root_element().attribute((OFFICENS, "version")), None);

        let lang_updated = update_meta_xml(
            &raw,
            &BTreeMap::from([("languages".into(), "und, fr".into())]),
            false,
        )
        .unwrap();
        let lang_text = String::from_utf8(lang_updated).unwrap();
        assert!(
            lang_text.contains("<dc:language>fr</dc:language>"),
            "expected fr language after skipping und: {lang_text}"
        );

        // Unrecognized first language token must not shadow a valid subsequent language.
        let garbage_lang = update_meta_xml(
            &raw,
            &BTreeMap::from([("languages".into(), "xx-garbage, fr".into())]),
            false,
        )
        .unwrap();
        let garbage_text = String::from_utf8(garbage_lang).unwrap();
        assert!(
            garbage_text.contains("<dc:language>fr</dc:language>"),
            "expected fr after skipping xx-garbage: {garbage_text}"
        );
    }

    #[test]
    fn odt_gates_and_validates_opf_isbn() {
        let dir = tempfile::tempdir().unwrap();
        let write_odt = |name: &str, body: &str| {
            let p = dir.path().join(name);
            let xml = format!(
                r#"<?xml version="1.0" encoding="utf-8"?><office:document-meta xmlns:office="{OFFICENS}" xmlns:meta="{METANS}" xmlns:dc="{DCNS}"><office:meta>{body}</office:meta></office:document-meta>"#
            );
            let mut z = ZipWriter::new(File::create(&p).unwrap());
            z.start_file("meta.xml", SimpleFileOptions::default())
                .unwrap();
            z.write_all(xml.as_bytes()).unwrap();
            z.finish().unwrap();
            p
        };

        // Without opf.metadata=true, opf.isbn must be ignored.
        let ungated = write_odt(
            "ungated.odt",
            r#"<meta:user-defined meta:name="opf.isbn" meta:value-type="string">978-0-306-40615-7</meta:user-defined>"#,
        );
        assert!(!read(&ungated).unwrap().identifiers.contains_key("isbn"));

        // With opf.metadata=true, valid hyphenated opf.isbn is normalized.
        let valid = write_odt(
            "valid.odt",
            r#"<meta:user-defined meta:name="opf.metadata" meta:value-type="boolean">true</meta:user-defined><meta:user-defined meta:name="opf.isbn" meta:value-type="string">urn:isbn:978-0-306-40615-7</meta:user-defined>"#,
        );
        assert_eq!(
            read(&valid)
                .unwrap()
                .identifiers
                .get("isbn")
                .map(String::as_str),
            Some("9780306406157")
        );

        // With opf.metadata=true, invalid opf.isbn is ignored.
        let invalid = write_odt(
            "invalid.odt",
            r#"<meta:user-defined meta:name="opf.metadata" meta:value-type="boolean">true</meta:user-defined><meta:user-defined meta:name="opf.isbn" meta:value-type="string">not-an-isbn</meta:user-defined>"#,
        );
        assert!(!read(&invalid).unwrap().identifiers.contains_key("isbn"));
    }

    #[test]
    fn odt_read_filters_unrecognized_languages_and_preserves_valid_dc_language() {
        let dir = tempfile::tempdir().unwrap();
        let write_odt = |name: &str, body: &str| {
            let p = dir.path().join(name);
            let xml = format!(
                r#"<?xml version="1.0" encoding="utf-8"?><office:document-meta xmlns:office="{OFFICENS}" xmlns:meta="{METANS}" xmlns:dc="{DCNS}"><office:meta>{body}</office:meta></office:document-meta>"#
            );
            let mut z = ZipWriter::new(File::create(&p).unwrap());
            z.start_file("meta.xml", SimpleFileOptions::default())
                .unwrap();
            z.write_all(xml.as_bytes()).unwrap();
            z.finish().unwrap();
            p
        };

        // Unrecognized dc:language alone yields [].
        let garbage = write_odt("garbage.odt", "<dc:language>xx-garbage</dc:language>");
        assert!(read(&garbage).unwrap().languages.is_empty());

        // Invalid opf.language must NOT overwrite valid dc:language.
        let invalid_opf = write_odt(
            "invalid_opf.odt",
            r#"<dc:language>fr</dc:language><meta:user-defined meta:name="opf.metadata" meta:value-type="boolean">true</meta:user-defined><meta:user-defined meta:name="opf.language" meta:value-type="string">xx-garbage</meta:user-defined>"#,
        );
        assert_eq!(read(&invalid_opf).unwrap().languages, vec!["fra"]);

        // "und" opf.language must also preserve valid dc:language.
        let und_opf = write_odt(
            "und_opf.odt",
            r#"<dc:language>fr</dc:language><meta:user-defined meta:name="opf.metadata" meta:value-type="boolean">true</meta:user-defined><meta:user-defined meta:name="opf.language" meta:value-type="string">und</meta:user-defined>"#,
        );
        assert_eq!(read(&und_opf).unwrap().languages, vec!["fra"]);

        // Valid opf.language overrides unrecognized dc:language.
        let valid_opf = write_odt(
            "valid_opf.odt",
            r#"<dc:language>xx-garbage</dc:language><meta:user-defined meta:name="opf.metadata" meta:value-type="boolean">true</meta:user-defined><meta:user-defined meta:name="opf.language" meta:value-type="string">de</meta:user-defined>"#,
        );
        assert_eq!(read(&valid_opf).unwrap().languages, vec!["deu"]);
    }
}
