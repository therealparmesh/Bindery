//! Read EPUB 2/3 container and package metadata without expanding the book to disk.
use percent_encoding::percent_decode_str;
use roxmltree::{Document, Node};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read},
    path::Path,
};
use zip::ZipArchive;

#[derive(Clone, Debug, Default)]
pub struct BookMetadata {
    pub title: String,
    pub authors: Vec<String>,
    pub author_sort: Option<String>,
    pub title_sort: Option<String>,
    /// Calibre’s embedded 0–10 rating.
    pub rating: Option<f64>,
    pub tags: Vec<String>,
    pub languages: Vec<String>,
    pub publisher: Option<String>,
    pub comments: Option<String>,
    pub pubdate: Option<String>,
    pub series: Option<String>,
    pub series_index: Option<f64>,
    pub identifiers: BTreeMap<String, String>,
    /// Original encoded image. The catalogue can transcode it to its cover.jpg.
    pub cover: Option<Vec<u8>>,
}

pub(crate) const DC: &str = "http://purl.org/dc/elements/1.1/";
pub(crate) const OPF: &str = "http://www.idpf.org/2007/opf";
const OPF12: &str = "http://openebook.org/namespaces/oeb-package/1.0/";
const XML_LIMIT: u64 = 16 * 1024 * 1024;

pub(crate) fn entry(z: &mut ZipArchive<File>, name: &str, limit: u64) -> Result<Vec<u8>, String> {
    let file = z.by_name(name).map_err(|e| format!("{name}: {e}"))?;
    if file.size() > limit {
        return Err(format!("Book resource exceeds the size limit: {name}"));
    }
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err(format!("Book resource exceeds the size limit: {name}"));
    }
    Ok(bytes)
}

#[derive(Clone, Copy)]
pub(crate) struct XmlEncoding {
    codec: &'static encoding_rs::Encoding,
    bom: usize,
}

impl XmlEncoding {
    pub(crate) fn name(&self) -> &'static str {
        self.codec.name()
    }

    pub(crate) fn encode(&self, text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        if self.codec == encoding_rs::UTF_16LE || self.codec == encoding_rs::UTF_16BE {
            let little = self.codec == encoding_rs::UTF_16LE;
            for unit in (self.bom != 0)
                .then_some(0xfeff)
                .into_iter()
                .chain(text.encode_utf16())
            {
                out.extend(if little {
                    unit.to_le_bytes()
                } else {
                    unit.to_be_bytes()
                });
            }
        } else {
            if self.bom != 0 {
                out.extend([0xef, 0xbb, 0xbf]);
            }
            out.extend_from_slice(&self.codec.encode(text).0);
        }
        out
    }
}

pub(crate) fn xml_source(
    z: &mut ZipArchive<File>,
    name: &str,
) -> Result<(String, XmlEncoding), String> {
    let bytes = entry(z, name, XML_LIMIT)?;
    decode_xml(&bytes, name)
}

pub(crate) fn decode_xml(bytes: &[u8], name: &str) -> Result<(String, XmlEncoding), String> {
    let (codec, bom) = match encoding_rs::Encoding::for_bom(bytes) {
        Some(pair) => pair,
        None if bytes.starts_with(&[b'<', 0]) => (encoding_rs::UTF_16LE, 0),
        None if bytes.starts_with(&[0, b'<']) => (encoding_rs::UTF_16BE, 0),
        None => {
            let mut codec = encoding_rs::UTF_8;
            if bytes.starts_with(b"<?xml")
                && bytes
                    .get(5)
                    .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
                && let Some(end) = bytes.windows(2).position(|p| p == b"?>")
            {
                let header = std::str::from_utf8(&bytes[..end]).map_err(|e| e.to_string())?;
                if let Some((_, rest)) = header.split_once("encoding") {
                    let value = rest
                        .trim_start()
                        .strip_prefix('=')
                        .ok_or("Invalid XML encoding declaration")?
                        .trim_start();
                    let quote = value
                        .chars()
                        .next()
                        .filter(|c| *c == '\'' || *c == '"')
                        .ok_or("Invalid XML encoding quotes")?;
                    let label = value[1..].split(quote).next().unwrap_or("");
                    codec = encoding_rs::Encoding::for_label(label.as_bytes())
                        .ok_or_else(|| format!("Unsupported XML encoding: {label}"))?;
                }
            }
            (codec, 0)
        }
    };
    let (text, malformed) = codec.decode_without_bom_handling(&bytes[bom..]);
    if malformed {
        return Err(format!("Invalid {} text in {name}", codec.name()));
    }
    Ok((text.into_owned(), XmlEncoding { codec, bom }))
}

pub(crate) fn xml(z: &mut ZipArchive<File>, name: &str) -> Result<String, String> {
    Ok(xml_source(z, name)?.0)
}

