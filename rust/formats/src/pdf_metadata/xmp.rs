use crate::escape_xml_text as xml_escape;
use crate::metadata::{
    BookMetadata, is_undefined_pubdate, node_text as value, parse_xml_dtd, split_comma_tags,
};
use roxmltree::{Document, Node};
use std::collections::BTreeMap;
const DC: &str = crate::metadata::DC;
const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const XMP: &str = "http://ns.adobe.com/xap/1.0/";
const PDF: &str = "http://ns.adobe.com/pdf/1.3/";
const PRISM: &str = "http://prismstandard.org/namespaces/basic/2.0/";
const PDFX: &str = "http://ns.adobe.com/pdfx/1.3/";
const ID: &str = "http://ns.adobe.com/xmp/Identifier/qual/1.0/";
const CAL: &str = "http://calibre-ebook.com/xmp-namespace";
const SI: &str = "http://calibre-ebook.com/xmp-namespace-series-index";
const CC: &str = "http://calibre-ebook.com/xmp-namespace-custom-columns";
const BLANK: &str = "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?><x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"></rdf:RDF></x:xmpmeta><?xpacket end=\"w\"?>";
fn children<'a>(n: Node<'a, 'a>, ns: &'a str, name: &'a str) -> impl Iterator<Item = Node<'a, 'a>> {
    n.descendants().filter(move |v| v.has_tag_name((ns, name)))
}
fn prop(key: &str) -> (&'static str, &'static str) {
    match key {
        "title" => (DC, "title"),
        "comments" => (DC, "description"),
        "authors" => (DC, "creator"),
        "tags" => (DC, "subject"),
        "pubdate" => (DC, "date"),
        "publisher" => (DC, "publisher"),
        "languages" => (DC, "language"),
        "identifiers" => (XMP, "Identifier"),
        "series" | "series_index" => (CAL, "series"),
        "rating" => (CAL, "rating"),
        "author_sort" => (CAL, "author_sort"),
        "title_sort" => (CAL, "title_sort"),
        "user_metadata" => (CAL, "custom_metadata"),
        _ => (XMP, "MetadataDate"),
    }
}
fn get<'a>(doc: &'a Document<'a>, key: &str) -> Option<Node<'a, 'a>> {
    let (ns, name) = prop(key);
    children(doc.root(), ns, name).next()
}
const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
const NITRO_BOM_PREFIX: &str = r"\376\377";

fn is_nitro_corrupt(s: &str) -> bool {
    s.starts_with(NITRO_BOM_PREFIX)
}

fn is_x_default(n: Node<'_, '_>) -> bool {
    n.attribute((XML_NS, "lang"))
        .or_else(|| n.attribute("lang"))
        .is_some_and(|l| l.trim().eq_ignore_ascii_case("x-default"))
}

fn raw_values_ns(doc: &Document<'_>, ns: &str, name: &str) -> Vec<String> {
    let mut x_defaults = Vec::new();
    let mut regular = Vec::new();
    for n in children(doc.root(), ns, name) {
        let is_alt = children(n, RDF, "Alt").next().is_some();
        let has_li = children(n, RDF, "li").next().is_some();
        if has_li {
            for li in children(n, RDF, "li") {
                let v = value(li);
                if !v.is_empty() {
                    if is_alt && is_x_default(li) {
                        x_defaults.push(v);
                    } else {
                        regular.push(v);
                    }
                }
            }
        } else {
            let v = value(n);
            if !v.is_empty() {
                regular.push(v);
            }
        }
    }
    for desc in children(doc.root(), RDF, "Description") {
        if let Some(attr) = desc
            .attributes()
            .find(|a| a.name() == name && a.namespace() == Some(ns))
        {
            let v = attr.value().trim();
            if !v.is_empty() {
                regular.push(v.to_owned());
            }
        }
    }
    x_defaults.extend(regular);
    x_defaults
}

fn values_ns(doc: &Document<'_>, ns: &str, name: &str) -> Vec<String> {
    raw_values_ns(doc, ns, name)
        .into_iter()
        .filter(|v| !is_nitro_corrupt(v))
        .collect()
}

fn values(doc: &Document<'_>, key: &str) -> Vec<String> {
    let (ns, name) = prop(key);
    values_ns(doc, ns, name)
}
fn decode_xmp_text(data: &[u8]) -> Option<(String, crate::metadata::XmlEncoding)> {
    let (raw, encoding) = crate::metadata::decode_xml(data, "PDF XMP").ok()?;
    let trimmed = raw
        .trim_matches(|c: char| c == '\0' || c.is_ascii_whitespace())
        .to_owned();
    (!trimmed.is_empty()).then_some((trimmed, encoding))
}

