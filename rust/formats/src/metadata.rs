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
const DC10: &str = "http://purl.org/dc/elements/1.0/";
const DC_OEB: &str = "http://purl.org/metadata/dublin_core";
pub(crate) const OPF: &str = "http://www.idpf.org/2007/opf";
const OPF12: &str = "http://openebook.org/namespaces/oeb-package/1.0/";
const XML_LIMIT: u64 = 16 * 1024 * 1024;

pub(crate) fn is_dc_ns(ns: Option<&str>) -> bool {
    matches!(ns, Some(DC | DC10 | DC_OEB))
}

pub(crate) fn is_epub3_version(doc: &Document<'_>) -> bool {
    doc.root_element()
        .attribute("version")
        .and_then(|v| v.split('.').next()?.trim().parse::<u32>().ok())
        .is_some_and(|major| major >= 3)
}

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
        .or_else(|| {
            root.children()
                .find(|n| n.tag_name().name() == "x-metadata")
        })
        .or_else(|| (root.tag_name().name() == "metadata").then_some(root))
}

pub(crate) fn metadata_items<'a>(metadata: Node<'a, 'a>) -> Vec<Node<'a, 'a>> {
    let mut items = Vec::new();
    for child in metadata.children().filter(Node::is_element) {
        if matches!(child.tag_name().name(), "dc-metadata" | "x-metadata") {
            items.extend(child.children().filter(Node::is_element));
        } else {
            items.push(child);
        }
    }
    if metadata.tag_name().name() == "dc-metadata"
        && let Some(parent) = metadata.parent()
    {
        for sibling in parent
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "x-metadata")
        {
            items.extend(sibling.children().filter(Node::is_element));
        }
    }
    items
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
        && refined(metadata, n, "collection-type").is_some_and(|t| t.eq_ignore_ascii_case("series"))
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
    for n in metadata.children().filter(|n| {
        is_dc_ns(n.tag_name().namespace()) && n.tag_name().name().eq_ignore_ascii_case("creator")
    }) {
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
        || scheme.eq_ignore_ascii_case("http")
        || scheme.eq_ignore_ascii_case("https")
        || scheme.eq_ignore_ascii_case("ftp")
        || scheme.eq_ignore_ascii_case("mailto")
        || scheme.eq_ignore_ascii_case("file")
        || !scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return None;
    }
    Some((scheme, rest))
}

/// Validate and normalize a bare 10- or 13-digit ISBN (stripping hyphens/spaces).
/// Rejects degenerate all-equal-digit strings such as `"0000000000"`.
pub fn normalize_isbn(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'x' | b'X' | b'-' | b' '))
    {
        return None;
    }
    let digits: String = trimmed
        .bytes()
        .filter(|b| !matches!(b, b'-' | b' '))
        .map(|b| (b as char).to_ascii_uppercase())
        .collect();
    let bytes = digits.as_bytes();
    if bytes.len() >= 2 && bytes.windows(2).all(|w| w[0] == w[1]) {
        return None;
    }
    match digits.len() {
        10 => {
            if !bytes[..9].iter().all(u8::is_ascii_digit) {
                return None;
            }
            let mut sum = 0u32;
            for (i, &b) in bytes.iter().enumerate() {
                let v = if b == b'X' { 10 } else { u32::from(b - b'0') };
                sum += (10 - i as u32) * v;
            }
            sum.is_multiple_of(11).then_some(digits)
        }
        13 => {
            if !(digits.starts_with("978") || digits.starts_with("979"))
                || !digits.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            let sum: u32 = digits
                .bytes()
                .enumerate()
                .map(|(i, b)| {
                    let weight = if i % 2 == 0 { 1 } else { 3 };
                    weight * u32::from(b - b'0')
                })
                .sum();
            sum.is_multiple_of(10).then_some(digits)
        }
        _ => None,
    }
}

/// Strip an optional leading `urn:isbn:` or `isbn:` prefix (case-insensitive) and trim.
pub(crate) fn strip_isbn_prefix(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(prefix) = trimmed.as_bytes().get(..9)
        && prefix.eq_ignore_ascii_case(b"urn:isbn:")
    {
        return trimmed[9..].trim();
    }
    if let Some(prefix) = trimmed.as_bytes().get(..5)
        && prefix.eq_ignore_ascii_case(b"isbn:")
    {
        return trimmed[5..].trim();
    }
    trimmed
}

/// Strip an optional `urn:isbn:` / `isbn:` prefix and validate/normalize as ISBN-10/13.
pub(crate) fn normalize_isbn_value(raw: &str) -> Option<String> {
    normalize_isbn(strip_isbn_prefix(raw))
}

/// Collapse `isbn*` identifier schemes (e.g. `ISBN-13`, `ISBN10`) to `"isbn"`.
pub(crate) fn canonical_identifier_scheme(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.starts_with("isbn") {
        "isbn".to_owned()
    } else {
        lower
    }
}

/// Rank an EPUB 3 `dc:title` by its `title-type` refinement (higher is preferred):
/// `main` > untyped > `expanded` > other > `subtitle`.
pub(crate) fn epub3_title_rank(title_type: Option<&str>) -> u8 {
    match title_type.map(str::trim) {
        Some(t) if t.eq_ignore_ascii_case("main") => 4,
        None | Some("") => 3,
        Some(t) if t.eq_ignore_ascii_case("expanded") => 2,
        Some(t) if t.eq_ignore_ascii_case("subtitle") || t.eq_ignore_ascii_case("sub-title") => 0,
        Some(_) => 1,
    }
}

/// Split a comma-separated tag list into trimmed, non-empty slices.
pub(crate) fn split_comma_tags(raw: &str) -> impl Iterator<Item = &str> {
    raw.split(',').map(str::trim).filter(|s| !s.is_empty())
}

/// Return `true` for empty or Calibre-sentinel (`year <= 101`) publication dates.
pub(crate) fn is_undefined_pubdate(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return true;
    }
    let digit_end = trimmed
        .bytes()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(trimmed.len());
    let year_part = &trimmed[..digit_end];
    if year_part.is_empty() || year_part.len() > 4 {
        return false;
    }
    let Ok(year) = year_part.parse::<u32>() else {
        return false;
    };
    if year > 101 {
        return false;
    }
    let rest = &trimmed[digit_end..];
    if year_part.len() == 4 {
        return matches!(rest.as_bytes().first(), None | Some(b'-' | b'T' | b' '));
    }
    // For unpadded 3-digit leading years (e.g. `101-01-01`), require an explicit `-MM` or
    // `-MM-DD` suffix so 2-digit-year and day/month-first dates (`15 May 2020`, `05-15-2020`,
    // `15-05-24`, `24-05-15`, `05-12`) are not misclassified as low-year sentinels.
    if year_part.len() != 3 {
        return false;
    }
    let Some(after_dash) = rest.strip_prefix('-') else {
        return false;
    };
    let (date_tail, valid_suffix) = match after_dash.find(['T', ' ']) {
        Some(idx) => {
            let sep = after_dash.as_bytes()[idx];
            let suffix = &after_dash[idx + 1..];
            (&after_dash[..idx], sep == b'T' || suffix.contains(':'))
        }
        None => (after_dash, true),
    };
    if !valid_suffix {
        return false;
    }
    let is_bounded_digits = |s: &str, max: u32| {
        (1..=2).contains(&s.len())
            && s.bytes().all(|b| b.is_ascii_digit())
            && s.parse::<u32>().is_ok_and(|n| (1..=max).contains(&n))
    };
    let mut parts = date_tail.split('-');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(month), None, None) => is_bounded_digits(month, 12),
        (Some(month), Some(day), None) => {
            is_bounded_digits(month, 12) && is_bounded_digits(day, 31)
        }
        _ => false,
    }
}