/// Resolve a local package reference relative to its containing file in the ZIP namespace.
pub fn resolve(base: &str, href: &str) -> Option<String> {
    let path = percent_decode_str(href.split(['#', '?']).next()?)
        .decode_utf8()
        .ok()?;
    if path.is_empty() || path.starts_with('/') || path.contains([':', '\\', '\0']) {
        return None;
    }
    let mut parts: Vec<_> = base.split('/').collect();
    parts.pop();
    for item in path.split('/') {
        match item {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(item),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

pub(crate) fn attr<'a>(n: Node<'a, 'a>, name: &str) -> Option<&'a str> {
    n.attribute((OPF, name))
        .or_else(|| n.attribute((OPF12, name)))
        .or_else(|| n.attribute(name))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub(crate) fn node_text(node: Node<'_, '_>) -> String {
    node.descendants()
        .filter(Node::is_text)
        .filter_map(|n| n.text())
        .collect::<String>()
        .trim()
        .to_owned()
}

pub(crate) fn metadata_root<'a>(doc: &'a Document<'a>) -> Option<Node<'a, 'a>> {
    let root = doc.root_element();
    root.children()
        .find(|n| n.tag_name().name() == "metadata")
        .or_else(|| {
            root.children()
                .find(|n| n.tag_name().name() == "dc-metadata")
        })
        .or_else(|| (root.tag_name().name() == "metadata").then_some(root))
}

pub(crate) fn refined<'a>(
    metadata: Node<'a, 'a>,
    target: Node<'a, 'a>,
    property: &str,
) -> Option<String> {
    let id = target.attribute("id")?;
    metadata
        .children()
        .find(|n| {
            n.attribute("property") == Some(property)
                && n.attribute("refines").and_then(|v| v.strip_prefix('#')) == Some(id)
        })
        .map(node_text)
        .filter(|s| !s.is_empty())
}

fn refinement_target<'a>(node: Node<'a, '_>) -> Option<&'a str> {
    if !node.has_tag_name((OPF, "meta")) {
        return None;
    }
    node.attribute("refines")?
        .strip_prefix('#')
        .filter(|id| !id.is_empty())
}

fn property_text<'a>(node: Node<'a, '_>, property: &str) -> Option<&'a str> {
    if node.attribute("property") != Some(property) {
        return None;
    }
    node.text().map(str::trim).filter(|s| !s.is_empty())
}

fn marc_role(refinement: Node<'_, '_>, role: &str, writing: bool) -> bool {
    if !property_text(refinement, "role").is_some_and(|value| value.eq_ignore_ascii_case(role)) {
        return false;
    }
    let Some((prefix, value)) = refinement
        .attribute("scheme")
        .and_then(|s| s.split_once(':'))
        .filter(|(p, v)| !p.is_empty() && !v.is_empty())
    else {
        return true;
    };
    // Like calibre, an unresolved scheme does not disqualify a role. Resolved
    // schemes must identify MARC relators, including explicitly declared aliases.
    const MARC: &str = "http://id.loc.gov/vocabulary/";
    static PREFIX: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(\S+):\s+(\S+)").expect("EPUB prefix declaration")
    });
    // set_authors restores the reserved MARC prefix before testing existing creators.
    if writing && prefix == "marc" {
        return value == "relators";
    }
    let package = refinement.document().root_element();
    let declared = package.attribute("prefix").and_then(|s| {
        PREFIX
            .captures_iter(s)
            .filter(|m| m.get(1).is_some_and(|k| k.as_str() == prefix))
            .filter_map(|m| m.get(2).map(|v| v.as_str()))
            .last()
    });
    let is_marc = match declared {
        Some(ns) => ns == MARC,
        None if prefix == "marc" => true,
        None if matches!(
            prefix,
            "dcterms" | "epubsc" | "media" | "onix" | "rendition" | "schema" | "xsd"
        ) =>
        {
            false
        }
        None => return true,
    };
    is_marc && value == "relators"
}

pub(crate) fn epub3_author_role(metadata: Node<'_, '_>, creator: Node<'_, '_>, role: &str) -> bool {
    creator.attribute("id").is_some_and(|id| {
        metadata
            .children()
            .any(|n| refinement_target(n) == Some(id) && marc_role(n, role, true))
    })
}

pub(crate) fn epub3_creator_has_role(metadata: Node<'_, '_>, creator: Node<'_, '_>) -> bool {
    creator.attribute("id").is_some_and(|id| {
        metadata
            .children()
            .any(|n| refinement_target(n) == Some(id) && property_text(n, "role").is_some())
    })
}

pub(crate) fn is_series_collection(metadata: Node<'_, '_>, n: Node<'_, '_>) -> bool {
    n.attribute("property") == Some("belongs-to-collection")
        && refined(metadata, n, "collection-type").is_none_or(|t| t.eq_ignore_ascii_case("series"))
}

/// Parse XML while allowing `<!DOCTYPE ...>` declarations.
pub fn parse_xml_dtd(src: &str) -> Result<Document<'_>, roxmltree::Error> {
    Document::parse_with_options(
        src,
        roxmltree::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        },
    )
}

/// Byte offset immediately after the `>` closing `n`'s opening tag.
pub(crate) fn opening_tag_end(src: &str, n: Node<'_, '_>) -> Option<usize> {
    let range = n.range();
    let after_attrs = n
        .attributes()
        .next_back()
        .map_or(range.start, |a| a.range().end);
    Some(after_attrs + src[after_attrs..range.end].find('>')? + 1)
}

/// Byte range of a non-self-closing element's inner content (between `>` and `</`).
pub(crate) fn element_inner_range(src: &str, n: Node<'_, '_>) -> Option<std::ops::Range<usize>> {
    let range = n.range();
    if src[range.clone()].ends_with("/>") {
        return None;
    }
    let content_start = opening_tag_end(src, n)?;
    let close_rel = src[content_start..range.end].rfind("</")?;
    Some(content_start..content_start + close_rel)
}

/// Replacement `(range, text)` to expand a self-closing `<tag .../>` element around `body`.
pub(crate) fn expand_self_closing(
    src: &str,
    n: Node<'_, '_>,
    body: &str,
) -> Option<(std::ops::Range<usize>, String)> {
    let range = n.range();
    let raw = &src[range.clone()];
    if !raw.ends_with("/>") {
        return None;
    }
    let tag_name = raw[1..]
        .split(|c: char| c.is_whitespace() || c == '/' || c == '>')
        .next()?;
    Some((range.end - 2..range.end, format!(">{body}</{tag_name}>")))
}

#[derive(Clone, Eq, Hash, PartialEq)]
struct Epub3AuthorRow {
    name: String,
    sort: Option<String>,
    sequence: i64,
}

