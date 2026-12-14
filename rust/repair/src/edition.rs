//! Ebook edition evidence from shared metadata readers and EPUB copyright pages.
use regex::Regex;
use roxmltree::Document;
use scraper::{Html, Selector};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Read,
    path::Path,
    sync::LazyLock,
};
use unicode_normalization::UnicodeNormalization;
use zip::ZipArchive;

pub fn isbn(raw: &str) -> String {
    bindery_providers::repair::normalize_isbn(raw).unwrap_or_default()
}
pub fn asin(raw: &str) -> String {
    let s = raw.trim().to_ascii_uppercase();
    if s.starts_with('B') && s.len() == 10 && s.bytes().all(|b| b.is_ascii_alphanumeric()) {
        s
    } else {
        String::new()
    }
}
pub fn kindle_key(s: &str) -> bool {
    matches!(s, "asin" | "amazon" | "mobi-asin") || s.starts_with("amazon_")
}
pub fn norm(s: &str) -> String {
    let mut folded = String::with_capacity(s.len());
    for ch in s.nfkc() {
        crate::casefold::push_folded(&mut folded, ch);
    }
    folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|x| !x.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}
pub fn known(s: &str) -> bool {
    !matches!(norm(s).as_str(), "" | "unknown")
}
#[derive(Debug, Default)]
pub struct Evidence {
    pub labelled: BTreeSet<String>,
    pub isbns: BTreeSet<String>,
    pub asins: BTreeSet<String>,
    pub title: String,
    pub authors: Vec<String>,
    pub cover: Vec<u8>,
}
impl Evidence {
    pub(crate) fn add_ids(&mut self, ids: &BTreeMap<String, String>) {
        for (k, v) in ids {
            // The generic reader preserves untyped dc:identifier values as URI.
            let is_isbn = matches!(k.as_str(), "isbn" | "uri");
            let val = if is_isbn {
                isbn(v)
            } else if kindle_key(k) {
                asin(v)
            } else {
                continue;
            };
            if !val.is_empty() {
                if is_isbn {
                    self.isbns.insert(val);
                } else {
                    self.asins.insert(val);
                }
            }
        }
    }
}
static PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    let number = r"((?:97[89](?:\s*-\s*| )?)?(?:[0-9](?:\s*-\s*| )?){9}[0-9Xx])";
    let digital = r"(?:e[\s-]?book|e[\s-]?pub|digital|electronic|kindle)";
    [format!(r"(?i)\be[- ]?ISBN(?:-1[03])?\s*[:#]?\s*{number}"),format!(r"(?i)\b{digital}(?:\s+(?:edition|format))?\s*[:(]?\s*(?:ISBN(?:-1[03])?)?\s*[):#-]*\s*{number}"),format!(r"(?i)\b(?:ISBN(?:-1[03])?\s*[:#]?\s*)?{number}\s*\(\s*{digital}\s*\)")].iter().map(|p|Regex::new(p).unwrap()).collect()
});