pub(crate) fn identifier(result: &mut BTreeMap<String, String>, scheme: Option<&str>, val: &str) {
    let val = val.trim();
    if val.is_empty() {
        return;
    }
    let format_value = |key: &str, v: &str| {
        if key == "isbn" {
            normalize_isbn_value(v).unwrap_or_else(|| strip_isbn_prefix(v).to_owned())
        } else {
            v.to_owned()
        }
    };
    if let Some(sc) = scheme.map(str::trim).filter(|s| !s.is_empty()) {
        let raw_lower_sc = sc.to_ascii_lowercase();
        let urn_prefix = format!("urn:{raw_lower_sc}:");
        let scheme_prefix = format!("{raw_lower_sc}:");
        let v = val
            .as_bytes()
            .get(..urn_prefix.len())
            .filter(|p| p.eq_ignore_ascii_case(urn_prefix.as_bytes()))
            .map(|_| val[urn_prefix.len()..].trim())
            .or_else(|| {
                val.as_bytes()
                    .get(..scheme_prefix.len())
                    .filter(|p| p.eq_ignore_ascii_case(scheme_prefix.as_bytes()))
                    .map(|_| val[scheme_prefix.len()..].trim())
            })
            .unwrap_or(val);
        let key = canonical_identifier_scheme(&raw_lower_sc);
        let v = if key == "isbn" {
            strip_isbn_prefix(v)
        } else {
            v
        };
        if !v.is_empty() && !matches!(key.as_str(), "uuid" | "calibre") {
            let formatted = format_value(&key, v);
            result.entry(key).or_insert(formatted);
        }
        return;
    }
    let urn = val
        .as_bytes()
        .get(..4)
        .filter(|s| s.eq_ignore_ascii_case(b"urn:"))
        .and_then(|_| val[4..].split_once(':'));
    if let Some((key, v)) = urn.or_else(|| parse_bare_identifier(val)) {
        let key = canonical_identifier_scheme(key);
        let v = v.trim();
        let v = if key == "isbn" {
            strip_isbn_prefix(v)
        } else {
            v
        };
        if !key.is_empty() && !v.is_empty() && !matches!(key.as_str(), "uuid" | "calibre") {
            let formatted = format_value(&key, v);
            result.entry(key).or_insert(formatted);
        }
        return;
    }
    if let Some(isbn) = normalize_isbn(val) {
        result.entry("isbn".to_owned()).or_insert(isbn);
        return;
    }
    result
        .entry("uri".to_owned())
        .or_insert_with(|| val.to_owned());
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

/// Read an OPF metadata element without opening external cover resources.
pub fn opf_metadata(node: Node<'_, '_>) -> BookMetadata {
    let epub3 = is_epub3_version(node.document());
    let mut m = BookMetadata::default();
    let mut best_title_rank: Option<u8> = None;
    let mut main_title_range: Option<std::ops::Range<usize>> = None;
    let mut first_subtitle: Option<(std::ops::Range<usize>, String)> = None;
    let mut explicit_title_sort = false;
    let mut epub2_editors: Vec<(String, Option<String>)> = Vec::new();
    let mut has_pub_date = false;
    let mut best_series_rank: u8 = 0;
    let mut series_index_from_collection = false;
    let mut legacy_series_index: Option<f64> = None;
    for n in metadata_items(node) {
        let val = node_text(n);
        if is_dc_ns(n.tag_name().namespace()) && !val.is_empty() {
            match n.tag_name().name().to_ascii_lowercase().as_str() {
                "title" => {
                    let title_type = if epub3 {
                        refined(node, n, "title-type")
                    } else {
                        None
                    };
                    if epub3
                        && first_subtitle.is_none()
                        && title_type.as_deref().is_some_and(|t| {
                            t.eq_ignore_ascii_case("subtitle")
                                || t.eq_ignore_ascii_case("sub-title")
                        })
                    {
                        first_subtitle = Some((n.range(), val.clone()));
                    }
                    let rank = if epub3 {
                        epub3_title_rank(title_type.as_deref())
                    } else {
                        0
                    };
                    if best_title_rank.is_none_or(|best| rank > best) {
                        best_title_rank = Some(rank);
                        main_title_range = Some(n.range());
                        m.title = val;
                        if !explicit_title_sort {
                            m.title_sort = attr(n, "file-as")
                                .map(str::to_owned)
                                .or_else(|| refined(node, n, "file-as"));
                        }
                    }
                }
                "creator" if !epub3 => {
                    let role = attr(n, "role")
                        .map(str::to_owned)
                        .or_else(|| refined(node, n, "role"));
                    let sort = attr(n, "file-as")
                        .map(str::to_owned)
                        .or_else(|| refined(node, n, "file-as"));
                    if role
                        .as_deref()
                        .is_none_or(|r| r.eq_ignore_ascii_case("aut"))
                    {
                        if m.author_sort.is_none() {
                            m.author_sort = sort;
                        }
                        m.authors.push(val);
                    } else if role
                        .as_deref()
                        .is_some_and(|r| r.eq_ignore_ascii_case("edt"))
                    {
                        epub2_editors.push((val, sort));
                    }
                }
                "subject" => m.tags.push(val),
                "language" => {
                    if let Some(code) = crate::languages::canonical(&val).filter(|&c| c != "und")
                        && !m.languages.iter().any(|l| l == code)
                    {
                        m.languages.push(code.to_owned());
                    }
                }
                "publisher" if m.publisher.is_none() => m.publisher = Some(val),
                "description" if m.comments.is_none() => m.comments = Some(val),
                "date" if !is_undefined_pubdate(&val) => {
                    let event = attr(n, "event").map(str::trim);
                    if !event.is_some_and(|e| {
                        e.eq_ignore_ascii_case("modification") || e.eq_ignore_ascii_case("creation")
                    }) {
                        let is_pub = event.is_none_or(|e| e.eq_ignore_ascii_case("publication"));
                        if (is_pub && !has_pub_date) || m.pubdate.is_none() {
                            m.pubdate = Some(val);
                            if is_pub {
                                has_pub_date = true;
                            }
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
                    if let Some(series) = trimmed_content()
                        && best_series_rank <= 1
                    {
                        m.series = Some(series);
                        best_series_rank = 1;
                    }
                }
                Some("calibre:series_index") => {
                    let parsed = n
                        .attribute("content")
                        .and_then(|i| i.trim().parse::<f64>().ok())
                        .filter(|v| v.is_finite());
                    legacy_series_index = parsed;
                    if !series_index_from_collection {
                        m.series_index = parsed;
                    }
                }
                _ if n.attribute("property") == Some("calibre:rating") => {
                    m.rating = val
                        .parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite() && *v > 0.0 && *v <= 10.0)
                }
                _ if is_series_collection(node, n) && !val.is_empty() => {
                    let rank = 2;
                    let gp = refined(node, n, "group-position")
                        .and_then(|i| i.parse::<f64>().ok())
                        .filter(|v| v.is_finite());
                    if rank > best_series_rank {
                        best_series_rank = rank;
                        m.series = Some(val);
                        if let Some(pos) = gp {
                            m.series_index = Some(pos);
                            series_index_from_collection = true;
                        } else {
                            m.series_index = legacy_series_index;
                            series_index_from_collection = false;
                        }
                    } else if rank == best_series_rank
                        && !series_index_from_collection
                        && let Some(pos) = gp
                    {
                        m.series_index = Some(pos);
                        series_index_from_collection = true;
                    }
                }
                _ => {}
            }
        }
    }
    if epub3 {
        if let Some((sub_range, sub)) = first_subtitle
            && Some(sub_range) != main_title_range
            && !m.title.is_empty()
        {
            m.title = format!("{}: {sub}", m.title);
        }
        epub3_authors(node, &mut m);
    } else if m.authors.is_empty() && !epub2_editors.is_empty() {
        for (name, sort) in epub2_editors {
            if m.author_sort.is_none() {
                m.author_sort = sort;
            }
            m.authors.push(name);
        }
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

pub(crate) fn extract_cover_from_markup(doc_path: &str, bytes: &[u8]) -> Option<String> {
    let html = ebook_rs::decode_bytes_with_encoding(bytes, None);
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
        return resolve(doc_path, src);
    }
    html_cover_src(&html).and_then(|src| resolve(doc_path, &src))
}

pub(crate) fn markup_body_text_len(bytes: &[u8]) -> usize {
    fn walk(nodes: &[ebook_rs::DomNode], total: &mut usize) {
        for n in nodes {
            match n {
                ebook_rs::DomNode::Text(t) => {
                    *total += t.split_whitespace().map(str::len).sum::<usize>();
                }
                ebook_rs::DomNode::Element {
                    tag_name, children, ..
                } => {
                    let local = tag_name.rsplit(':').next().unwrap_or(tag_name.as_str());
                    if !matches!(
                        local.to_ascii_lowercase().as_str(),
                        "head" | "title" | "style" | "script" | "desc"
                    ) {
                        walk(children, total);
                    }
                }
                ebook_rs::DomNode::Comment(_) => {}
            }
        }
    }
    let html = ebook_rs::decode_bytes_with_encoding(bytes, None);
    let dom = ebook_rs::EbookDomTree::parse(&html);
    let mut total = 0;
    walk(&dom.root_nodes, &mut total);
    total
}

fn try_cover_item(
    item: Node<'_, '_>,
    package: &str,
    load: &mut impl FnMut(&str) -> Option<Vec<u8>>,
) -> Option<String> {
    let path = item.attribute("href").and_then(|h| resolve(package, h))?;
    let bytes = load(&path)?;
    if item
        .attribute("media-type")
        .is_some_and(|m| m.starts_with("image/") && m != "image/svg+xml")
        || image::guess_format(&bytes).is_ok()
    {
        return Some(path);
    }
    if let Some(found) = extract_cover_from_markup(&path, &bytes)
        && load(&found).is_some()
    {
        return Some(found);
    }
    None
}

fn find_cover_resource(
    doc: &Document<'_>,
    package: &str,
    mut load: impl FnMut(&str) -> Option<Vec<u8>>,
) -> Option<String> {
    let items: Vec<_> = doc
        .descendants()
        .filter(|n| n.tag_name().name() == "item")
        .collect();

    // 1. EPUB 3 properties="cover-image"
    for &item in &items {
        if item
            .attribute("properties")
            .unwrap_or("")
            .split_whitespace()
            .any(|p| p == "cover-image")
            && let Some(found) = try_cover_item(item, package, &mut load)
        {
            return Some(found);
        }
    }

    // 2. EPUB 2 <meta name="cover" content="..."/> (id or href, skipping empty/dangling entries)
    for cover_val in doc
        .descendants()
        .filter(|n| n.tag_name().name() == "meta" && n.attribute("name") == Some("cover"))
        .filter_map(|n| n.attribute("content"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(&item) = items
            .iter()
            .find(|n| n.attribute("id").map(str::trim) == Some(cover_val))
            && let Some(found) = try_cover_item(item, package, &mut load)
        {
            return Some(found);
        }
        let resolved_val = resolve(package, cover_val);
        if let Some(&item) = items.iter().find(|n| {
            n.attribute("href")
                .is_some_and(|h| h.trim() == cover_val || resolve(package, h) == resolved_val)
        }) && let Some(found) = try_cover_item(item, package, &mut load)
        {
            return Some(found);
        }
        if let Some(path) = resolved_val
            && let Some(bytes) = load(&path)
            && image::guess_format(&bytes).is_ok()
        {
            return Some(path);
        }
    }

    // 3. EPUB 2 <guide><reference type="cover" href="..."/>
    for item in doc
        .descendants()
        .filter(|n| n.tag_name().name() == "reference" && n.attribute("type") == Some("cover"))
    {
        if let Some(found) = try_cover_item(item, package, &mut load) {
            return Some(found);
        }
    }

    // 4. Fallback: inspect the first spine page for an image-only cover <img> or <svg:image>.
    let first_idref = doc
        .descendants()
        .find(|n| n.tag_name().name() == "itemref")
        .and_then(|n| n.attribute("idref"))?;
    let &first_item = items
        .iter()
        .find(|n| n.attribute("id") == Some(first_idref))?;
    let first_path = resolve(package, first_item.attribute("href")?)?;
    let bytes = load(&first_path)?;
    if first_item
        .attribute("media-type")
        .is_some_and(|m| m.starts_with("image/") && m != "image/svg+xml")
        || image::guess_format(&bytes).is_ok()
    {
        return Some(first_path);
    }
    if markup_body_text_len(&bytes) == 0 {
        return extract_cover_from_markup(&first_path, &bytes)
            .filter(|found| load(found).is_some());
    }
    None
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
        if ext == "prc"
            && let Ok(info) = crate::pdb_metadata::read(path)
        {
            return Ok(info);
        }
    }
    if matches!(ext.as_str(), "docx" | "docm") {
        return super::docx_metadata::read(path);
    }
    if matches!(ext.as_str(), "pdb" | "updb") {
        return crate::pdb_metadata::read(path);
    }
    let book = crate::open_ebook_rs(path, &ext)?;
    let mut meta = from_ebook_rs(&book, &ext);
    if ext == "cbz" {
        apply_cbz_comic_book_info(path, &mut meta);
    }
    Ok(meta)
}

#[derive(Default)]
struct ComicInfoResult {
    present: bool,
    has_title: bool,
}

fn apply_cbz_comic_info_xml(xml_text: &str, meta: &mut BookMetadata) -> ComicInfoResult {
    let Ok(doc) = parse_xml_dtd(xml_text) else {
        return ComicInfoResult::default();
    };
    let root = doc.root_element();
    if !root.tag_name().name().eq_ignore_ascii_case("ComicInfo") {
        return ComicInfoResult::default();
    }
    // Clear synthetic CBZ defaults added by ebook-rs (e.g. "eng", "Comics", "Comic Book Archive").
    meta.languages.clear();
    meta.tags.clear();
    meta.publisher = None;
    meta.comments = None;
    meta.series = None;
    meta.series_index = None;
    meta.pubdate = None;
    meta.rating = None;
    meta.authors.clear();

    let field = |name: &str| {
        root.children()
            .find(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case(name))
            .map(node_text)
            .filter(|s| !s.is_empty())
    };
    let has_title = if let Some(title) = field("Title") {
        meta.title = title;
        true
    } else {
        false
    };
    if let Some(series) = field("Series") {
        meta.series = Some(series);
    }
    if let Some(num) = field("Number")
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite())
    {
        meta.series_index = Some(num);
    }
    if let Some(summary) = field("Summary") {
        meta.comments = Some(summary);
    }
    if let Some(publisher) = field("Publisher") {
        meta.publisher = Some(publisher);
    }
    if let Some(year) = field("Year")
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|y| (1000..=9999).contains(y))
    {
        let month = field("Month")
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|m| (1..=12).contains(m))
            .unwrap_or(1);
        let day = field("Day")
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|d| (1..=31).contains(d))
            .unwrap_or(1);
        meta.pubdate = Some(format!("{year:04}-{month:02}-{day:02}"));
    }
    for tag_field in ["Genre", "Tags"] {
        if let Some(raw) = field(tag_field) {
            for t in split_comma_tags(&raw) {
                if !meta.tags.iter().any(|existing| existing == t) {
                    meta.tags.push(t.to_owned());
                }
            }
        }
    }
    if let Some(lang) = field("LanguageISO") {
        let norm = language(&lang);
        if !norm.is_empty() && !norm.eq_ignore_ascii_case("und") {
            meta.languages.push(norm);
        }
    }
    if let Some(rating) = field("CommunityRating")
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|r| r.is_finite() && *r > 0.0 && *r <= 5.0)
    {
        meta.rating = Some(rating * 2.0);
    }
    let mut writers = Vec::new();
    if let Some(raw) = field("Writer") {
        for name in split_comma_tags(&raw) {
            if !writers.iter().any(|p: &String| p == name) {
                writers.push(name.to_owned());
            }
        }
    }
    if !writers.is_empty() {
        meta.authors = writers;
    } else {
        let mut all_credits = Vec::new();
        for role in [
            "Penciller",
            "Inker",
            "Colorist",
            "Letterer",
            "CoverArtist",
            "Editor",
        ] {
            if let Some(raw) = field(role) {
                for name in split_comma_tags(&raw) {
                    if !all_credits.iter().any(|p: &String| p == name) {
                        all_credits.push(name.to_owned());
                    }
                }
            }
        }
        if !all_credits.is_empty() {
            meta.authors = all_credits;
        }
    }
    ComicInfoResult {
        present: true,
        has_title,
    }
}

