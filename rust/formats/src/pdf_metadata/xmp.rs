use crate::escape_xml_text as xml_escape;
use crate::metadata::{BookMetadata, node_text as value};
use roxmltree::{Document, Node};
use std::collections::BTreeMap;
const DC: &str = crate::metadata::DC;
const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const XMP: &str = "http://ns.adobe.com/xap/1.0/";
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
fn values(doc: &Document<'_>, key: &str) -> Vec<String> {
    if let Some(n) = get(doc, key) {
        let vals: Vec<_> = children(n, RDF, "li")
            .map(value)
            .filter(|v| !v.is_empty())
            .collect();
        return if vals.is_empty() {
            [value(n)].into_iter().filter(|v| !v.is_empty()).collect()
        } else {
            vals
        };
    }
    let (ns, name) = prop(key);
    for desc in children(doc.root(), RDF, "Description") {
        if let Some(attr) = desc
            .attributes()
            .find(|a| a.name() == name && a.namespace() == Some(ns))
        {
            let v = attr.value().trim();
            if !v.is_empty() {
                return vec![v.to_owned()];
            }
        }
    }
    vec![]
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
    let Ok(doc) = Document::parse(&text) else {
        return;
    };
    read_doc(&doc, m);
}

fn field_value(n: Node<'_, '_>, ns: &str, name: &str) -> Option<String> {
    children(n, ns, name)
        .map(value)
        .find(|v| !v.is_empty())
        .or_else(|| {
            n.descendants().find_map(|d| {
                d.attribute((ns, name))
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_owned)
            })
        })
}

fn read_doc(doc: &Document<'_>, m: &mut BookMetadata) {
    let first = |k| values(doc, k).into_iter().next();
    if let Some(v) = first("title") {
        m.title = v
    }
    let a = values(doc, "authors");
    if !a.is_empty() {
        m.authors = a
    }
    let tags = values(doc, "tags");
    if !tags.is_empty() {
        m.tags = tags;
    }
    if let Some(c) = first("comments") {
        m.comments = Some(c);
    }
    m.publisher = first("publisher");
    m.pubdate = first("pubdate");
    m.title_sort = first("title_sort");
    m.author_sort = first("author_sort");
    m.rating = first("rating")
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite() && (0.0..=10.0).contains(v));
    m.languages = values(doc, "languages")
        .into_iter()
        .map(|v| crate::languages::canonical(&v).unwrap_or(&v).to_owned())
        .collect();
    if let Some(n) = get(doc, "series") {
        m.series = field_value(n, RDF, "value");
        m.series_index = field_value(n, SI, "series_index")
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite());
    }
    if let Some(ids) = get(doc, "identifiers") {
        for n in children(ids, RDF, "li") {
            if let (Some(key), Some(val)) =
                (field_value(n, ID, "Scheme"), field_value(n, RDF, "value"))
            {
                m.identifiers.insert(key.to_ascii_lowercase(), val);
            }
        }
    }
    for ns in [
        "http://prismstandard.org/namespaces/basic/2.0/",
        "http://ns.adobe.com/pdfx/1.3/",
    ] {
        for kind in ["isbn", "doi"] {
            if !m.identifiers.contains_key(kind)
                && let Some(v) = children(doc.root(), ns, kind)
                    .map(value)
                    .find(|v| !v.is_empty())
                    .or_else(|| {
                        children(doc.root(), RDF, "Description").find_map(|desc| {
                            desc.attribute((ns, kind))
                                .map(str::trim)
                                .filter(|v| !v.is_empty())
                                .map(str::to_owned)
                        })
                    })
            {
                m.identifiers.insert(kind.to_owned(), v);
            }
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
        .and_then(|(s, _)| Document::parse(s).ok())
        .filter(|d| children(d.root(), RDF, "RDF").next().is_some());
    let (source, encoding, doc) = match (&decoded, parsed_existing) {
        (Some((s, e)), Some(d)) => (s.as_str(), Some(*e), d),
        _ => (
            BLANK,
            None,
            Document::parse(BLANK).map_err(|e| format!("Invalid existing PDF XMP: {e}"))?,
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
            removed.extend(
                desc.children()
                    .filter(|n| n.has_tag_name((ns, tag)))
                    .map(|n| n.range()),
            );
            removed.extend(
                desc.attributes()
                    .filter(|a| a.name() == tag && a.namespace() == Some(ns))
                    .map(|a| a.range()),
            );
            if key == "user_metadata" {
                removed.extend(
                    desc.children()
                        .filter(|n| n.has_tag_name((CAL, "user_metadata")))
                        .map(|n| n.range()),
                );
            }
            if key == "identifiers" {
                let is_prism_or_pdfx_id = |ns: Option<&str>, name: &str| {
                    matches!(
                        ns,
                        Some(
                            "http://prismstandard.org/namespaces/basic/2.0/"
                                | "http://ns.adobe.com/pdfx/1.3/"
                        )
                    ) && matches!(name, "isbn" | "doi")
                };
                removed.extend(
                    desc.children()
                        .filter(|n| {
                            is_prism_or_pdfx_id(n.tag_name().namespace(), n.tag_name().name())
                        })
                        .map(|n| n.range()),
                );
                removed.extend(
                    desc.attributes()
                        .filter(|a| is_prism_or_pdfx_id(a.namespace(), a.name()))
                        .map(|a| a.range()),
                );
            }
        }
        let list = |x: &str| {
            x.split(',')
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        new += &match key {
            "title" | "comments" => sequence(tag, "Alt", [v.into()]),
            "authors" => sequence(tag, "Seq", crate::edit::split_authors(v)),
            "publisher" => sequence(tag, "Bag", [v.into()]),
            "tags" => sequence(tag, "Bag", list(v)),
            "languages" => sequence(tag, "Bag", crate::languages::for_opf(std::iter::empty(), v)),
            "pubdate" => sequence(tag, "Seq", [v.into()]),
            "identifiers" => {
                let items = crate::edit::split_identifier_pairs(v)?
                    .into_iter()
                    .filter(|(k, val)| !k.is_empty() && !val.is_empty())
                    .map(|(k, val)| {
                        format!(
                            "<rdf:li rdf:parseType=\"Resource\"><xmpidq:Scheme>{}</xmpidq:Scheme><rdf:value>{}</rdf:value></rdf:li>",
                            xml_escape(&k),
                            xml_escape(&val)
                        )
                    })
                    .collect::<String>();
                if items.is_empty() {
                    String::new()
                } else {
                    format!("<xmp:Identifier><rdf:Bag>{items}</rdf:Bag></xmp:Identifier>")
                }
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
                    let parsed: serde_json::Map<String, serde_json::Value> =
                        serde_json::from_str(trimmed)
                            .map_err(|e| format!("Invalid user_metadata JSON object: {e}"))?;
                    if parsed.is_empty() {
                        String::new()
                    } else {
                        let mut items = String::new();
                        for (col, val) in &parsed {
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
        "<rdf:Description xmlns:rdf=\"{RDF}\" xmlns:dc=\"{DC}\" xmlns:xmp=\"{XMP}\" xmlns:calibre=\"{CAL}\" xmlns:calibreSI=\"{SI}\" xmlns:calibreCC=\"{CC}\" xmlns:xmpidq=\"{ID}\" rdf:about=\"\">{new}</rdf:Description>"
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
        let cleaned_doc = Document::parse(&out).map_err(|e| e.to_string())?;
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
        let reparsed = Document::parse(&out).map_err(|e| e.to_string())?;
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
    Document::parse(&out).map_err(|e| e.to_string())?;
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
    }
}