fn collect_epub3_authors(metadata: Node<'_, '_>) -> Vec<Epub3AuthorRow> {
    let mut by_id = BTreeMap::<&str, Vec<Node>>::new();
    for n in metadata.children() {
        if let Some(id) = refinement_target(n) {
            by_id.entry(id).or_default().push(n);
        }
    }
    let mut authors = Vec::new();
    let mut unroled = Vec::new();
    let mut editors = Vec::new();
    let mut editor_positions = BTreeMap::new();
    let normalized = |v: &str| v.split_whitespace().collect::<Vec<_>>().join(" ");
    for n in metadata
        .children()
        .filter(|n| n.has_tag_name((DC, "creator")))
    {
        let raw_name = node_text(n);
        if raw_name.is_empty() {
            continue;
        }
        let name = raw_name.as_str();
        let props = n
            .attribute("id")
            .and_then(|id| by_id.get(id))
            .map(Vec::as_slice)
            .unwrap_or_default();
        let first = |p: &str| props.iter().find_map(|&m| property_text(m, p));
        let row = Epub3AuthorRow {
            name: normalized(name),
            sort: first("file-as")
                .or_else(|| n.attribute((OPF, "file-as")))
                .map(normalized)
                .filter(|s| !s.is_empty()),
            sequence: first("display-seq")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
        };
        if first("role").is_some() {
            if props.iter().any(|&m| marc_role(m, "aut", false)) {
                authors.push(row);
            } else if props.iter().any(|&m| marc_role(m, "edt", false)) {
                // calibre replaces a repeated editor by name, retaining the insertion order.
                if let Some(&index) = editor_positions.get(&row.name) {
                    editors[index] = row;
                } else {
                    editor_positions.insert(row.name.clone(), editors.len());
                    editors.push(row);
                }
            }
        } else if let Some(role) = n
            .attribute((OPF, "role"))
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if role.eq_ignore_ascii_case("aut") {
                authors.push(row);
            }
        } else {
            unroled.push(row);
        }
    }
    let mut chosen = if !authors.is_empty() {
        authors
    } else if !unroled.is_empty() {
        unroled
    } else {
        editors
    };
    let mut seen = std::collections::HashSet::new();
    chosen.retain(|v| seen.insert(v.clone()));
    chosen.sort_by_key(|v| v.sequence);
    chosen
}

pub(crate) fn epub3_existing_authors(metadata: Node<'_, '_>) -> Vec<String> {
    collect_epub3_authors(metadata)
        .into_iter()
        .map(|v| v.name)
        .collect()
}