pub(super) fn read(data: &[u8], m: &mut BookMetadata) {
    let Some((text, _)) = decode_xmp_text(data) else {
        return;
    };
    let Ok(doc) = parse_xml_dtd(&text) else {
        return;
    };
    read_doc(&doc, m);
}

fn field_value(n: Node<'_, '_>, ns: &str, name: &str) -> Option<String> {
    children(n, ns, name)
        .map(value)
        .find(|v| !v.is_empty() && !is_nitro_corrupt(v))
        .or_else(|| {
            n.descendants().find_map(|d| {
                d.attribute((ns, name))
                    .map(str::trim)
                    .filter(|v| !v.is_empty() && !is_nitro_corrupt(v))
                    .map(str::to_owned)
            })
        })
}

fn read_doc(doc: &Document<'_>, m: &mut BookMetadata) {
    // Nitro PDF writes literal octal `\376\377` UTF-16BE BOM escapes into XMP;
    // reject packets whose dc:title starts with `\376\377` so we fall back to the PDF Info dict.
    if raw_values_ns(doc, DC, "title")
        .iter()
        .any(|v| is_nitro_corrupt(v))
    {
        return;
    }
    let first = |k| values(doc, k).into_iter().next();
    if let Some(v) = first("title") {
        m.title = v
    }
    let mut authors = Vec::new();
    for raw in values(doc, "authors") {
        for author in crate::edit::split_authors_with_tweak(&raw) {
            if !authors.contains(&author) {
                authors.push(author);
            }
        }
    }
    if !authors.is_empty() {
        m.authors = authors;
    }
    let tags = values(doc, "tags");
    if !tags.is_empty() {
        m.tags = tags;
    } else {
        let kw_raw = values_ns(doc, PDF, "Keywords");
        if !kw_raw.is_empty() {
            let mut kw = Vec::new();
            for item in kw_raw {
                for part in item
                    .split([',', ';'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    if !kw.iter().any(|t: &String| t == part) {
                        kw.push(part.to_owned());
                    }
                }
            }
            if !kw.is_empty() {
                m.tags = kw;
            }
        }
    }
    if let Some(c) = first("comments") {
        m.comments = Some(c);
    }
    m.publisher = first("publisher");
    m.pubdate = first("pubdate")
        .or_else(|| values_ns(doc, XMP, "CreateDate").into_iter().next())
        .filter(|d| !is_undefined_pubdate(d));
    m.title_sort = first("title_sort");
    m.author_sort = first("author_sort");
    m.rating = first("rating")
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite() && (0.0..=10.0).contains(v));
    m.languages = values(doc, "languages")
        .into_iter()
        .map(|v| crate::languages::canonical(&v).unwrap_or(&v).to_owned())
        .filter(|v| !v.trim().is_empty() && !v.eq_ignore_ascii_case("und"))
        .collect();
    if let Some(n) = get(doc, "series") {
        m.series = field_value(n, RDF, "value");
        m.series_index = field_value(n, SI, "series_index")
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite());
    }
    for ids in children(doc.root(), XMP, "Identifier") {
        for n in children(ids, RDF, "li") {
            if let (Some(key), Some(val)) =
                (field_value(n, ID, "Scheme"), field_value(n, RDF, "value"))
            {
                m.identifiers.insert(key.to_ascii_lowercase(), val);
            }
        }
    }
    for ns in [PRISM, PDFX] {
        for kind in ["isbn", "doi", "url"] {
            if !m.identifiers.contains_key(kind)
                && let Some(v) = children(doc.root(), ns, kind)
                    .map(value)
                    .find(|v| !v.is_empty() && !is_nitro_corrupt(v))
                    .or_else(|| {
                        children(doc.root(), RDF, "Description").find_map(|desc| {
                            desc.attribute((ns, kind))
                                .map(str::trim)
                                .filter(|v| !v.is_empty() && !is_nitro_corrupt(v))
                                .map(str::to_owned)
                        })
                    })
            {
                m.identifiers.insert(kind.to_owned(), v);
            }
        }
    }
    let mut dc_ids = Vec::new();
    for n in children(doc.root(), DC, "identifier") {
        let items: Vec<_> = children(n, RDF, "li")
            .map(value)
            .filter(|v| !v.is_empty())
            .collect();
        if items.is_empty() {
            let v = value(n);
            if !v.is_empty() {
                dc_ids.push(v);
            }
        } else {
            dc_ids.extend(items);
        }
    }
    for desc in children(doc.root(), RDF, "Description") {
        if let Some(attr) = desc
            .attributes()
            .find(|a| a.name() == "identifier" && a.namespace() == Some(DC))
        {
            let v = attr.value().trim();
            if !v.is_empty() {
                dc_ids.push(v.to_owned());
            }
        }
    }
    for raw in dc_ids {
        let trimmed = raw.trim();
        if trimmed.is_empty() || is_nitro_corrupt(trimmed) {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("urn:isbn:") || lower.starts_with("isbn:") {
            let rest = crate::metadata::strip_isbn_prefix(trimmed);
            if !rest.is_empty() {
                let normalized = crate::metadata::normalize_isbn_value(trimmed)
                    .unwrap_or_else(|| rest.to_owned());
                m.identifiers.entry("isbn".to_owned()).or_insert(normalized);
            }
        } else if let Some(rest) = lower
            .strip_prefix("urn:doi:")
            .map(|_| trimmed[8..].trim())
            .or_else(|| lower.strip_prefix("doi:").map(|_| trimmed[4..].trim()))
        {
            if !rest.is_empty() {
                m.identifiers
                    .entry("doi".to_owned())
                    .or_insert_with(|| rest.to_owned());
            }
        } else if trimmed.starts_with("10.") && trimmed.contains('/') {
            m.identifiers
                .entry("doi".to_owned())
                .or_insert_with(|| trimmed.to_owned());
        } else if let Some(isbn) = crate::metadata::normalize_isbn_value(trimmed) {
            m.identifiers.entry("isbn".to_owned()).or_insert(isbn);
        }
    }
}
fn sequence(tag: &str, kind: &str, values: impl IntoIterator<Item = String>) -> String {
    let body = values
        .into_iter()
        .filter(|v| !v.trim().is_empty())
        .map(|v| {
            format!(
                "<rdf:li{}>{}</rdf:li>",
                if kind == "Alt" {
                    " xml:lang=\"x-default\""
                } else {
                    ""
                },
                xml_escape(&v)
            )
        })
        .collect::<String>();
    if body.is_empty() {
        String::new()
    } else {
        format!("<dc:{tag}><rdf:{kind}>{body}</rdf:{kind}></dc:{tag}>")
    }
}
pub(super) fn update(
    before: Option<&[u8]>,
    fields: &BTreeMap<String, String>,
) -> Result<Vec<u8>, String> {
    let decoded = before.and_then(decode_xmp_text);
    let parsed_existing = decoded
        .as_ref()
        .and_then(|(s, _)| parse_xml_dtd(s).ok())
        .filter(|d| children(d.root(), RDF, "RDF").next().is_some());
    let (source, encoding, doc) = match (&decoded, parsed_existing) {
        (Some((s, e)), Some(d)) => (s.as_str(), Some(*e), d),
        _ => (
            BLANK,
            None,
            parse_xml_dtd(BLANK).map_err(|e| format!("Invalid existing PDF XMP: {e}"))?,
        ),
    };
    let rdf = children(doc.root(), RDF, "RDF")
        .next()
        .ok_or("Missing RDF in PDF metadata")?;
    let mut removed = Vec::new();
    let mut new = String::new();
    let mut old = BookMetadata::default();
    if encoding.is_some() {
        read_doc(&doc, &mut old);
    }
    for (key, v) in fields
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .chain([("metadata_date", "")])
    {
        if key == "series_index" && fields.contains_key("series") {
            continue;
        }
        let (ns, tag) = prop(key);
        for desc in rdf
            .children()
            .filter(|n| n.has_tag_name((RDF, "Description")))
        {
            let mut remove_prop = |pred: &dyn Fn(Option<&str>, &str) -> bool| {
                removed.extend(
                    desc.children()
                        .filter(|n| pred(n.tag_name().namespace(), n.tag_name().name()))
                        .map(|n| n.range()),
                );
                removed.extend(
                    desc.attributes()
                        .filter(|a| pred(a.namespace(), a.name()))
                        .map(|a| a.range()),
                );
            };
            remove_prop(&|n_ns, n_name| n_ns == Some(ns) && n_name == tag);
            if key == "user_metadata" {
                remove_prop(&|n_ns, n_name| n_ns == Some(CAL) && n_name == "user_metadata");
            }
            if key == "pubdate" {
                remove_prop(&|n_ns, n_name| n_ns == Some(XMP) && n_name == "CreateDate");
            }
            if key == "tags" {
                remove_prop(&|n_ns, n_name| n_ns == Some(PDF) && n_name == "Keywords");
            }
            if key == "identifiers" {
                remove_prop(&|n_ns, n_name| {
                    (matches!(n_ns, Some(PRISM | PDFX)) && matches!(n_name, "isbn" | "doi" | "url"))
                        || (n_ns == Some(DC) && n_name == "identifier")
                });
            }
        }
        new += &match key {
            "title" | "comments" => sequence(tag, "Alt", [v.into()]),
            "authors" => sequence(tag, "Seq", crate::edit::split_authors(v)),
            "publisher" => sequence(tag, "Bag", [v.into()]),
            "tags" => sequence(tag, "Bag", split_comma_tags(v).map(str::to_owned)),
            "languages" => sequence(
                tag,
                "Bag",
                crate::languages::for_opf(std::iter::empty(), v)
                    .into_iter()
                    .filter(|c| !c.eq_ignore_ascii_case("und")),
            ),
            "pubdate" => {
                if is_undefined_pubdate(v) {
                    String::new()
                } else {
                    sequence(tag, "Seq", [v.into()])
                }
            }
            "identifiers" => {
                let pairs: Vec<(String, String)> = crate::edit::split_identifier_pairs(v)?
                    .into_iter()
                    .filter(|(k, val)| !k.is_empty() && !val.is_empty())
                    .collect();
                let mut block = String::new();
                if !pairs.is_empty() {
                    let items: String = pairs
                        .iter()
                        .map(|(k, val)| {
                            format!(
                                "<rdf:li rdf:parseType=\"Resource\"><xmpidq:Scheme>{}</xmpidq:Scheme><rdf:value>{}</rdf:value></rdf:li>",
                                xml_escape(k),
                                xml_escape(val)
                            )
                        })
                        .collect();
                    block.push_str(&format!(
                        "<xmp:Identifier><rdf:Bag>{items}</rdf:Bag></xmp:Identifier>"
                    ));
                    for (k, val) in &pairs {
                        if k == "isbn" {
                            let esc = xml_escape(val);
                            block.push_str(&format!(
                                "<prism:isbn>{esc}</prism:isbn><pdfx:isbn>{esc}</pdfx:isbn>"
                            ));
                        } else if k == "doi" {
                            let esc = xml_escape(val);
                            block.push_str(&format!(
                                "<prism:doi>{esc}</prism:doi><pdfx:doi>{esc}</pdfx:doi>"
                            ));
                        }
                    }
                }
                block
            }
            "series" | "series_index" => {
                let name = fields
                    .get("series")
                    .map(|s| s.trim())
                    .or(old.series.as_deref().map(str::trim))
                    .unwrap_or_default();
                let index = fields
                    .get("series_index")
                    .and_then(|v| v.trim().parse::<f64>().ok())
                    .filter(|v| v.is_finite())
                    .or(old.series_index.filter(|v| v.is_finite()))
                    .unwrap_or(1.);
                if name.is_empty() {
                    String::new()
                } else {
                    format!(
                        "<calibre:series rdf:parseType=\"Resource\"><rdf:value>{}</rdf:value><calibreSI:series_index>{index:.2}</calibreSI:series_index></calibre:series>",
                        xml_escape(name)
                    )
                }
            }
            "user_metadata" => {
                let trimmed = v.trim();
                if trimmed.is_empty() {
                    String::new()
                } else {
                    let mut parsed: serde_json::Map<String, serde_json::Value> =
                        serde_json::from_str(trimmed)
                            .map_err(|e| format!("Invalid user_metadata JSON object: {e}"))?;
                    if parsed.is_empty() {
                        String::new()
                    } else {
                        let mut items = String::new();
                        for (col, val) in &mut parsed {
                            crate::edit::normalize_user_metadata_is_multiple(val);
                            let serialized =
                                serde_json::to_string(val).map_err(|e| e.to_string())?;
                            items += &format!(
                                "<rdf:li rdf:parseType=\"Resource\"><calibreCC:name>{}</calibreCC:name><rdf:value>{}</rdf:value></rdf:li>",
                                xml_escape(col),
                                xml_escape(&serialized)
                            );
                        }
                        format!(
                            "<calibre:custom_metadata><rdf:Bag>{items}</rdf:Bag></calibre:custom_metadata>"
                        )
                    }
                }
            }
            "rating" => match v.trim().parse::<f64>() {
                Ok(r) if r.is_finite() && (0.0..=10.0).contains(&r) => {
                    format!("<calibre:{tag}>{}</calibre:{tag}>", xml_escape(v.trim()))
                }
                _ => String::new(),
            },
            "metadata_date" => format!(
                "<xmp:MetadataDate>{}</xmp:MetadataDate>",
                chrono::Utc::now().to_rfc3339()
            ),
            _ if v.trim().is_empty() => String::new(),
            _ => format!("<calibre:{tag}>{}</calibre:{tag}>", xml_escape(v.trim())),
        };
    }
    let appended = format!(
        "<rdf:Description xmlns:rdf=\"{RDF}\" xmlns:dc=\"{DC}\" xmlns:xmp=\"{XMP}\" xmlns:prism=\"{PRISM}\" xmlns:pdfx=\"{PDFX}\" xmlns:calibre=\"{CAL}\" xmlns:calibreSI=\"{SI}\" xmlns:calibreCC=\"{CC}\" xmlns:xmpidq=\"{ID}\" rdf:about=\"\">{new}</rdf:Description>"
    );
    let mut out = source.to_owned();
    removed.sort_by_key(|r| r.start);
    removed.dedup();
    for r in removed.into_iter().rev() {
        out.replace_range(r, "");
    }
    // Drop now-empty top-level <rdf:Description> blocks so readers (including stock
    // Calibre's XMP parser) never stop on an empty earlier block declaring the same namespace.
    let mut empty_descs: Vec<_> = {
        let cleaned_doc = parse_xml_dtd(&out).map_err(|e| e.to_string())?;
        let rdf = children(cleaned_doc.root(), RDF, "RDF")
            .next()
            .ok_or("Missing RDF in PDF metadata")?;
        rdf.children()
            .filter(|n| {
                n.has_tag_name((RDF, "Description"))
                    && !n.children().any(|c| c.is_element())
                    && n.attributes()
                        .all(|a| a.name() == "about" && a.namespace() == Some(RDF))
            })
            .map(|n| n.range())
            .collect()
    };
    if !empty_descs.is_empty() {
        empty_descs.sort_by_key(|r| r.start);
        empty_descs.dedup();
        for r in empty_descs.into_iter().rev() {
            out.replace_range(r, "");
        }
    }
    let insert_edit = {
        let reparsed = parse_xml_dtd(&out).map_err(|e| e.to_string())?;
        let rdf = children(reparsed.root(), RDF, "RDF")
            .next()
            .ok_or("Missing RDF in PDF metadata")?;
        if let Some(edit) = crate::metadata::expand_self_closing(&out, rdf, &appended) {
            edit
        } else {
            // Insert first inside <rdf:RDF> so parsers (including stock Calibre's XMP
            // reader) that stop on the first <rdf:Description> declaring a namespace
            // always see the newly written properties.
            let p = crate::metadata::opening_tag_end(&out, rdf).ok_or("Invalid RDF start tag")?;
            (p..p, appended)
        }
    };
    out.replace_range(insert_edit.0, &insert_edit.1);
    parse_xml_dtd(&out).map_err(|e| e.to_string())?;
    Ok(match encoding {
        Some(e) => e.encode(&out),
        None => out.into_bytes(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_supports_attribute_shorthand_identifiers_for_xmp_prism_and_pdfx() {
        let xml = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
            <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
                <rdf:Description rdf:about=""
                    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
                    xmlns:xmpidq="http://ns.adobe.com/xmp/Identifier/qual/1.0/"
                    xmlns:prism="http://prismstandard.org/namespaces/basic/2.0/"
                    xmlns:pdfx="http://ns.adobe.com/pdfx/1.3/"
                    prism:isbn=" 9780140449136 "
                    pdfx:isbn="9780000000000"
                    pdfx:doi=" 10.1000/pdfx-doi ">
                    <xmp:Identifier>
                        <rdf:Bag>
                            <rdf:li xmpidq:Scheme="GoodReads" rdf:value=" 12345 "/>
                            <rdf:li><rdf:Description xmpidq:Scheme="URI" rdf:value="https://example.org/book"/></rdf:li>
                            <rdf:li xmpidq:Scheme="  " rdf:value="ignored"/>
                        </rdf:Bag>
                    </xmp:Identifier>
                </rdf:Description>
            </rdf:RDF>
        </x:xmpmeta>"#;

        let mut meta = BookMetadata::default();
        read(xml.as_bytes(), &mut meta);
        assert_eq!(
            meta.identifiers.get("goodreads").map(String::as_str),
            Some("12345")
        );
        assert_eq!(
            meta.identifiers.get("uri").map(String::as_str),
            Some("https://example.org/book")
        );
        assert_eq!(
            meta.identifiers.get("isbn").map(String::as_str),
            Some("9780140449136")
        );
        assert_eq!(
            meta.identifiers.get("doi").map(String::as_str),
            Some("10.1000/pdfx-doi")
        );
        assert_eq!(meta.identifiers.len(), 4);

        let updated = update(
            Some(xml.as_bytes()),
            &BTreeMap::from([("identifiers".into(), "isbn:9780306406157".into())]),
        )
        .unwrap();
        let mut after = BookMetadata::default();
        read(&updated, &mut after);
        assert_eq!(
            after.identifiers,
            BTreeMap::from([("isbn".into(), "9780306406157".into())])
        );
        let updated_str = std::str::from_utf8(&updated).unwrap();
        assert!(updated_str.contains("<prism:isbn>9780306406157</prism:isbn>"));
        assert!(updated_str.contains("<pdfx:isbn>9780306406157</pdfx:isbn>"));
    }

    #[test]
    fn xmp_reads_dc_identifier_create_date_pdf_keywords_prism_url_and_writes_is_multiple2() {
        let xml = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
            <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
                <rdf:Description rdf:about=""
                    xmlns:dc="http://purl.org/dc/elements/1.1/"
                    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
                    xmlns:pdf="http://ns.adobe.com/pdf/1.3/"
                    xmlns:prism="http://prismstandard.org/namespaces/basic/2.0/"
                    xmp:CreateDate="2023-05-10T00:00:00Z"
                    pdf:Keywords="History, Cartography"
                    prism:url="https://example.org/work">
                    <dc:identifier>urn:isbn:978-0-14-044913-6</dc:identifier>
                    <dc:identifier>10.1000/sample-doi</dc:identifier>
                </rdf:Description>
            </rdf:RDF>
        </x:xmpmeta>"#;

        let mut meta = BookMetadata::default();
        read(xml.as_bytes(), &mut meta);
        assert_eq!(meta.pubdate.as_deref(), Some("2023-05-10T00:00:00Z"));
        assert_eq!(meta.tags, vec!["History", "Cartography"]);
        assert_eq!(
            meta.identifiers.get("isbn").map(String::as_str),
            Some("9780140449136")
        );
        assert_eq!(
            meta.identifiers.get("doi").map(String::as_str),
            Some("10.1000/sample-doi")
        );
        assert_eq!(
            meta.identifiers.get("url").map(String::as_str),
            Some("https://example.org/work")
        );

        let user_meta = r##"{"#shelf":{"datatype":"text","name":"Shelf","is_multiple":{"cache_to_list":"|","ui_to_list":","},"#value#":["A","B"]}}"##;
        let out = update(
            Some(xml.as_bytes()),
            &BTreeMap::from([
                ("user_metadata".into(), user_meta.into()),
                ("identifiers".into(), "doi:10.5555/new".into()),
            ]),
        )
        .unwrap();
        let out_str = std::str::from_utf8(&out).unwrap();
        assert!(out_str.contains("<prism:doi>10.5555/new</prism:doi>"));
        assert!(out_str.contains("<pdfx:doi>10.5555/new</pdfx:doi>"));
        let doc = parse_xml_dtd(out_str).unwrap();
        let val_str = children(doc.root(), CAL, "custom_metadata")
            .next()
            .and_then(|cm| field_value(cm, RDF, "value"))
            .unwrap();
        let col: serde_json::Value = serde_json::from_str(&val_str).unwrap();
        assert_eq!(col["is_multiple"], "|");
        assert_eq!(col["is_multiple2"]["cache_to_list"], "|");
    }

    #[test]
    fn xmp_filters_undefined_pubdate_on_read_and_write() {
        for undef in [
            "0101-01-01T00:00:00Z",
            "0100-12-31T23:00:00+00:00",
            "0001-01-01",
            "0000-01-01",
        ] {
            let xml = format!(
                r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:date><rdf:Seq><rdf:li>{undef}</rdf:li></rdf:Seq></dc:date></rdf:Description></rdf:RDF></x:xmpmeta>"#
            );
            let mut meta = BookMetadata::default();
            read(xml.as_bytes(), &mut meta);
            assert_eq!(
                meta.pubdate, None,
                "undefined pubdate {undef} must be filtered on read"
            );

            let out = update(
                Some(xml.as_bytes()),
                &BTreeMap::from([("pubdate".into(), undef.into())]),
            )
            .unwrap();
            let out_str = std::str::from_utf8(&out).unwrap();
            assert!(
                !out_str.contains("<dc:date"),
                "undefined pubdate {undef} must be omitted on write: {out_str}"
            );
        }

        let valid_out = update(
            None,
            &BTreeMap::from([("pubdate".into(), "0102-01-01T00:00:00Z".into())]),
        )
        .unwrap();
        let mut valid_meta = BookMetadata::default();
        read(&valid_out, &mut valid_meta);
        assert_eq!(valid_meta.pubdate.as_deref(), Some("0102-01-01T00:00:00Z"));
    }

    #[test]
    fn xmp_clears_create_date_on_pubdate_clear_and_filters_und_language() {
        // Both attribute-form and element-form xmp:CreateDate must be removed on pubdate edit.
        for xmp in [
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:CreateDate="2023-05-10T00:00:00Z"><dc:date><rdf:Seq><rdf:li>2024-01-01</rdf:li></rdf:Seq></dc:date></rdf:Description></rdf:RDF></x:xmpmeta>"#,
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:xmp="http://ns.adobe.com/xap/1.0/"><xmp:CreateDate>2023-05-10T00:00:00Z</xmp:CreateDate><dc:date><rdf:Seq><rdf:li>2024-01-01</rdf:li></rdf:Seq></dc:date></rdf:Description></rdf:RDF></x:xmpmeta>"#,
        ] {
            let cleared = update(
                Some(xmp.as_bytes()),
                &BTreeMap::from([("pubdate".into(), String::new())]),
            )
            .unwrap();
            let mut meta = BookMetadata::default();
            read(&cleared, &mut meta);
            assert_eq!(
                meta.pubdate,
                None,
                "xmp:CreateDate resurrected cleared pubdate: {}",
                String::from_utf8_lossy(&cleared)
            );
        }

        // "und" languages must be omitted on write and ignored on read.
        let und_written =
            update(None, &BTreeMap::from([("languages".into(), "und".into())])).unwrap();
        let und_str = std::str::from_utf8(&und_written).unwrap();
        assert!(!und_str.contains("<dc:language"), "{und_str}");
        let mut und_meta = BookMetadata::default();
        read(&und_written, &mut und_meta);
        assert!(und_meta.languages.is_empty());

        let existing_und = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:language><rdf:Bag><rdf:li>und</rdf:li></rdf:Bag></dc:language></rdf:Description></rdf:RDF></x:xmpmeta>"#;
        let mut read_und = BookMetadata::default();
        read(existing_und.as_bytes(), &mut read_und);
        assert!(read_und.languages.is_empty());

        let mixed = update(
            None,
            &BTreeMap::from([("languages".into(), "en, und, fr".into())]),
        )
        .unwrap();
        let mut mixed_meta = BookMetadata::default();
        read(&mixed, &mut mixed_meta);
        assert_eq!(mixed_meta.languages, vec!["eng", "fra"]);
    }

    #[test]
    fn xmp_with_doctype_reads_and_preserves_untouched_fields_on_edit() {
        let xml = r#"<!DOCTYPE x:xmpmeta><x:xmpmeta xmlns:x="adobe:ns:meta/">
            <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
                <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/">
                    <dc:title><rdf:Alt><rdf:li xml:lang="x-default">Old DTD Title</rdf:li></rdf:Alt></dc:title>
                    <dc:publisher><rdf:Bag><rdf:li>DTD Press</rdf:li></rdf:Bag></dc:publisher>
                </rdf:Description>
            </rdf:RDF>
        </x:xmpmeta>"#;

        let mut meta = BookMetadata::default();
        read(xml.as_bytes(), &mut meta);
        assert_eq!(meta.title, "Old DTD Title");
        assert_eq!(meta.publisher.as_deref(), Some("DTD Press"));

        let updated = update(
            Some(xml.as_bytes()),
            &BTreeMap::from([("title".into(), "New DTD Title".into())]),
        )
        .unwrap();
        let mut after = BookMetadata::default();
        read(&updated, &mut after);
        assert_eq!(after.title, "New DTD Title");
        assert_eq!(after.publisher.as_deref(), Some("DTD Press"));
    }

    #[test]
    fn values_ns_skips_empty_earlier_description_element() {
        let xml = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
            <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
                <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/">
                    <dc:title><rdf:Alt/></dc:title>
                    <dc:publisher/>
                </rdf:Description>
                <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/" dc:publisher="Attr Press">
                    <dc:title><rdf:Alt><rdf:li xml:lang="x-default">Second Block Title</rdf:li></rdf:Alt></dc:title>
                </rdf:Description>
            </rdf:RDF>
        </x:xmpmeta>"#;

        let mut meta = BookMetadata::default();
        read(xml.as_bytes(), &mut meta);
        assert_eq!(meta.title, "Second Block Title");
        assert_eq!(meta.publisher.as_deref(), Some("Attr Press"));
    }

    #[test]
    fn xmp_prefers_x_default_in_alt_and_merges_multiple_description_blocks() {
        let xml = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
            <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
                <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/">
                    <dc:title>
                        <rdf:Alt>
                            <rdf:li xml:lang="fr">Titre Français</rdf:li>
                            <rdf:li xml:lang="x-default">Canonical Default Title</rdf:li>
                        </rdf:Alt>
                    </dc:title>
                    <dc:description>
                        <rdf:Alt>
                            <rdf:li xml:lang="de">Deutsche Beschreibung</rdf:li>
                            <rdf:li xml:lang="x-default">Default Summary</rdf:li>
                        </rdf:Alt>
                    </dc:description>
                    <dc:creator><rdf:Seq><rdf:li>Alice</rdf:li></rdf:Seq></dc:creator>
                    <dc:subject><rdf:Bag><rdf:li>SciFi</rdf:li></rdf:Bag></dc:subject>
                </rdf:Description>
                <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/">
                    <dc:creator><rdf:Seq><rdf:li>Bob</rdf:li></rdf:Seq></dc:creator>
                    <dc:subject><rdf:Bag><rdf:li>Classic</rdf:li></rdf:Bag></dc:subject>
                </rdf:Description>
            </rdf:RDF>
        </x:xmpmeta>"#;

        let mut meta = BookMetadata::default();
        read(xml.as_bytes(), &mut meta);
        assert_eq!(meta.title, "Canonical Default Title");
        assert_eq!(meta.comments.as_deref(), Some("Default Summary"));
        assert_eq!(meta.authors, vec!["Alice", "Bob"]);
        assert_eq!(meta.tags, vec!["SciFi", "Classic"]);
    }

    #[test]
    fn xmp_splits_and_deduplicates_dc_creator_authors() {
        let xml = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
            <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
                <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/">
                    <dc:creator>
                        <rdf:Seq>
                            <rdf:li>Alice &amp; Bob and Carol</rdf:li>
                            <rdf:li>Bob with Dave</rdf:li>
                        </rdf:Seq>
                    </dc:creator>
                </rdf:Description>
            </rdf:RDF>
        </x:xmpmeta>"#;

        let mut meta = BookMetadata::default();
        read(xml.as_bytes(), &mut meta);
        assert_eq!(meta.authors, vec!["Alice", "Bob", "Carol", "Dave"]);
    }

    #[test]
    fn xmp_nitro_octal_bom_rejects_packet_on_title_and_strips_corrupt_elements() {
        // When dc:title starts with literal `\376\377`, the whole XMP packet is rejected
        // so existing PDF Info dictionary fields are preserved.
        let bad_title_xmp = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
            <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
                <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/">
                    <dc:title><rdf:Alt><rdf:li xml:lang="x-default">\376\377\000B\000a\000d</rdf:li></rdf:Alt></dc:title>
                    <dc:creator><rdf:Seq><rdf:li>XMP Author</rdf:li></rdf:Seq></dc:creator>
                </rdf:Description>
            </rdf:RDF>
        </x:xmpmeta>"#;
        let mut from_info = BookMetadata {
            title: "Info Title".into(),
            authors: vec!["Info Author".into()],
            ..Default::default()
        };
        read(bad_title_xmp.as_bytes(), &mut from_info);
        assert_eq!(from_info.title, "Info Title");
        assert_eq!(from_info.authors, vec!["Info Author"]);

        // When dc:title is clean, corrupt `\376\377` elements in other fields are stripped.
        let partial_corrupt = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
            <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
                <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/">
                    <dc:title><rdf:Alt><rdf:li xml:lang="x-default">Clean Title</rdf:li></rdf:Alt></dc:title>
                    <dc:creator><rdf:Seq><rdf:li>\376\377Junk</rdf:li><rdf:li>Real Author</rdf:li></rdf:Seq></dc:creator>
                    <dc:subject><rdf:Bag><rdf:li>\376\377BadTag</rdf:li><rdf:li>GoodTag</rdf:li></rdf:Bag></dc:subject>
                    <dc:description><rdf:Alt><rdf:li xml:lang="x-default">\376\377BadDesc</rdf:li></rdf:Alt></dc:description>
                </rdf:Description>
            </rdf:RDF>
        </x:xmpmeta>"#;
        let mut meta = BookMetadata::default();
        read(partial_corrupt.as_bytes(), &mut meta);
        assert_eq!(meta.title, "Clean Title");
        assert_eq!(meta.authors, vec!["Real Author"]);
        assert_eq!(meta.tags, vec!["GoodTag"]);
        assert_eq!(meta.comments, None);
    }
}