fn apply_cbz_comic_book_info(path: &Path, meta: &mut BookMetadata) {
    let Ok(file) = File::open(path) else {
        return;
    };
    let Ok(mut archive) = ZipArchive::new(file) else {
        return;
    };
    let comic_info_entry = (0..archive.len())
        .filter_map(|i| {
            let e = archive.by_index(i).ok()?;
            if e.is_dir() {
                return None;
            }
            let name = e.name().ok()?.into_owned();
            let norm = name.replace('\\', "/").to_ascii_lowercase();
            (norm == "comicinfo.xml" || norm.ends_with("/comicinfo.xml")).then_some(name)
        })
        .min_by_key(|name| name.len());
    let comic_info = if let Some(ci_name) = comic_info_entry {
        entry(&mut archive, &ci_name, XML_LIMIT)
            .ok()
            .and_then(|bytes| decode_xml(&bytes, &ci_name).ok())
            .map(|(xml_text, _)| apply_cbz_comic_info_xml(&xml_text, meta))
            .unwrap_or_default()
    } else {
        ComicInfoResult::default()
    };
    let has_comic_info_xml = comic_info.present;
    let comment = archive.comment().to_vec();
    if comment.is_empty() {
        return;
    }
    let Ok(root) = serde_json::from_slice::<serde_json::Value>(&comment) else {
        return;
    };
    let Some(cbi) = root
        .get("ComicBookInfo/1.0")
        .and_then(serde_json::Value::as_object)
    else {
        return;
    };
    let str_field = |key: &str| {
        cbi.get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    if !comic_info.has_title
        && let Some(title) = str_field("title")
    {
        meta.title = title;
    }
    if meta.series.is_none()
        && let Some(series) = str_field("series")
    {
        meta.series = Some(series);
    }
    if meta.series_index.is_none()
        && let Some(issue) = cbi.get("issue").and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
        })
        && issue.is_finite()
    {
        meta.series_index = Some(issue);
    }
    if (meta.publisher.is_none() || !has_comic_info_xml)
        && let Some(publisher) = str_field("publisher")
    {
        meta.publisher = Some(publisher);
    }
    if (meta.comments.is_none() || !has_comic_info_xml)
        && let Some(comments) = str_field("comments")
    {
        meta.comments = Some(comments);
    }
    if meta.pubdate.is_none()
        && let Some(year) = cbi.get("publicationYear").and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
        })
        && (1000..=9999).contains(&year)
    {
        let month = cbi
            .get("publicationMonth")
            .and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
            })
            .filter(|m| (1..=12).contains(m))
            .unwrap_or(1);
        let day = cbi
            .get("publicationDay")
            .and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
            })
            .filter(|d| (1..=31).contains(d))
            .unwrap_or(1);
        meta.pubdate = Some(format!("{year:04}-{month:02}-{day:02}"));
    }
    if (meta.languages.is_empty() || !has_comic_info_xml)
        && let Some(lang) = str_field("language")
    {
        let norm = language(&lang);
        if !norm.is_empty() {
            meta.languages = vec![norm];
        }
    }
    if let Some(rating) = cbi.get("rating").and_then(serde_json::Value::as_f64)
        && rating.is_finite()
        && rating > 0.0
        && rating <= 5.0
        && meta.rating.is_none()
    {
        meta.rating = Some(rating * 2.0);
    }
    let mut cbi_tags = Vec::new();
    if let Some(tags) = cbi.get("tags").and_then(serde_json::Value::as_array) {
        for item in tags {
            if let Some(t) = item.as_str().map(str::trim).filter(|s| !s.is_empty())
                && !cbi_tags.iter().any(|existing: &String| existing == t)
            {
                cbi_tags.push(t.to_owned());
            }
        }
    }
    if let Some(genre) = str_field("genre")
        && !cbi_tags.iter().any(|existing| existing == &genre)
    {
        cbi_tags.push(genre);
    }
    if !cbi_tags.is_empty() {
        if !has_comic_info_xml {
            meta.tags = cbi_tags;
        } else {
            for t in cbi_tags {
                if !meta.tags.iter().any(|existing| existing == &t) {
                    meta.tags.push(t);
                }
            }
        }
    }
    let has_real_authors = !meta.authors.is_empty()
        && meta
            .authors
            .iter()
            .any(|a| !a.eq_ignore_ascii_case("unknown"));
    if !has_real_authors
        && let Some(credits) = cbi.get("credits").and_then(serde_json::Value::as_array)
    {
        let mut writers = Vec::new();
        let mut all_people = Vec::new();
        for credit in credits {
            let Some(person) = credit
                .get("person")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let is_primary = credit
                .get("primary")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let role = credit
                .get("role")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            if (is_primary
                || role.eq_ignore_ascii_case("writer")
                || role.eq_ignore_ascii_case("author")
                || role.eq_ignore_ascii_case("script"))
                && !writers.iter().any(|p: &String| p == person)
            {
                writers.push(person.to_owned());
            }
            if !all_people.iter().any(|p: &String| p == person) {
                all_people.push(person.to_owned());
            }
        }
        let chosen = if !writers.is_empty() {
            writers
        } else {
            all_people
        };
        if !chosen.is_empty() {
            meta.authors = chosen;
        }
    }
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
                if !norm.is_empty() && !norm.eq_ignore_ascii_case("und") && !langs.contains(&norm) {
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
                book.resource_bytes(&src).ok().map(|(bytes, _)| bytes)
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
        assert_eq!(meta.title, "Unrefined Title: The Subtitle");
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
        assert_eq!(meta_main_no_sort.title, "The Main Title: Subtitle");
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
        assert_eq!(meta_main_sort.title, "The Main Title: Subtitle");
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
        assert_eq!(meta_before.title, "Main Title: Subtitle");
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

    #[test]
    fn opf12_sibling_dc_metadata_and_x_metadata_read_fields() {
        let meta = parse_opf_meta(
            r#"<package xmlns="http://openebook.org/namespaces/oeb-package/1.0/" unique-identifier="uid">
                <dc-metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
                    <dc:Title>Sibling OPF 1.2</dc:Title>
                    <dc:Creator>Ada Lovelace</dc:Creator>
                </dc-metadata>
                <x-metadata>
                    <meta name="calibre:series" content="Analytical"/>
                    <meta name="calibre:series_index" content="3.5"/>
                    <meta name="calibre:rating" content="8"/>
                    <meta name="calibre:title_sort" content="OPF 1.2, Sibling"/>
                </x-metadata>
            </package>"#,
        );
        assert_eq!(meta.title, "Sibling OPF 1.2");
        assert_eq!(meta.authors, vec!["Ada Lovelace"]);
        assert_eq!(meta.series.as_deref(), Some("Analytical"));
        assert_eq!(meta.series_index, Some(3.5));
        assert_eq!(meta.rating, Some(8.0));
        assert_eq!(meta.title_sort.as_deref(), Some("OPF 1.2, Sibling"));
    }

    #[test]
    fn opf_uppercase_bare_identifiers_and_isbn_hyphen_normalization() {
        let meta = parse_opf_meta(
            r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
                <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
                    <dc:title>Identifiers</dc:title>
                    <dc:identifier>ISBN:978-0-14-044913-6</dc:identifier>
                    <dc:identifier>DOI:10.1234/abc</dc:identifier>
                    <dc:identifier>ASIN:B001234567</dc:identifier>
                    <dc:identifier>HTTPS://example.com/book</dc:identifier>
                </metadata>
            </package>"#,
        );
        assert_eq!(
            meta.identifiers.get("isbn").map(String::as_str),
            Some("9780140449136")
        );
        assert_eq!(
            meta.identifiers.get("doi").map(String::as_str),
            Some("10.1234/abc")
        );
        assert_eq!(
            meta.identifiers.get("asin").map(String::as_str),
            Some("B001234567")
        );
        assert_eq!(
            meta.identifiers.get("uri").map(String::as_str),
            Some("HTTPS://example.com/book")
        );

        let via_scheme = parse_opf_meta(
            r#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
                <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
                    <dc:title>Scheme ISBN</dc:title>
                    <dc:identifier opf:scheme="ISBN">978-0-14-044913-6</dc:identifier>
                </metadata>
            </package>"#,
        );
        assert_eq!(
            via_scheme.identifiers.get("isbn").map(String::as_str),
            Some("9780140449136")
        );

        let via_urn = parse_opf_meta(
            r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
                <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
                    <dc:title>URN ISBN</dc:title>
                    <dc:identifier>urn:isbn:978-0-306-40615-7</dc:identifier>
                </metadata>
            </package>"#,
        );
        assert_eq!(
            via_urn.identifiers.get("isbn").map(String::as_str),
            Some("9780306406157")
        );

        let invalid_isbn = parse_opf_meta(
            r#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
                <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
                    <dc:title>Fallback ISBN</dc:title>
                    <dc:identifier opf:scheme="ISBN">not-a-valid-isbn</dc:identifier>
                </metadata>
            </package>"#,
        );
        assert_eq!(
            invalid_isbn.identifiers.get("isbn").map(String::as_str),
            Some("not-a-valid-isbn")
        );
    }

    #[test]
    fn opf12_legacy_dc_namespaces_read_and_edit() {
        for ns in [
            "http://purl.org/metadata/dublin_core",
            "http://purl.org/dc/elements/1.0/",
        ] {
            let xml = format!(
                r#"<package xmlns="http://openebook.org/namespaces/oeb-package/1.0/" unique-identifier="uid">
                    <metadata>
                        <dc-metadata xmlns:dc="{ns}">
                            <dc:Title>Legacy DC Title</dc:Title>
                            <dc:Creator>Ada Lovelace</dc:Creator>
                            <dc:Subject>History</dc:Subject>
                            <dc:Identifier>ISBN:978-0-14-044913-6</dc:Identifier>
                        </dc-metadata>
                    </metadata>
                </package>"#
            );
            let meta = parse_opf_meta(&xml);
            assert_eq!(meta.title, "Legacy DC Title", "ns={ns}");
            assert_eq!(meta.authors, vec!["Ada Lovelace"], "ns={ns}");
            assert_eq!(meta.tags, vec!["History"], "ns={ns}");
            assert_eq!(
                meta.identifiers.get("isbn").map(String::as_str),
                Some("9780140449136"),
                "ns={ns}"
            );
        }

        // Editing an EPUB with legacy DC namespace + uppercase bare ISBN updates in place cleanly.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy_dc.epub");
        {
            let mut z = ZipWriter::new(File::create(&path).unwrap());
            let opts = SimpleFileOptions::default();
            z.start_file("META-INF/container.xml", opts).unwrap();
            z.write_all(br#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
            z.start_file("content.opf", opts).unwrap();
            z.write_all(br#"<package xmlns="http://openebook.org/namespaces/oeb-package/1.0/" unique-identifier="uid"><metadata><dc-metadata xmlns:dc="http://purl.org/metadata/dublin_core"><dc:title>Old Legacy</dc:title><dc:creator>Old Author</dc:creator><dc:identifier>ISBN:978-0-14-044913-6</dc:identifier></dc-metadata></metadata><manifest><item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#).unwrap();
            z.start_file("c1.xhtml", opts).unwrap();
            z.write_all(b"<html xmlns=\"http://www.w3.org/1999/xhtml\"><body>Hi</body></html>")
                .unwrap();
            z.finish().unwrap();
        }
        crate::edit_metadata(
            &path,
            &BTreeMap::from([
                ("title".into(), "Updated Legacy".into()),
                ("authors".into(), "New Author".into()),
                ("isbn".into(), "978-0-306-40615-7".into()),
            ]),
            None,
        )
        .unwrap();
        let after = crate::read_metadata(&path).unwrap();
        assert_eq!(after.title, "Updated Legacy");
        assert_eq!(after.authors, vec!["New Author"]);
        assert_eq!(
            after.identifiers.get("isbn").map(String::as_str),
            Some("9780306406157")
        );
    }

    #[test]
    fn cbz_comic_book_info_does_not_overwrite_comic_info_xml_title() {
        let dir = tempfile::tempdir().unwrap();
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(4, 4, image::Rgb([1, 2, 3])))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();

        let write_cbz = |name: &str, comic_info: &str| {
            let path = dir.path().join(name);
            let mut z = ZipWriter::new(File::create(&path).unwrap());
            z.set_comment(r#"{"ComicBookInfo/1.0":{"title":"CBI Title","series":"CBI Series"}}"#)
                .unwrap();
            let opts = SimpleFileOptions::default();
            z.start_file("ComicInfo.xml", opts).unwrap();
            z.write_all(comic_info.as_bytes()).unwrap();
            z.start_file("01.png", opts).unwrap();
            z.write_all(&png).unwrap();
            z.finish().unwrap();
            path
        };

        let with_title = write_cbz(
            "with_title.cbz",
            "<ComicInfo><Title>ComicInfo Title</Title><Series>CI Series</Series></ComicInfo>",
        );
        let m1 = crate::read_metadata(&with_title).unwrap();
        assert_eq!(m1.title, "ComicInfo Title");
        assert_eq!(m1.series.as_deref(), Some("CI Series"));

        let without_title = write_cbz(
            "without_title.cbz",
            "<ComicInfo><Series>CI Series</Series></ComicInfo>",
        );
        let m2 = crate::read_metadata(&without_title).unwrap();
        assert_eq!(m2.title, "CBI Title");
        assert_eq!(m2.series.as_deref(), Some("CI Series"));
    }

    #[test]
    fn shared_isbn_helper_and_epub3_identifiers_and_title_ranking() {
        assert_eq!(
            normalize_isbn_value("  URN:ISBN: 978-0-14-044913-6 ").as_deref(),
            Some("9780140449136")
        );
        assert_eq!(
            normalize_isbn_value("isbn:0-306-40615-2").as_deref(),
            Some("0306406152")
        );
        assert_eq!(normalize_isbn_value("urn:isbn:not-valid"), None);

        // 1. Collapse isbn* schemes (ISBN-13, ISBN10) and strip <scheme>: prefix before normalizing.
        let mut ids = BTreeMap::new();
        identifier(&mut ids, Some("ISBN-13"), "ISBN-13:978-0-14-044913-6");
        identifier(&mut ids, Some("DOI"), "doi:10.1000/xyz");
        assert_eq!(ids.get("isbn").map(String::as_str), Some("9780140449136"));
        assert_eq!(ids.get("doi").map(String::as_str), Some("10.1000/xyz"));

        let mut ids10 = BTreeMap::new();
        identifier(&mut ids10, Some("ISBN10"), "0-306-40615-2");
        assert_eq!(ids10.get("isbn").map(String::as_str), Some("0306406152"));

        // 2. EPUB 3 title fallback ranking: main > untyped > expanded > other > subtitle.
        assert!(epub3_title_rank(Some("main")) > epub3_title_rank(None));
        assert!(epub3_title_rank(None) > epub3_title_rank(Some("expanded")));
        assert!(epub3_title_rank(Some("expanded")) > epub3_title_rank(Some("short")));
        assert!(epub3_title_rank(Some("short")) > epub3_title_rank(Some("subtitle")));

        let epub3_titles = r##"<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
          <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
            <dc:title id="t1">Sub</dc:title><meta refines="#t1" property="title-type">subtitle</meta>
            <dc:title id="t2">Short</dc:title><meta refines="#t2" property="title-type">short</meta>
            <dc:title id="t3">Expanded</dc:title><meta refines="#t3" property="title-type">expanded</meta>
          </metadata>
        </package>"##;
        assert_eq!(parse_opf_meta(epub3_titles).title, "Expanded: Sub");

        // 3. EPUB 3 edit preserves package unique-identifier untouched, drops duplicate non-package
        //    uuid/calibre identifiers, and targets the highest-ranked fallback title (expanded > short > subtitle).
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("epub3_ids.epub");
        {
            let mut z = ZipWriter::new(File::create(&path).unwrap());
            let opts = SimpleFileOptions::default();
            z.start_file("META-INF/container.xml", opts).unwrap();
            z.write_all(br#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
            z.start_file("content.opf", opts).unwrap();
            z.write_all(
                br##"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="pkg-id">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:title id="t1">Sub</dc:title><meta refines="#t1" property="title-type">subtitle</meta>
    <dc:title id="t2">Short</dc:title><meta refines="#t2" property="title-type">short</meta>
    <dc:title id="t3">Expanded</dc:title><meta refines="#t3" property="title-type">expanded</meta>
    <dc:identifier id="pkg-id">urn:uuid:1111-2222</dc:identifier>
    <dc:identifier>urn:uuid:1111-2222</dc:identifier>
    <dc:identifier opf:scheme="ISBN-13">ISBN-13:978-0-14-044913-6</dc:identifier>
  </metadata>
  <manifest><item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="c1"/></spine>
</package>"##,
            )
            .unwrap();
            z.start_file("c1.xhtml", opts).unwrap();
            z.write_all(b"<html xmlns=\"http://www.w3.org/1999/xhtml\"><body>Hi</body></html>")
                .unwrap();
            z.finish().unwrap();
        }
        crate::edit_metadata(
            &path,
            &BTreeMap::from([
                ("title".into(), "Edited Expanded".into()),
                ("identifiers".into(), "isbn:978-0-306-40615-7".into()),
            ]),
            None,
        )
        .unwrap();
        let mut z = ZipArchive::new(File::open(&path).unwrap()).unwrap();
        let opf_after = xml(&mut z, "content.opf").unwrap();
        assert_eq!(
            opf_after.matches("urn:uuid:1111-2222").count(),
            1,
            "duplicate non-package uuid must be removed while keeping package id: {opf_after}"
        );
        assert!(
            opf_after.contains(r#"<dc:identifier id="pkg-id">urn:uuid:1111-2222</dc:identifier>"#)
        );
        assert!(opf_after.contains(r#"<dc:title id="t3">Edited Expanded</dc:title>"#));
        assert!(opf_after.contains(r#"<dc:title id="t2">Short</dc:title>"#));
        assert_eq!(
            crate::read_metadata(&path)
                .unwrap()
                .identifiers
                .get("isbn")
                .map(String::as_str),
            Some("9780306406157")
        );

        // Package unique-identifier holding an ISBN is never mutated or deleted when editing isbn.
        let pkg_isbn = dir.path().join("pkg_isbn.epub");
        {
            let mut z = ZipWriter::new(File::create(&pkg_isbn).unwrap());
            let opts = SimpleFileOptions::default();
            z.start_file("META-INF/container.xml", opts).unwrap();
            z.write_all(br#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
            z.start_file("content.opf", opts).unwrap();
            z.write_all(
                br#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="pkg-isbn">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Book</dc:title>
    <dc:identifier id="pkg-isbn">urn:isbn:9780140449136</dc:identifier>
  </metadata>
  <manifest><item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="c1"/></spine>
</package>"#,
            )
            .unwrap();
            z.start_file("c1.xhtml", opts).unwrap();
            z.write_all(b"<html xmlns=\"http://www.w3.org/1999/xhtml\"><body>Hi</body></html>")
                .unwrap();
            z.finish().unwrap();
        }
        crate::edit_metadata(
            &pkg_isbn,
            &BTreeMap::from([("isbn".into(), "978-0-306-40615-7".into())]),
            None,
        )
        .unwrap();
        let mut z2 = ZipArchive::new(File::open(&pkg_isbn).unwrap()).unwrap();
        let opf2 = xml(&mut z2, "content.opf").unwrap();
        let new_pos = opf2
            .find("urn:isbn:9780306406157")
            .expect("new isbn identifier must be inserted alongside package id");
        let pkg_pos = opf2
            .find(r#"<dc:identifier id="pkg-isbn">urn:isbn:9780140449136</dc:identifier>"#)
            .expect("package unique-identifier must never be mutated or deleted");
        assert!(
            new_pos < pkg_pos,
            "new isbn must appear before preserved unique-identifier: {opf2}"
        );
        assert_eq!(
            crate::read_metadata(&pkg_isbn)
                .unwrap()
                .identifiers
                .get("isbn")
                .map(String::as_str),
            Some("9780306406157"),
            "read_metadata must return the edited ISBN ahead of preserved unique-identifier"
        );
        // Editing ISBN a second time updates the leading identifier in place and preserves unique-identifier.
        crate::edit_metadata(
            &pkg_isbn,
            &BTreeMap::from([("isbn".into(), "978-0-596-52068-7".into())]),
            None,
        )
        .unwrap();
        assert_eq!(
            crate::read_metadata(&pkg_isbn)
                .unwrap()
                .identifiers
                .get("isbn")
                .map(String::as_str),
            Some("9780596520687")
        );
        let mut z3 = ZipArchive::new(File::open(&pkg_isbn).unwrap()).unwrap();
        let opf3 = xml(&mut z3, "content.opf").unwrap();
        assert!(
            opf3.contains(r#"<dc:identifier id="pkg-isbn">urn:isbn:9780140449136</dc:identifier>"#),
            "package unique-identifier must remain untouched across edits: {opf3}"
        );
    }

    #[test]
    fn epub3_relocated_and_mixed_case_opf_scheme_identifiers_preserve_scheme() {
        let dir = tempfile::tempdir().unwrap();
        let make_epub = |name: &str, opf: &[u8]| {
            let path = dir.path().join(name);
            let mut z = ZipWriter::new(File::create(&path).unwrap());
            let opts = SimpleFileOptions::default();
            z.start_file("META-INF/container.xml", opts).unwrap();
            z.write_all(br#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
            z.start_file("content.opf", opts).unwrap();
            z.write_all(opf).unwrap();
            z.start_file("c1.xhtml", opts).unwrap();
            z.write_all(b"<html xmlns=\"http://www.w3.org/1999/xhtml\"><body>Hi</body></html>")
                .unwrap();
            z.finish().unwrap();
            path
        };

        // 1. EPUB 3 relocating <dc:identifier opf:scheme="DOI"> before unique-identifier preserves scheme.
        let epub3_reloc = make_epub(
            "epub3_reloc.epub",
            br#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="pkg">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:title>Book</dc:title>
    <dc:identifier id="pkg">doi:10.1000/old</dc:identifier>
    <dc:identifier opf:scheme="DOI">10.1000/second</dc:identifier>
  </metadata>
  <manifest><item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="c1"/></spine>
</package>"#,
        );
        crate::edit_metadata(
            &epub3_reloc,
            &BTreeMap::from([("identifiers".into(), "doi:10.1000/new".into())]),
            None,
        )
        .unwrap();
        let meta = crate::read_metadata(&epub3_reloc).unwrap();
        assert_eq!(
            meta.identifiers.get("doi").map(String::as_str),
            Some("10.1000/new")
        );
        assert_eq!(meta.identifiers.get("uri"), None);
        let mut z = ZipArchive::new(File::open(&epub3_reloc).unwrap()).unwrap();
        let opf = xml(&mut z, "content.opf").unwrap();
        assert!(
            opf.contains(r#"<dc:identifier id="pkg">doi:10.1000/old</dc:identifier>"#),
            "unique-identifier must remain untouched: {opf}"
        );
        assert!(
            opf.find("doi:10.1000/new").unwrap() < opf.find(r#"id="pkg""#).unwrap(),
            "relocated doi must appear before unique-identifier: {opf}"
        );

        // 2. EPUB 3 mixed-case <dc:IDENTIFIER opf:scheme="DOI"> preserves scheme when normalized.
        let epub3_mixed = make_epub(
            "epub3_mixed.epub",
            br#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="pkg">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:title>Book</dc:title>
    <dc:identifier id="pkg">urn:uuid:1111-2222</dc:identifier>
    <dc:IDENTIFIER opf:scheme="DOI">10.1000/mixed</dc:IDENTIFIER>
  </metadata>
  <manifest><item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="c1"/></spine>
</package>"#,
        );
        crate::edit_metadata(
            &epub3_mixed,
            &BTreeMap::from([("identifiers".into(), "doi:10.1000/fixed".into())]),
            None,
        )
        .unwrap();
        let meta_mixed = crate::read_metadata(&epub3_mixed).unwrap();
        assert_eq!(
            meta_mixed.identifiers.get("doi").map(String::as_str),
            Some("10.1000/fixed")
        );
        assert_eq!(meta_mixed.identifiers.get("uri"), None);

        // 3. EPUB 2 relocating <dc:identifier opf:scheme="DOI"> before unique-identifier keeps opf:scheme.
        let epub2_reloc = make_epub(
            "epub2_reloc.epub",
            br#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="pkg">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:title>Book</dc:title>
    <dc:identifier id="pkg" opf:scheme="DOI">10.1000/old</dc:identifier>
    <dc:identifier opf:scheme="DOI">10.1000/second</dc:identifier>
  </metadata>
  <manifest><item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="c1"/></spine>
</package>"#,
        );
        crate::edit_metadata(
            &epub2_reloc,
            &BTreeMap::from([("identifiers".into(), "doi:10.1000/new2".into())]),
            None,
        )
        .unwrap();
        let meta2 = crate::read_metadata(&epub2_reloc).unwrap();
        assert_eq!(
            meta2.identifiers.get("doi").map(String::as_str),
            Some("10.1000/new2")
        );
        assert_eq!(meta2.identifiers.get("uri"), None);
    }

    #[test]
    fn opf_metadata_ignores_unrecognized_and_und_languages_and_deduplicates() {
        let mixed = parse_xml_dtd(
            r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
                <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
                    <dc:title>Book</dc:title>
                    <dc:language>xx-garbage</dc:language>
                    <dc:language>und</dc:language>
                    <dc:language>fr</dc:language>
                    <dc:language>fra</dc:language>
                    <dc:language>en-US</dc:language>
                </metadata>
            </package>"#,
        )
        .unwrap();
        let meta_node = mixed
            .descendants()
            .find(|n| n.is_element() && n.tag_name().name() == "metadata")
            .unwrap();
        assert_eq!(opf_metadata(meta_node).languages, vec!["fra", "eng"]);

        let only_invalid = parse_xml_dtd(
            r#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
                <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
                    <dc:title>Book</dc:title>
                    <dc:language>xx-garbage</dc:language>
                </metadata>
            </package>"#,
        )
        .unwrap();
        let meta_node = only_invalid
            .descendants()
            .find(|n| n.is_element() && n.tag_name().name() == "metadata")
            .unwrap();
        assert!(opf_metadata(meta_node).languages.is_empty());
    }

    #[test]
    fn opf_and_epub_filter_undefined_pubdate_sentinel_on_read_and_write() {
        let parse_meta = |xml_src: &str| {
            let doc = parse_xml_dtd(xml_src).unwrap();
            let node = doc
                .descendants()
                .find(|n| n.is_element() && n.tag_name().name() == "metadata")
                .unwrap();
            opf_metadata(node)
        };

        // 1. Standalone sentinel dates yield None on read.
        for sentinel in ["0101-01-01T00:00:00+00:00", "0101-01-01", "0100-12-31"] {
            let meta = parse_meta(&format!(
                r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
                    <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
                        <dc:title>Book</dc:title>
                        <dc:date>{sentinel}</dc:date>
                    </metadata>
                </package>"#
            ));
            assert_eq!(meta.pubdate, None, "sentinel {sentinel} must be ignored");
        }

        // 2. Sentinel publication date does not shadow a subsequent valid dc:date.
        let shadowed = parse_meta(
            r#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
                <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
                    <dc:title>Book</dc:title>
                    <dc:date opf:event="publication">0101-01-01T00:00:00+00:00</dc:date>
                    <dc:date>2023-07-15</dc:date>
                </metadata>
            </package>"#,
        );
        assert_eq!(shadowed.pubdate.as_deref(), Some("2023-07-15"));

        // 3. Writing an undefined pubdate removes existing dc:date on EPUB 2 and EPUB 3.
        let dir = tempfile::tempdir().unwrap();
        let make_epub = |name: &str, opf: &[u8]| {
            let path = dir.path().join(name);
            let mut z = ZipWriter::new(File::create(&path).unwrap());
            let opts = SimpleFileOptions::default();
            z.start_file("META-INF/container.xml", opts).unwrap();
            z.write_all(br#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
            z.start_file("content.opf", opts).unwrap();
            z.write_all(opf).unwrap();
            z.start_file("c1.xhtml", opts).unwrap();
            z.write_all(b"<html xmlns=\"http://www.w3.org/1999/xhtml\"><body>Hi</body></html>")
                .unwrap();
            z.finish().unwrap();
            path
        };

        for (name, version, sentinel) in [
            ("epub3_undef.epub", "3.0", "0101-01-01T00:00:00+00:00"),
            ("epub2_undef.epub", "2.0", "0101-01-01"),
        ] {
            let path = make_epub(
                name,
                format!(
                    r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="{version}" unique-identifier="pkg">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:title>Book</dc:title>
    <dc:identifier id="pkg">urn:uuid:1111-2222</dc:identifier>
    <dc:date>2021-05-10</dc:date>
  </metadata>
  <manifest><item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="c1"/></spine>
</package>"#
                )
                .as_bytes(),
            );
            crate::edit_metadata(
                &path,
                &BTreeMap::from([("pubdate".into(), sentinel.into())]),
                None,
            )
            .unwrap();
            assert_eq!(crate::read_metadata(&path).unwrap().pubdate, None);
            let mut z = ZipArchive::new(File::open(&path).unwrap()).unwrap();
            let opf = xml(&mut z, "content.opf").unwrap();
            assert!(
                !opf.contains("<dc:date") && !opf.contains("0101"),
                "undefined pubdate {sentinel} must remove dc:date: {opf}"
            );
        }
    }

    #[test]
    fn is_undefined_pubdate_preserves_valid_non_iso_dates_and_round_trips_epub_and_mobi() {
        for sentinel in [
            "",
            "   ",
            "0101-01-01T00:00:00+00:00",
            "0101-01-01",
            "0101",
            "0100-12-31",
            "0001-01-01",
            "101-01-01",
            "101-01",
            "101-01-01T00:00:00+00:00",
            "101-01-01 00:00:00",
        ] {
            assert!(
                is_undefined_pubdate(sentinel),
                "expected sentinel {sentinel:?} to be treated as undefined"
            );
        }

        for valid in [
            "15 May 2020",
            "1 January 2024",
            "05-15-2020",
            "15-05-2020",
            "31-12-2023",
            "15-05-24",
            "31-12-23",
            "24-05-15",
            "99-12-31",
            "05-12-24",
            "1-12-24",
            "05-12",
            "05-2020",
            "2020-05-15",
            "2020",
            "0102-01-01",
        ] {
            assert!(
                !is_undefined_pubdate(valid),
                "expected valid date {valid:?} not to be treated as undefined"
            );
        }

        let dir = tempfile::tempdir().unwrap();
        let make_epub = |name: &str| {
            let path = dir.path().join(name);
            let mut z = ZipWriter::new(File::create(&path).unwrap());
            let opts = SimpleFileOptions::default();
            z.start_file("META-INF/container.xml", opts).unwrap();
            z.write_all(br#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
            z.start_file("content.opf", opts).unwrap();
            z.write_all(
                br#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="pkg">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Book</dc:title>
    <dc:identifier id="pkg">urn:uuid:1111-2222</dc:identifier>
  </metadata>
  <manifest><item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="c1"/></spine>
</package>"#,
            )
            .unwrap();
            z.start_file("c1.xhtml", opts).unwrap();
            z.write_all(b"<html xmlns=\"http://www.w3.org/1999/xhtml\"><body>Hi</body></html>")
                .unwrap();
            z.finish().unwrap();
            path
        };

        let make_mobi = |name: &str| {
            let path = dir.path().join(name);
            let mobi_len: u32 = 132;
            let mut rec0 = vec![0u8; 16 + mobi_len as usize];
            rec0[16..20].copy_from_slice(b"MOBI");
            rec0[20..24].copy_from_slice(&mobi_len.to_be_bytes());
            rec0[28..32].copy_from_slice(&65001u32.to_be_bytes());
            rec0[92..96].copy_from_slice(&9u32.to_be_bytes());
            rec0[108..112].copy_from_slice(&0xffff_ffffu32.to_be_bytes());
            let title_pos = rec0.len() as u32;
            rec0.extend_from_slice(b"Book");
            rec0[84..88].copy_from_slice(&title_pos.to_be_bytes());
            rec0[88..92].copy_from_slice(&4u32.to_be_bytes());

            let eof = [0xe9, 0x8e, 0x0d, 0x0a];
            let records: [&[u8]; 3] = [&rec0, b"body", &eof];
            let mut pdb = vec![0u8; 78 + records.len() * 8];
            pdb[..4].copy_from_slice(b"Book");
            pdb[60..68].copy_from_slice(b"BOOKMOBI");
            pdb[76..78].copy_from_slice(&(records.len() as u16).to_be_bytes());
            for (i, rec) in records.iter().enumerate() {
                let off = pdb.len() as u32;
                pdb[78 + i * 8..82 + i * 8].copy_from_slice(&off.to_be_bytes());
                pdb[82 + i * 8..86 + i * 8].copy_from_slice(&((i as u32) + 1).to_be_bytes());
                pdb.extend_from_slice(rec);
            }
            std::fs::write(&path, pdb).unwrap();
            path
        };

        for (idx, date) in ["15 May 2020", "1 January 2024", "05-15-2020"]
            .into_iter()
            .enumerate()
        {
            // Direct OPF read.
            let opf = format!(
                r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
                    <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
                        <dc:title>Book</dc:title>
                        <dc:date>{date}</dc:date>
                    </metadata>
                </package>"#
            );
            assert_eq!(
                parse_opf_meta(&opf).pubdate.as_deref(),
                Some(date),
                "OPF read must preserve non-ISO date {date:?}"
            );

            // EPUB edit + read round-trip.
            let epub_path = make_epub(&format!("non_iso_{idx}.epub"));
            crate::edit_metadata(
                &epub_path,
                &BTreeMap::from([("pubdate".into(), date.into())]),
                None,
            )
            .unwrap();
            assert_eq!(
                crate::read_metadata(&epub_path).unwrap().pubdate.as_deref(),
                Some(date),
                "EPUB round-trip must preserve non-ISO date {date:?}"
            );

            // MOBI edit + read round-trip.
            let mobi_path = make_mobi(&format!("non_iso_{idx}.mobi"));
            crate::edit_metadata(
                &mobi_path,
                &BTreeMap::from([("pubdate".into(), date.into())]),
                None,
            )
            .unwrap();
            assert_eq!(
                crate::read_metadata(&mobi_path).unwrap().pubdate.as_deref(),
                Some(date),
                "MOBI round-trip must preserve non-ISO date {date:?}"
            );
        }
    }
}