fn epub3_authors(metadata: Node<'_, '_>, book: &mut BookMetadata) {
    let chosen = collect_epub3_authors(metadata);
    let sorts: Vec<_> = chosen
        .iter()
        .filter_map(|v| v.sort.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if !sorts.is_empty() {
        book.author_sort = Some(sorts.join(" & "));
    }
    book.authors = chosen.into_iter().map(|v| v.name).collect();
    if book.authors.is_empty() {
        book.authors.push("Unknown".into());
    }
}

pub(crate) fn parse_bare_identifier(val: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = val.split_once(':')?;
    if scheme.is_empty()
        || rest.is_empty()
        || rest.starts_with("//")
        || matches!(scheme, "http" | "https" | "ftp" | "mailto" | "file")
        || !scheme
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
    {
        return None;
    }
    Some((scheme, rest))
}

pub(crate) fn identifier(result: &mut BTreeMap<String, String>, scheme: Option<&str>, val: &str) {
    let urn = val
        .get(..4)
        .filter(|s| s.eq_ignore_ascii_case("urn:"))
        .and_then(|_| val[4..].split_once(':'));
    let (key, v) = urn
        .or_else(|| scheme.filter(|s| !s.is_empty()).map(|s| (s, val)))
        .or_else(|| parse_bare_identifier(val))
        .unwrap_or(("uri", val));
    if !key.is_empty()
        && !v.is_empty()
        && !matches!(key.to_ascii_lowercase().as_str(), "uuid" | "calibre")
    {
        result
            .entry(key.to_ascii_lowercase())
            .or_insert_with(|| v.to_owned());
    }
}

pub(crate) fn canonical_language_opt(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(canonical) = crate::languages::canonical(trimmed) {
        return Some(canonical.to_owned());
    }
    let primary = trimmed
        .split(['-', '_', '@'])
        .next()?
        .trim()
        .to_ascii_lowercase();
    isolang::Language::from_639_1(&primary)
        .or_else(|| isolang::Language::from_639_3(&primary))
        .or_else(|| isolang::Language::from_name_lowercase(&trimmed.to_ascii_lowercase()))
        .or_else(|| isolang::Language::from_name_lowercase(&primary))
        .map(|l| l.to_639_3().to_owned())
}

pub(crate) fn language(code: &str) -> String {
    let trimmed = code.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    canonical_language_opt(trimmed).unwrap_or_else(|| trimmed.to_owned())
}

pub(crate) fn bcp47_or_short(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    crate::languages::bcp47(trimmed).unwrap_or_else(|| trimmed.to_owned())
}

/// Read an OPF metadata element without opening external cover resources.
pub fn opf_metadata(node: Node<'_, '_>) -> BookMetadata {
    let epub3 = node
        .document()
        .root_element()
        .attribute("version")
        .and_then(|v| v.split('.').next()?.trim().parse::<i32>().ok())
        .is_some_and(|major| major >= 3);
    let mut m = BookMetadata::default();
    let mut best_title_rank: Option<u8> = None;
    let mut explicit_title_sort = false;
    let mut has_pub_date = false;
    for n in node.descendants().filter(|n| {
        n.is_element()
            && (n.parent() == Some(node)
                || n.parent()
                    .is_some_and(|p| matches!(p.tag_name().name(), "dc-metadata" | "x-metadata")))
    }) {
        let val = node_text(n);
        if n.tag_name().namespace() == Some(DC) && !val.is_empty() {
            match n.tag_name().name().to_ascii_lowercase().as_str() {
                "title" => {
                    let rank = if epub3 {
                        match refined(node, n, "title-type") {
                            Some(t) if t.eq_ignore_ascii_case("main") => 2,
                            None => 1,
                            Some(_) => 0,
                        }
                    } else {
                        0
                    };
                    if best_title_rank.is_none_or(|best| rank > best) {
                        best_title_rank = Some(rank);
                        m.title = val;
                        if !explicit_title_sort {
                            m.title_sort = attr(n, "file-as")
                                .map(str::to_owned)
                                .or_else(|| refined(node, n, "file-as"));
                        }
                    }
                }
                "creator"
                    if !epub3
                        && attr(n, "role").is_none_or(|r| r.eq_ignore_ascii_case("aut"))
                        && refined(node, n, "role")
                            .is_none_or(|r| r.eq_ignore_ascii_case("aut")) =>
                {
                    if m.author_sort.is_none() {
                        m.author_sort = attr(n, "file-as")
                            .map(str::to_owned)
                            .or_else(|| refined(node, n, "file-as"));
                    }
                    m.authors.push(val)
                }
                "subject" => m.tags.push(val),
                "language" => {
                    let norm = language(&val);
                    if !m.languages.iter().any(|l| l == &norm) {
                        m.languages.push(norm);
                    }
                }
                "publisher" if m.publisher.is_none() => m.publisher = Some(val),
                "description" if m.comments.is_none() => m.comments = Some(val),
                "date" => {
                    let is_pub =
                        attr(n, "event").is_none_or(|e| e.eq_ignore_ascii_case("publication"));
                    if (is_pub && !has_pub_date) || m.pubdate.is_none() {
                        m.pubdate = Some(val);
                        if is_pub {
                            has_pub_date = true;
                        }
                    }
                }
                "identifier" => identifier(&mut m.identifiers, attr(n, "scheme"), &val),
                _ => {}
            }
        } else if n.tag_name().name() == "meta" {
            let trimmed_content = || {
                n.attribute("content")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            };
            match n.attribute("name") {
                Some("calibre:rating") => {
                    m.rating = n
                        .attribute("content")
                        .and_then(|v| v.trim().parse::<f64>().ok())
                        .filter(|v| v.is_finite() && (0.0..=10.0).contains(v))
                }
                Some("calibre:title_sort") => {
                    if let Some(sort) = trimmed_content() {
                        m.title_sort = Some(sort);
                        explicit_title_sort = true;
                    }
                }
                Some("calibre:author_sort") => {
                    if let Some(sort) = trimmed_content() {
                        m.author_sort = Some(sort);
                    }
                }
                Some("calibre:series") => {
                    if let Some(series) = trimmed_content() {
                        m.series = Some(series);
                    }
                }
                Some("calibre:series_index") => {
                    m.series_index = n
                        .attribute("content")
                        .and_then(|i| i.trim().parse::<f64>().ok())
                        .filter(|v| v.is_finite())
                }
                _ if n.attribute("property") == Some("calibre:rating") => {
                    m.rating = val
                        .parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite() && (0.0..=10.0).contains(v))
                }
                _ if is_series_collection(node, n) && !val.is_empty() => {
                    if m.series.is_none() {
                        m.series = Some(val);
                    }
                    if m.series_index.is_none() {
                        m.series_index = refined(node, n, "group-position")
                            .and_then(|i| i.parse::<f64>().ok())
                            .filter(|v| v.is_finite());
                    }
                }
                _ => {}
            }
        }
    }
    if epub3 {
        epub3_authors(node, &mut m);
    }
    m
}

pub(crate) fn cover_resource(
    z: &mut ZipArchive<File>,
    doc: &Document<'_>,
    package: &str,
) -> Option<String> {
    find_cover_resource(doc, package, |path| entry(z, path, 64 * 1024 * 1024).ok())
}

fn find_cover_resource(
    doc: &Document<'_>,
    package: &str,
    mut load: impl FnMut(&str) -> Option<Vec<u8>>,
) -> Option<String> {
    let mut items = doc.descendants().filter(|n| n.tag_name().name() == "item");
    let cover_id = doc
        .descendants()
        .find(|n| n.attribute("name") == Some("cover"))
        .and_then(|n| n.attribute("content"));
    let item = items
        .clone()
        .find(|n| {
            n.attribute("properties")
                .unwrap_or("")
                .split_whitespace()
                .any(|p| p == "cover-image")
        })
        .or_else(|| items.find(|n| cover_id.is_some() && n.attribute("id") == cover_id))
        .or_else(|| {
            doc.descendants().find(|n| {
                n.tag_name().name() == "reference" && n.attribute("type") == Some("cover")
            })
        })?;
    let path = resolve(package, item.attribute("href")?)?;
    if item
        .attribute("media-type")
        .is_some_and(|m| m.starts_with("image/") && m != "image/svg+xml")
    {
        return Some(path);
    }
    let bytes = load(&path)?;
    if image::guess_format(&bytes).is_err() {
        let html = ebook_rs::decode_bytes_with_encoding(&bytes, None);
        if let Ok(document) = parse_xml_dtd(&html)
            && let Some(node) = document
                .descendants()
                .find(|n| matches!(n.tag_name().name(), "image" | "img"))
            && let Some(src) = node.attribute("src").or_else(|| {
                node.attributes()
                    .find(|a| a.name() == "href")
                    .map(|a| a.value())
            })
        {
            return resolve(&path, src);
        }
        if let Some(src) = html_cover_src(&html) {
            return resolve(&path, &src);
        }
        return None;
    }
    Some(path)
}