fn flatten_block_text(el: scraper::ElementRef<'_>, out: &mut String) {
    for child in el.children() {
        match child.value() {
            scraper::Node::Text(t) => out.push_str(t),
            scraper::Node::Element(tag) => {
                let block_break = matches!(
                    tag.name(),
                    "br" | "p"
                        | "div"
                        | "li"
                        | "tr"
                        | "td"
                        | "th"
                        | "dt"
                        | "dd"
                        | "h1"
                        | "h2"
                        | "h3"
                        | "h4"
                        | "h5"
                        | "h6"
                        | "section"
                        | "article"
                        | "header"
                        | "footer"
                        | "blockquote"
                        | "pre"
                        | "hr"
                );
                if block_break {
                    out.push(' ');
                }
                if let Some(child_el) = scraper::ElementRef::wrap(child) {
                    flatten_block_text(child_el, out);
                }
                if block_break {
                    out.push(' ');
                }
            }
            _ => {}
        }
    }
}
fn entry(z: &mut ZipArchive<File>, name: &str, limit: u64) -> Result<Vec<u8>, String> {
    let mut f = z.by_name(name).map_err(|e| e.to_string())?;
    if f.size() > limit {
        return Ok(vec![]);
    }
    let mut b = vec![];
    (&mut f)
        .take(limit + 1)
        .read_to_end(&mut b)
        .map_err(|e| e.to_string())?;
    if b.len() as u64 > limit {
        b.clear();
    }
    Ok(b)
}
fn path_of(package: &str, href: &str) -> Option<String> {
    let href = percent_encoding::percent_decode_str(href.split('#').next()?)
        .decode_utf8()
        .ok()?;
    if href.starts_with('/') || href.contains(['\\', ':', '\0']) {
        return None;
    }
    let mut parts = package.split('/').collect::<Vec<_>>();
    parts.pop();
    for p in href.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            v => parts.push(v),
        }
    }
    Some(parts.join("/"))
}
fn values(n: roxmltree::Node<'_, '_>, tag: &str) -> Vec<String> {
    n.children()
        .filter(|c| c.tag_name().name() == tag)
        .filter_map(|c| c.text())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .collect()
}
pub fn read(path: &Path) -> Result<Evidence, String> {
    let mut e = Evidence::default();
    if !path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("epub") || s.eq_ignore_ascii_case("kepub"))
    {
        let m = bindery_formats::read_metadata(path)?;
        e.add_ids(&m.identifiers);
        e.title = m.title;
        e.authors = m.authors;
        e.cover = m.cover.unwrap_or_default();
        return Ok(e);
    }
    let mut z =
        ZipArchive::new(File::open(path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let container = entry(&mut z, "META-INF/container.xml", 256_000)?;
    let container = bindery_formats::decode_xml_text(&container, "META-INF/container.xml")?;
    let options = || roxmltree::ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let d = Document::parse_with_options(&container, options()).map_err(|e| e.to_string())?;
    let pkg = d
        .descendants()
        .find(|n| n.tag_name().name() == "rootfile")
        .and_then(|n| n.attribute("full-path"))
        .ok_or("No EPUB rootfile")?;
    let opf = entry(&mut z, pkg, 2_000_000)?;
    let opf = bindery_formats::decode_xml_text(&opf, pkg)?;
    let doc = Document::parse_with_options(&opf, options()).map_err(|e| e.to_string())?;
    let m = doc
        .descendants()
        .find(|n| n.tag_name().name() == "metadata")
        .ok_or("No EPUB metadata")?;
    e.title = values(m, "title").into_iter().next().unwrap_or_default();
    e.authors = values(m, "creator");
    for n in m.children().filter(|n| n.tag_name().name() == "identifier") {
        let s = n.text().unwrap_or("");
        let num = isbn(s);
        if !num.is_empty() {
            e.isbns.insert(num);
        }
        if n.attributes()
            .any(|a| a.name() == "scheme" && kindle_key(&a.value().to_ascii_lowercase()))
        {
            let key = asin(s);
            if !key.is_empty() {
                e.asins.insert(key);
            }
        }
    }
    let cover = m
        .children()
        .filter(|n| n.attribute("name") == Some("cover"))
        .filter_map(|n| n.attribute("content"))
        .collect::<BTreeSet<_>>();
    let mut items = BTreeMap::new();
    let mut pages = vec![];
    for n in doc.descendants().filter(|n| n.tag_name().name() == "item") {
        let Some(path) = n.attribute("href").and_then(|h| path_of(pkg, h)) else {
            continue;
        };
        let id = n.attribute("id").unwrap_or("");
        if (cover.contains(id)
            || n.attribute("properties")
                .unwrap_or("")
                .split_whitespace()
                .any(|p| p == "cover-image"))
            && n.attribute("media-type")
                .unwrap_or("")
                .starts_with("image/")
            && z.index_for_name(&path).is_some()
        {
            e.cover = entry(&mut z, &path, 12_000_000)?;
        }
        if ["copyright", "colophon", "imprint"]
            .iter()
            .any(|s| path.to_lowercase().contains(s))
        {
            pages.push(path.clone());
        }
        items.insert(id, path);
    }
    for n in doc
        .descendants()
        .filter(|n| n.tag_name().name() == "itemref")
        .take(8)
    {
        if let Some(p) = n.attribute("idref").and_then(|i| items.get(i)) {
            pages.push(p.clone());
        }
    }
    static BLOCKS: LazyLock<Selector> =
        LazyLock::new(|| Selector::parse("p,li,td,div,body").unwrap());
    static NESTED: LazyLock<Selector> =
        LazyLock::new(|| Selector::parse(":scope > div, :scope > p").unwrap());
    let mut seen = BTreeSet::new();
    for p in pages.iter().filter(|p| seen.insert(*p)).take(16) {
        if !p.rsplit_once('.').is_some_and(|(_, e)| {
            matches!(
                e.to_ascii_lowercase().as_str(),
                "htm" | "html" | "xhtml" | "xml"
            )
        }) || z.index_for_name(p).is_none()
        {
            continue;
        }
        let bytes = entry(&mut z, p, 512_000)?;
        let text = bindery_formats::decode_xml_text(&bytes, p)
            .unwrap_or_else(|_| String::from_utf8_lossy(&bytes).into_owned());
        let html = Html::parse_document(&text);
        for block in html.select(&BLOCKS) {
            if block.value().name() == "body" && block.child_elements().next().is_some()
                || block.value().name() == "div" && block.select(&NESTED).next().is_some()
            {
                continue;
            }
            let mut raw_text = String::new();
            flatten_block_text(block, &mut raw_text);
            let text = raw_text.split_whitespace().collect::<Vec<_>>().join(" ");
            for pat in PATTERNS.iter() {
                for c in pat.captures_iter(&text) {
                    let m = c.get(1).unwrap();
                    if text[m.end()..]
                        .trim_start_matches([' ', '-'])
                        .starts_with(|c: char| c.is_ascii_digit())
                    {
                        continue;
                    }
                    let v = isbn(m.as_str());
                    if !v.is_empty() {
                        e.labelled.insert(v);
                    }
                }
            }
        }
    }
    Ok(e)
}
