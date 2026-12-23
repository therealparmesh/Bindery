//! Ebook edition evidence from shared metadata readers and EPUB copyright pages.
use regex::Regex;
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
    let s = raw.trim();
    let s = s
        .get(..5)
        .filter(|p| p.eq_ignore_ascii_case("isbn:"))
        .map_or(s, |_| &s[5..]);
    bindery_providers::repair::normalize_isbn(s).unwrap_or_default()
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
fn prefixed_asin(raw: &str) -> String {
    let s = raw.trim();
    let rest = s
        .get(..4)
        .filter(|p| p.eq_ignore_ascii_case("urn:"))
        .map_or(s, |_| &s[4..]);
    rest.split_once(':')
        .filter(|(scheme, _)| kindle_key(&scheme.trim().to_ascii_lowercase()))
        .map(|(_, val)| asin(val))
        .unwrap_or_default()
}
fn non_isbn_label_before(text: &str, start: usize) -> bool {
    let mut prefix = text[..start]
        .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ':' | '#' | '-' | '.'));
    for _ in 0..2 {
        let word = prefix
            .rsplit(|c: char| !c.is_ascii_alphabetic())
            .next()
            .unwrap_or("");
        if word.eq_ignore_ascii_case("lccn")
            || word.eq_ignore_ascii_case("issn")
            || word.eq_ignore_ascii_case("oclc")
            || word.eq_ignore_ascii_case("doi")
        {
            return true;
        }
        if word.eq_ignore_ascii_case("no") || word.eq_ignore_ascii_case("num") {
            prefix = prefix[..prefix.len() - word.len()].trim_end_matches(|c: char| {
                c.is_whitespace() || matches!(c, ':' | '#' | '-' | '.')
            });
            continue;
        }
        break;
    }
    false
}
fn bounded_match(text: &str, m: regex::Match<'_>) -> bool {
    let before = &text[..m.start()];
    let after = &text[m.end()..];
    if before.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '/')
        || after.starts_with(|c: char| c.is_ascii_alphanumeric())
        || after
            .trim_start_matches([' ', '-'])
            .starts_with(|c: char| c.is_ascii_digit())
    {
        return false;
    }
    if before.trim_end_matches(' ').ends_with('-') {
        let trimmed = before.trim_end_matches([' ', '-']);
        if trimmed.ends_with(|c: char| c.is_ascii_digit()) {
            let lower = trimmed.to_ascii_lowercase();
            if !(lower.ends_with("isbn-10") || lower.ends_with("isbn-13")) {
                return false;
            }
        }
    }
    true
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
            let lower = k.to_ascii_lowercase();
            // The generic reader preserves untyped dc:identifier values as URI.
            if matches!(lower.as_str(), "isbn" | "uri") {
                let val = isbn(v);
                if !val.is_empty() {
                    self.isbns.insert(val);
                } else if lower == "uri" {
                    let key = prefixed_asin(v);
                    if !key.is_empty() {
                        self.asins.insert(key);
                    }
                }
            } else if kindle_key(&lower) {
                let val = asin(v);
                if !val.is_empty() {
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
static ANY_ISBN: LazyLock<Regex> = LazyLock::new(|| {
    let number = r"((?:97[89](?:\s*-\s*| )?)?(?:[0-9](?:\s*-\s*| )?){9}[0-9Xx])";
    Regex::new(&format!(r"(?i)\bISBN(?:-1[03])?\s*[:#]?\s*{number}")).unwrap()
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
    let pkg = bindery_formats::epub_package_path(&mut z)?;
    let opf = entry(&mut z, &pkg, 2_000_000)?;
    let opf = bindery_formats::decode_xml_text(&opf, &pkg)?;
    let doc = bindery_formats::parse_xml_dtd(&opf).map_err(|e| e.to_string())?;
    let m = doc
        .descendants()
        .find(|n| n.tag_name().name() == "metadata")
        .ok_or("No EPUB metadata")?;
    e.title = values(m, "title").into_iter().next().unwrap_or_default();
    e.authors = values(m, "creator");
    for n in m.children().filter(|n| n.tag_name().name() == "identifier") {
        let s = n.text().unwrap_or("");
        let scheme = n
            .attributes()
            .find(|a| a.name() == "scheme")
            .map(|a| a.value().trim().to_ascii_lowercase());
        if scheme
            .as_deref()
            .is_none_or(|v| matches!(v, "" | "isbn" | "uri"))
        {
            let num = isbn(s);
            if !num.is_empty() {
                e.isbns.insert(num);
            }
        }
        let key = if scheme.as_deref().is_some_and(kindle_key) {
            let direct = asin(s);
            if direct.is_empty() {
                prefixed_asin(s)
            } else {
                direct
            }
        } else {
            prefixed_asin(s)
        };
        if !key.is_empty() {
            e.asins.insert(key);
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
        let Some(path) = n
            .attribute("href")
            .and_then(|h| bindery_formats::resolve_package_href(&pkg, h))
        else {
            continue;
        };
        let id = n.attribute("id").unwrap_or("");
        if e.cover.is_empty()
            && (cover.contains(id)
                || n.attribute("properties")
                    .unwrap_or("")
                    .split_whitespace()
                    .any(|p| p == "cover-image"))
            && n.attribute("media-type")
                .unwrap_or("")
                .to_ascii_lowercase()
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
        LazyLock::new(|| Selector::parse("p,li,td,tr,dd,div,pre,blockquote,body").unwrap());
    static NESTED_DIV: LazyLock<Selector> =
        LazyLock::new(|| Selector::parse(":scope > div, :scope > p").unwrap());
    static NESTED_BODY: LazyLock<Selector> = LazyLock::new(|| {
        Selector::parse(
            ":scope > p, :scope > li, :scope > td, :scope > tr, :scope > dd, :scope > div, :scope > pre, :scope > blockquote, :scope > ul, :scope > ol, :scope > dl, :scope > table, :scope > section, :scope > article",
        )
        .unwrap()
    });
    let mut seen = BTreeSet::new();
    let html_pages = pages
        .iter()
        .filter(|p| seen.insert(*p))
        .filter(|p| {
            p.rsplit_once('.').is_some_and(|(_, ext)| {
                matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "htm" | "html" | "xhtml" | "xml"
                )
            }) && z.index_for_name(p).is_some()
        })
        .take(16)
        .cloned()
        .collect::<Vec<_>>();
    for p in html_pages {
        let bytes = entry(&mut z, &p, 512_000)?;
        let text = bindery_formats::decode_xml_text(&bytes, &p)
            .unwrap_or_else(|_| String::from_utf8_lossy(&bytes).into_owned());
        let html = Html::parse_document(&text);
        for block in html.select(&BLOCKS) {
            let has_direct_text = block.children().any(|c| match c.value() {
                scraper::Node::Text(t) => !t.trim().is_empty(),
                _ => false,
            });
            if !has_direct_text
                && (block.value().name() == "body" && block.select(&NESTED_BODY).next().is_some()
                    || block.value().name() == "div" && block.select(&NESTED_DIV).next().is_some())
            {
                continue;
            }
            let mut raw_text = String::new();
            flatten_block_text(block, &mut raw_text);
            let text = raw_text.split_whitespace().collect::<Vec<_>>().join(" ");
            for pat in PATTERNS.iter() {
                for c in pat.captures_iter(&text) {
                    let m = c.get(1).unwrap();
                    if non_isbn_label_before(&text, m.start()) || !bounded_match(&text, m) {
                        continue;
                    }
                    let v = isbn(m.as_str());
                    if !v.is_empty() {
                        e.labelled.insert(v);
                    }
                }
            }
            for c in ANY_ISBN.captures_iter(&text) {
                let m = c.get(1).unwrap();
                if !bounded_match(&text, m) {
                    continue;
                }
                let v = isbn(m.as_str());
                if !v.is_empty() && !e.labelled.contains(&v) {
                    e.isbns.insert(v);
                }
            }
        }
    }
    Ok(e)
}