pub(crate) fn check_epub_content(path: &Path) -> Result<(), String> {
    if epub_has_encrypted_content(path)? {
        return Err("This EPUB has encrypted content and cannot be converted.".into());
    }
    Ok(())
}

/// Detect protected content without interpreting or changing the encrypted payloads.
pub fn epub_has_encrypted_content(path: &Path) -> Result<bool, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut z = ZipArchive::new(file).map_err(|e| e.to_string())?;
    if z.by_name("rights.xml").is_ok_and(|f| f.size() > 0) {
        let opf = package_path(&mut z)?;
        let package = xml(&mut z, &opf)?;
        let doc = parse_xml_dtd(&package).map_err(|e| e.to_string())?;
        for spine in doc
            .descendants()
            .filter(|n| n.tag_name().name() == "itemref")
        {
            let Some(item) = doc.descendants().find(|n| {
                n.tag_name().name() == "item" && n.attribute("id") == spine.attribute("idref")
            }) else {
                continue;
            };
            if !matches!(
                item.attribute("media-type"),
                Some("application/xhtml+xml" | "text/html")
            ) {
                continue;
            }
            if let Some(name) = item.attribute("href").and_then(|h| resolve(&opf, h)) {
                let mut prefix = Vec::new();
                z.by_name(&name)
                    .map_err(|e| e.to_string())?
                    .take(8192)
                    .read_to_end(&mut prefix)
                    .map_err(|e| e.to_string())?;
                let decoded = ebook_rs::decode_bytes_with_encoding(&prefix, None);
                let lower = decoded.to_ascii_lowercase();
                if !["<?xml", "<!doctype", "<html", "kobospan"]
                    .iter()
                    .any(|s| lower.contains(s))
                {
                    return Ok(true);
                }
            }
        }
    }
    if z.index_for_name("META-INF/encryption.xml").is_none() {
        return Ok(false);
    }
    let source = xml(&mut z, "META-INF/encryption.xml")?;
    let doc = parse_xml_dtd(&source).map_err(|e| e.to_string())?;
    for node in doc
        .descendants()
        .filter(|n| n.tag_name().name() == "EncryptedData")
    {
        let algorithm = node
            .descendants()
            .find(|n| n.tag_name().name() == "EncryptionMethod")
            .and_then(|n| n.attribute("Algorithm"));
        if !matches!(
            algorithm,
            Some("http://ns.adobe.com/pdf/enc#RC" | "http://www.idpf.org/2008/embedding")
        ) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Locate the EPUB package document, preferring the OPF rendition.
pub fn package_path(archive: &mut ZipArchive<File>) -> Result<String, String> {
    let container = xml(archive, "META-INF/container.xml")?;
    let root = parse_xml_dtd(&container).map_err(|e| e.to_string())?;
    let mut roots = root
        .descendants()
        .filter(|n| n.tag_name().name() == "rootfile");
    let path = roots
        .clone()
        .find(|n| n.attribute("media-type") == Some("application/oebps-package+xml"))
        .or_else(|| roots.next())
        .and_then(|n| n.attribute("full-path"))
        .and_then(|p| resolve("", p))
        .ok_or("Missing EPUB package path")?;
    Ok(path)
}

pub(crate) fn archive_package(
    z: &mut ZipArchive<File>,
    extz: bool,
    allow_nested_opf: bool,
) -> Result<String, String> {
    if !extz {
        return package_path(z);
    }
    let mut top = Vec::new();
    let mut nested = Vec::new();
    for i in 0..z.len() {
        let entry = z.by_index(i).map_err(|e| e.to_string())?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().map_err(|e| e.to_string())?;
        if name.to_ascii_lowercase().ends_with(".opf") {
            if !name.contains('/') {
                top.push(name.into_owned());
            } else if allow_nested_opf {
                nested.push(name.into_owned());
            }
        }
    }
    top.into_iter()
        .min()
        .or_else(|| nested.into_iter().min())
        .ok_or_else(|| "No OPF metadata in this book archive".to_owned())
}

pub(crate) fn extz_art(doc: &Document<'_>, package: &str) -> Option<String> {
    let nodes = doc.descendants();
    nodes
        .clone()
        .filter(|n| n.tag_name().name() == "meta" && n.attribute("name") == Some("cover"))
        .filter_map(|n| n.attribute("content"))
        .find(|n| {
            n.rsplit('.').next().is_some_and(|ext| {
                matches!(
                    ext.to_lowercase().as_str(),
                    "jpg" | "jpeg" | "png" | "gif" | "webp"
                )
            })
        })
        .or_else(|| {
            nodes
                .clone()
                .find(|n| n.tag_name().name() == "cover-relpath-from-base")
                .and_then(|n| n.text())
        })
        .and_then(|s| resolve(package, s))
}
fn epub(path: &Path) -> Result<BookMetadata, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut archive = ZipArchive::new(file).map_err(|e| e.to_string())?;
    let fmt = super::format(path)?;
    let extz = matches!(fmt.as_str(), "txtz" | "htmlz" | "oebzip");
    let path = archive_package(&mut archive, extz, fmt == "oebzip")?;
    let package = xml(&mut archive, &path)?;
    let doc = parse_xml_dtd(&package).map_err(|e| e.to_string())?;
    let node = metadata_root(&doc).ok_or("Missing EPUB metadata")?;
    let mut data = opf_metadata(node);
    data.cover = cover_resource(&mut archive, &doc, &path)
        .or_else(|| extz.then(|| extz_art(&doc, &path)).flatten())
        .and_then(|cover| entry(&mut archive, &cover, 64 * 1024 * 1024).ok());
    Ok(data)
}

fn html_languages(book: &ebook_rs::Book) -> Vec<String> {
    let Some(section) = book.sections().first() else {
        return vec![];
    };
    let dom = ebook_rs::EbookDomTree::parse(&section.raw_html);
    let mut nodes: Vec<_> = dom.root_nodes.iter().rev().collect();
    let mut declared = Vec::new();
    let mut root_language = None;
    while let Some(n) = nodes.pop() {
        let ebook_rs::DomNode::Element {
            tag_name,
            attributes,
            children,
        } = n
        else {
            continue;
        };
        let attr = |key: &str| {
            attributes
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v)
        };
        match tag_name.to_ascii_lowercase().as_str() {
            "html" => root_language = attr("lang").or_else(|| attr("xml:lang")),
            "meta" => {
                let is_language = ["name", "property", "http-equiv"]
                    .iter()
                    .filter_map(|key| attr(key))
                    .any(|key| {
                        matches!(
                            key.to_ascii_lowercase().as_str(),
                            "language" | "dc.language" | "dcterms.language" | "content-language"
                        )
                    });
                if is_language && let Some(content) = attr("content") {
                    for v in content
                        .split([',', ';'])
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                    {
                        let code = language(v);
                        if !declared.contains(&code) {
                            declared.push(code);
                        }
                    }
                }
            }
            "body" => continue,
            _ => {}
        }
        nodes.extend(children.iter().rev());
    }
    if declared.is_empty()
        && let Some(value) = root_language.filter(|v| !v.trim().is_empty())
    {
        declared.push(language(value.trim()));
    }
    declared
}

/// Read a bounded standalone OPF, respecting the XML encoding declaration and BOM.
pub fn read_opf_text(file: File) -> io::Result<String> {
    let mut bytes = Vec::new();
    file.take(XML_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > XML_LIMIT {
        return Err(io::Error::other("OPF is too large"));
    }
    crate::decode_xml_text(&bytes, "OPF").map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Read a standalone OPF, including metadata-only recovery files without a spine or manifest.
fn read_opf_metadata(path: &Path) -> Result<BookMetadata, String> {
    let source = File::open(path)
        .and_then(read_opf_text)
        .map_err(|e| e.to_string())?;
    let doc = parse_xml_dtd(&source).map_err(|e| e.to_string())?;
    let node = metadata_root(&doc)
        .or_else(|| {
            doc.descendants()
                .find(|n| n.tag_name().name() == "metadata")
        })
        .ok_or("Missing OPF metadata")?;
    let mut data = opf_metadata(node);
    let directory = crate::destination_parent(path)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let local = |name: &str| {
        let path = directory.join(name).canonicalize().ok()?;
        if !path.starts_with(&directory) || !path.is_file() {
            return None;
        }
        let mut bytes = Vec::new();
        const LIMIT: u64 = 64 * 1024 * 1024;
        let file = File::open(path).ok()?;
        if file.metadata().ok()?.len() > LIMIT {
            return None;
        }
        file.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
        (bytes.len() as u64 <= LIMIT).then_some(bytes)
    };
    data.cover = find_cover_resource(&doc, "metadata.opf", local).and_then(|name| local(&name));
    Ok(data)
}

pub fn read_metadata(path: &Path) -> Result<BookMetadata, String> {
    let ext = super::format(path)?;
    if ext == "pdf" {
        return crate::pdf_metadata::read(path);
    }
    if matches!(ext.as_str(), "fb2" | "fbz") {
        return crate::fb2_metadata::read(path);
    }
    if ext == "odt" {
        return crate::odt_metadata::read(path);
    }
    if ext == "rtf" {
        return crate::rtf_metadata::read(path);
    }
    if ext == "kfx-zip" {
        return crate::kfx_metadata::archive_metadata(path);
    }
    if ext == "kfx" {
        return crate::kfx_metadata::library_metadata(path);
    }
    if ext == "opf" {
        return read_opf_metadata(path);
    }
    if matches!(ext.as_str(), "epub" | "kepub") {
        return epub(path);
    }
    if matches!(ext.as_str(), "htmlz" | "txtz" | "oebzip")
        && let Ok(data) = epub(path)
    {
        return Ok(data);
    }
    if matches!(
        ext.as_str(),
        "mobi" | "azw" | "azw3" | "azw4" | "prc" | "pobi"
    ) {
        if let Ok(info) = super::kindle_metadata::read(path) {
            return Ok(info);
        }
        if ext == "azw4"
            && let Ok(info) = crate::pdf_metadata::read(path)
        {
            return Ok(info);
        }
    }
    if matches!(ext.as_str(), "docx" | "docm") {
        return super::docx_metadata::read(path);
    }
    let book = match crate::open_ebook_rs(path, &ext) {
        Ok(b) => b,
        Err(e) => {
            if ext == "pdb"
                && let Ok(m) = crate::pdb_metadata::read_header_title(path)
            {
                return Ok(m);
            }
            return Err(e);
        }
    };
    Ok(from_ebook_rs(&book, &ext))
}

pub(crate) fn from_ebook_rs(book: &ebook_rs::Book, ext: &str) -> BookMetadata {
    let source = book.metadata();
    let mut identifiers = BTreeMap::new();
    if let Some(id) = &source.identifier {
        identifier(&mut identifiers, None, id);
    }
    for id in &source.identifiers {
        identifier(&mut identifiers, None, id);
    }
    let languages = match ext {
        "htm" | "html" | "shtm" | "shtml" | "xhtm" | "xhtml" => html_languages(book),
        _ => {
            let mut langs = Vec::new();
            for code in &source.languages {
                let norm = language(code);
                if !norm.is_empty() && !langs.contains(&norm) {
                    langs.push(norm);
                }
            }
            langs
        }
    };
    let cover = book.cover_image().map(|(bytes, _)| bytes).or_else(|| {
        (ext == "cbz")
            .then(|| {
                let first = book.sections().first()?;
                let src = html_cover_src(&first.raw_html)?;
                book.get_resource_bytes(&src).ok().map(|(bytes, _)| bytes)
            })
            .flatten()
    });
    BookMetadata {
        title: source.title.clone(),
        authors: source.creators.clone(),
        tags: source.subjects.clone(),
        languages,
        publisher: source.publisher().map(str::to_owned),
        comments: source.description.clone(),
        pubdate: source.pub_date.clone(),
        series: source.series.clone(),
        series_index: source.series_index,
        identifiers,
        cover,
        ..Default::default()
    }
}

fn html_cover_src(html: &str) -> Option<String> {
    let dom = ebook_rs::EbookDomTree::parse(html);
    let mut stack: Vec<_> = dom.root_nodes.iter().rev().collect();
    while let Some(node) = stack.pop() {
        let ebook_rs::DomNode::Element {
            tag_name,
            attributes,
            children,
        } = node
        else {
            continue;
        };
        let local = tag_name.rsplit(':').next().unwrap_or(tag_name.as_str());
        if local.eq_ignore_ascii_case("img") || local.eq_ignore_ascii_case("image") {
            let attr = |key: &str| {
                attributes
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(key))
                    .map(|(_, v)| v.to_string())
            };
            if let Some(src) = attr("src")
                .or_else(|| attr("xlink:href"))
                .or_else(|| attr("href"))
            {
                return Some(ebook_rs::decode_html_entities(&src));
            }
        }
        stack.extend(children.iter().rev());
    }
    None
}

pub(crate) fn save_edited_with_meta(
    path: &Path,
    original: &std::fs::Metadata,
    freshness: Option<(bool, &str)>,
    write: impl FnOnce(&mut File) -> Result<(), String>,
) -> Result<(), String> {
    use std::io::Write;
    let mut stage = tempfile::NamedTempFile::new_in(crate::destination_parent(path))
        .map_err(|e| e.to_string())?;
    write(stage.as_file_mut())?;
    stage.as_file_mut().flush().map_err(|e| e.to_string())?;
    stage
        .as_file()
        .set_permissions(original.permissions())
        .map_err(|e| e.to_string())?;
    stage.as_file().sync_all().map_err(|e| e.to_string())?;
    if let Some((use_symlink_metadata, err_msg)) = freshness {
        let now = if use_symlink_metadata {
            std::fs::symlink_metadata(path)
        } else {
            std::fs::metadata(path)
        }
        .map_err(|e| e.to_string())?;
        if now.len() != original.len() || now.modified().ok() != original.modified().ok() {
            return Err(err_msg.into());
        }
    }
    stage.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) fn save_edited(
    path: &Path,
    write: impl FnOnce(&mut File) -> Result<(), String>,
) -> Result<(), String> {
    let original = std::fs::metadata(path).map_err(|e| e.to_string())?;
    save_edited_with_meta(path, &original, None, write)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn parse_opf_meta(xml: &str) -> BookMetadata {
        let doc = parse_xml_dtd(xml).unwrap();
        opf_metadata(metadata_root(&doc).unwrap())
    }

    #[test]
    fn decode_xml_requires_whitespace_after_xml_prefix() {
        let pi = br#"<?xml-stylesheet type="text/xsl" href="encoding.xsl"?><root>ok</root>"#;
        let (text, enc) = decode_xml(pi, "pi.xml").unwrap();
        assert_eq!(enc.name(), "UTF-8");
        assert!(text.contains("<root>ok</root>"));

        let mut latin1 = b"<?xml\tversion=\"1.0\" encoding=\"windows-1252\"?><r>".to_vec();
        latin1.push(0xe9);
        latin1.extend_from_slice(b"</r>");
        let (decoded, enc) = decode_xml(&latin1, "latin1.xml").unwrap();
        assert_eq!(enc.name(), "windows-1252");
        assert!(decoded.contains("<r>\u{e9}</r>"));
    }

    #[test]
    fn opf_metadata_ranks_epub3_titles_and_preserves_explicit_title_sort() {
        let meta = parse_opf_meta(
            r##"<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
                <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
                    <dc:title id="t1">The Subtitle</dc:title>
                    <meta refines="#t1" property="title-type">subtitle</meta>
                    <meta refines="#t1" property="file-as">Subtitle, The</meta>
                    <dc:title id="t2">Unrefined Title</dc:title>
                </metadata>
            </package>"##,
        );
        assert_eq!(meta.title, "Unrefined Title");
        assert_eq!(meta.title_sort, None);

        let meta_main_no_sort = parse_opf_meta(
            r##"<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
                <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
                    <dc:title id="t1">Subtitle</dc:title>
                    <meta refines="#t1" property="title-type">subtitle</meta>
                    <meta refines="#t1" property="file-as">Sub Sort</meta>
                    <dc:title id="t2">Unrefined</dc:title>
                    <meta refines="#t2" property="file-as">Unref Sort</meta>
                    <dc:title id="t3">The Main Title</dc:title>
                    <meta refines="#t3" property="title-type">main</meta>
                </metadata>
            </package>"##,
        );
        assert_eq!(meta_main_no_sort.title, "The Main Title");
        assert_eq!(meta_main_no_sort.title_sort, None);

        let meta_main_sort = parse_opf_meta(
            r##"<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
                <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
                    <dc:title id="t1">Subtitle</dc:title>
                    <meta refines="#t1" property="title-type">subtitle</meta>
                    <meta refines="#t1" property="file-as">Sub Sort</meta>
                    <dc:title id="t2">The Main Title</dc:title>
                    <meta refines="#t2" property="title-type">main</meta>
                    <meta refines="#t2" property="file-as">Main Title, The</meta>
                </metadata>
            </package>"##,
        );
        assert_eq!(meta_main_sort.title, "The Main Title");
        assert_eq!(
            meta_main_sort.title_sort.as_deref(),
            Some("Main Title, The")
        );

        let meta_before = parse_opf_meta(
            r##"<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
                <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
                    <meta name="calibre:title_sort" content="Explicit Sort"/>
                    <dc:title id="t1">Subtitle</dc:title>
                    <meta refines="#t1" property="title-type">subtitle</meta>
                    <dc:title id="t2">Main Title</dc:title>
                    <meta refines="#t2" property="title-type">main</meta>
                    <meta refines="#t2" property="file-as">Main Sort</meta>
                </metadata>
            </package>"##,
        );
        assert_eq!(meta_before.title, "Main Title");
        assert_eq!(meta_before.title_sort.as_deref(), Some("Explicit Sort"));

        let meta_after = parse_opf_meta(
            r##"<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
                <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
                    <dc:title id="t1">Main Title</dc:title>
                    <meta refines="#t1" property="title-type">main</meta>
                    <meta refines="#t1" property="file-as">Main Sort</meta>
                    <meta name="calibre:title_sort" content="Late Explicit"/>
                </metadata>
            </package>"##,
        );
        assert_eq!(meta_after.title, "Main Title");
        assert_eq!(meta_after.title_sort.as_deref(), Some("Late Explicit"));

        let meta_v2 = parse_opf_meta(
            r##"<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
                <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
                    <dc:title id="t1">First Title</dc:title>
                    <dc:title id="t2">Second Title</dc:title>
                    <meta refines="#t2" property="title-type">main</meta>
                </metadata>
            </package>"##,
        );
        assert_eq!(meta_v2.title, "First Title");
    }

    #[test]
    fn opf_metadata_trims_numbers_and_ignores_empty_calibre_file_as_and_refined_values() {
        let epub2 = parse_opf_meta(
            r##"<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
                <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
                    <meta name="calibre:title_sort" content="   "/>
                    <dc:title id="t1" opf:file-as="  Title, The  ">The Title</dc:title>
                    <dc:creator id="a1" opf:role="" opf:file-as="   ">Jane Doe</dc:creator>
                    <dc:creator opf:role="   ">Grace Hopper</dc:creator>
                    <dc:date opf:event="modification">2025-01-01</dc:date>
                    <dc:date opf:event="">2024-06-15</dc:date>
                    <meta refines="#a1" property="role">   </meta>
                    <meta refines="#a1" property="file-as">Doe, Jane</meta>
                    <meta name="calibre:author_sort" content=""/>
                    <meta name="calibre:rating" content=" 8.5 "/>
                    <meta name="calibre:series" content="  Foundation  "/>
                    <meta name="calibre:series_index" content=" 2.5 "/>
                </metadata>
            </package>"##,
        );
        assert_eq!(epub2.title_sort.as_deref(), Some("Title, The"));
        assert_eq!(epub2.authors, vec!["Jane Doe", "Grace Hopper"]);
        assert_eq!(epub2.pubdate.as_deref(), Some("2024-06-15"));
        assert_eq!(epub2.author_sort.as_deref(), Some("Doe, Jane"));
        assert_eq!(epub2.rating, Some(8.5));
        assert_eq!(epub2.series.as_deref(), Some("Foundation"));
        assert_eq!(epub2.series_index, Some(2.5));

        let epub3 = parse_opf_meta(
            r##"<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
                <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
                    <dc:title id="t1">The Book</dc:title>
                    <dc:creator opf:role="   ">Ada Lovelace</dc:creator>
                    <meta refines="#t1" property="file-as">   </meta>
                    <meta name="calibre:series" content=""/>
                    <meta property="belongs-to-collection" id="s1">Culture</meta>
                    <meta refines="#s1" property="collection-type">series</meta>
                    <meta refines="#s1" property="group-position">3</meta>
                </metadata>
            </package>"##,
        );
        assert_eq!(epub3.title_sort, None);
        assert_eq!(epub3.authors, vec!["Ada Lovelace"]);
        assert_eq!(epub3.series.as_deref(), Some("Culture"));
        assert_eq!(epub3.series_index, Some(3.0));
    }

    #[test]
    fn epub_has_encrypted_content_checks_all_spine_items_with_rights_xml() {
        let write_epub = |path: &Path, ch1_bytes: &[u8]| {
            let file = File::create(path).unwrap();
            let mut z = ZipWriter::new(file);
            let opts = SimpleFileOptions::default();
            z.start_file("rights.xml", opts).unwrap();
            z.write_all(b"<rights/>").unwrap();
            z.start_file("META-INF/container.xml", opts).unwrap();
            z.write_all(br#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
            z.start_file("content.opf", opts).unwrap();
            z.write_all(br#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Book</dc:title></metadata><manifest><item id="cov" href="cover.xhtml" media-type="application/xhtml+xml"/><item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="cov"/><itemref idref="ch1"/></spine></package>"#).unwrap();
            z.start_file("cover.xhtml", opts).unwrap();
            z.write_all(b"<html xmlns=\"http://www.w3.org/1999/xhtml\"><body>Cover</body></html>")
                .unwrap();
            z.start_file("ch1.xhtml", opts).unwrap();
            z.write_all(ch1_bytes).unwrap();
            z.finish().unwrap();
        };

        let dir = tempfile::tempdir().unwrap();
        let encrypted = dir.path().join("encrypted.epub");
        write_epub(
            &encrypted,
            &[0xde, 0xad, 0xbe, 0xef, 0x01, 0x02, 0x03, 0x04],
        );
        assert!(epub_has_encrypted_content(&encrypted).unwrap());

        let clear = dir.path().join("clear.epub");
        write_epub(
            &clear,
            b"<html xmlns=\"http://www.w3.org/1999/xhtml\"><body>Ch 1</body></html>",
        );
        assert!(!epub_has_encrypted_content(&clear).unwrap());
    }
}
