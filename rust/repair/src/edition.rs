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
fn prefixed_kindle_value(raw: &str) -> Option<&str> {
    let s = raw.trim();
    let rest = s
        .get(..4)
        .filter(|p| p.eq_ignore_ascii_case("urn:"))
        .map_or(s, |_| &s[4..]);
    rest.split_once(':')
        .filter(|(scheme, _)| kindle_key(&scheme.trim().to_ascii_lowercase()))
        .map(|(_, val)| val)
}
fn non_isbn_label_before(text: &str, start: usize) -> bool {
    fn trim_punct(s: &str) -> &str {
        s.trim_end_matches(|c: char| {
            c.is_whitespace() || matches!(c, ':' | '#' | '-' | '.' | '(' | '[')
        })
    }
    let raw_before = &text[..start];
    let mut prefix = trim_punct(raw_before);
    let mut saw_control_or_num = false;
    let mut first_iter = true;
    for _ in 0..5 {
        // Handle trailing label/qualifier parentheticals such as
        // `Library of Congress Control Number (LCCN):` or `LCCN (print):` before the number,
        // without stripping past a sentence-ending `). ` or a parenthetical that already holds
        // a numeric identifier value like `(ISSN 0172-7397)` or `LCCN (2024000002)`.
        let ends_after_paren_dot = first_iter
            && raw_before
                .trim_end()
                .strip_suffix('.')
                .is_some_and(|s| s.trim_end().ends_with(')'));
        first_iter = false;
        if !ends_after_paren_dot
            && let Some(without_close) = prefix.strip_suffix(')')
            && let Some(open) = without_close.rfind('(')
        {
            let inside = &without_close[open + 1..];
            if !inside.bytes().any(|b| b.is_ascii_digit()) {
                if inside.split(|c: char| !c.is_ascii_alphabetic()).any(|w| {
                    w.eq_ignore_ascii_case("lccn")
                        || w.eq_ignore_ascii_case("issn")
                        || w.eq_ignore_ascii_case("oclc")
                        || w.eq_ignore_ascii_case("doi")
                }) {
                    return true;
                }
                prefix = trim_punct(&without_close[..open]);
                continue;
            }
        }
        let word = prefix
            .rsplit(|c: char| !c.is_ascii_alphabetic())
            .next()
            .unwrap_or("");
        if word.eq_ignore_ascii_case("lccn")
            || word.eq_ignore_ascii_case("issn")
            || word.eq_ignore_ascii_case("oclc")
            || word.eq_ignore_ascii_case("doi")
            || (saw_control_or_num && word.eq_ignore_ascii_case("congress"))
        {
            return true;
        }
        if word.eq_ignore_ascii_case("no")
            || word.eq_ignore_ascii_case("num")
            || word.eq_ignore_ascii_case("number")
            || word.eq_ignore_ascii_case("control")
        {
            saw_control_or_num = true;
            prefix = trim_punct(&prefix[..prefix.len() - word.len()]);
            continue;
        }
        break;
    }
    false
}
fn bounded_span(text: &str, start: usize, end: usize) -> bool {
    let before = &text[..start];
    let after = &text[end..];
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
fn bounded_match(text: &str, m: regex::Match<'_>) -> bool {
    bounded_span(text, m.start(), m.end())
}
pub fn norm(s: &str) -> String {
    normalized(s, false)
}

// Title punctuation can identify the subject (e.g. C, C++ and C#).
pub(crate) fn title_key(s: &str) -> String {
    normalized(s, true)
}

fn normalized(s: &str, title: bool) -> String {
    let mut folded = String::with_capacity(s.len());
    for ch in s.nfkc() {
        crate::casefold::push_folded(&mut folded, ch);
    }
    folded
        .split(|c: char| !(c.is_alphanumeric() || title && matches!(c, '+' | '#')))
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
    pub publisher: Option<String>,
    pub cover: Vec<u8>,
}
impl Evidence {
    fn add_kindle(&mut self, raw: &str) {
        let key = asin(raw);
        if !key.is_empty() {
            self.asins.insert(key);
            return;
        }
        let num = isbn(raw);
        if !num.is_empty() {
            self.isbns.insert(num);
        }
    }
    fn add_id(&mut self, scheme: Option<&str>, raw: &str) {
        let lower = scheme.map(|s| s.trim().to_ascii_lowercase());
        // The generic reader preserves untyped dc:identifier values as URI.
        if lower
            .as_deref()
            .is_none_or(|v| matches!(v, "" | "isbn" | "uri"))
        {
            let num = isbn(raw);
            if !num.is_empty() {
                self.isbns.insert(num);
                return;
            }
            if lower.as_deref() != Some("isbn")
                && let Some(val) = prefixed_kindle_value(raw)
            {
                self.add_kindle(val);
            }
        } else if lower.as_deref().is_some_and(kindle_key) {
            self.add_kindle(prefixed_kindle_value(raw).unwrap_or(raw));
        }
    }
    pub(crate) fn add_ids(&mut self, ids: &BTreeMap<String, String>) {
        for (k, v) in ids {
            self.add_id(Some(k), v);
        }
    }
}
static PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    let number = r"((?:97[89](?:\s*-\s*| )?)?(?:[0-9](?:\s*-\s*| )?){9}[0-9Xx])";
    let digital = r"(?:e[\s-]?book|e[\s-]?pub|digital|electronic|kindle)";
    [
        format!(r"(?i)\be[- ]?ISBN(?:-1[03])?\s*[:#]?\s*{number}"),
        format!(
            r"(?i)\b{digital}(?:\s+(?:edition|format))?\s*(?:\(\s*ISBN(?:-1[03])?\s*\)\s*[:#-]*|[:(]?\s*(?:ISBN(?:-1[03])?)?\s*[:#-]*)\s*{number}"
        ),
        format!(r"(?i)\b(?:ISBN(?:-1[03])?\s*[:#]?\s*)?{number}\s*\(\s*{digital}\s*\)"),
    ]
    .iter()
    .map(|p| Regex::new(p).unwrap())
    .collect()
});
static ANY_ISBN: LazyLock<Regex> = LazyLock::new(|| {
    let number = r"((?:97[89](?:\s*-\s*| )?)?(?:[0-9](?:\s*-\s*| )?){9}[0-9Xx])";
    Regex::new(&format!(r"(?i)\bISBN(?:-1[03])?\s*[:#]?\s*{number}")).unwrap()
});

fn flatten_block_text(el: scraper::ElementRef<'_>, in_pre: bool, out: &mut String) {
    let in_pre = in_pre || el.value().name() == "pre";
    for child in el.children() {
        match child.value() {
            scraper::Node::Text(t) => {
                for ch in t.chars() {
                    if ch == '\n' && in_pre {
                        out.push('\n');
                    } else if ch.is_whitespace() {
                        out.push(' ');
                    } else {
                        out.push(ch);
                    }
                }
            }
            scraper::Node::Element(tag) => {
                let sep = match tag.name() {
                    "td" | "th" => Some(' '),
                    "br" | "p" | "div" | "li" | "tr" | "dt" | "dd" | "h1" | "h2" | "h3" | "h4"
                    | "h5" | "h6" | "section" | "article" | "header" | "footer" | "main"
                    | "aside" | "caption" | "blockquote" | "pre" | "hr" | "address" | "figure"
                    | "figcaption" | "nav" | "details" | "summary" => Some('\n'),
                    _ => None,
                };
                if let Some(ch) = sep {
                    out.push(ch);
                }
                if let Some(child_el) = scraper::ElementRef::wrap(child) {
                    flatten_block_text(child_el, in_pre, out);
                }
                if let Some(ch) = sep {
                    out.push(ch);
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
pub fn read(path: &Path) -> Result<Evidence, String> {
    let mut e = Evidence::default();
    if !path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(bindery_formats::is_epub)
    {
        let m = bindery_formats::read_metadata(path)?;
        e.add_ids(&m.identifiers);
        e.title = m.title;
        e.authors = m.authors;
        e.publisher = m.publisher;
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
    let metadata = bindery_formats::metadata_from_opf_node(m);
    e.title = metadata.title;
    e.authors = metadata.authors;
    e.publisher = metadata.publisher;
    // Keep every candidate identifier, even when several share the same scheme.
    for n in m.children().filter(|n| n.tag_name().name() == "identifier") {
        let s = n.text().unwrap_or("");
        let scheme = n
            .attributes()
            .find(|a| a.name() == "scheme")
            .map(|a| a.value());
        e.add_id(scheme, s);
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
    static BLOCKS: LazyLock<Selector> = LazyLock::new(|| {
        Selector::parse(
            "p,li,td,tr,dt,dd,caption,div,pre,blockquote,section,article,h1,h2,h3,h4,h5,h6,header,footer,main,aside,address,figure,figcaption,nav,details,summary,body",
        )
        .unwrap()
    });
    static NESTED_CONTAINER: LazyLock<Selector> = LazyLock::new(|| {
        Selector::parse(
            ":scope > p, :scope > li, :scope > td, :scope > tr, :scope > dt, :scope > dd, :scope > caption, :scope > div, :scope > pre, :scope > blockquote, :scope > ul, :scope > ol, :scope > dl, :scope > table, :scope > section, :scope > article, :scope > h1, :scope > h2, :scope > h3, :scope > h4, :scope > h5, :scope > h6, :scope > header, :scope > footer, :scope > main, :scope > aside, :scope > address, :scope > figure, :scope > figcaption, :scope > nav, :scope > details, :scope > summary",
        )
        .unwrap()
    });
    static DL_SELECTOR: LazyLock<Selector> = LazyLock::new(|| Selector::parse("dl").unwrap());
    fn is_block_tag(name: &str) -> bool {
        matches!(
            name,
            "p" | "li"
                | "td"
                | "tr"
                | "dt"
                | "dd"
                | "caption"
                | "div"
                | "pre"
                | "blockquote"
                | "ul"
                | "ol"
                | "dl"
                | "table"
                | "section"
                | "article"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "header"
                | "footer"
                | "main"
                | "aside"
                | "address"
                | "figure"
                | "figcaption"
                | "nav"
                | "details"
                | "summary"
        )
    }
    fn normalize_block_lines(raw_text: &str) -> String {
        raw_text
            .split('\n')
            .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }
    fn scan_text(text: &str, e: &mut Evidence) {
        for line in text.lines() {
            for pat in PATTERNS.iter() {
                for c in pat.captures_iter(line) {
                    let m = c.get(1).unwrap();
                    if non_isbn_label_before(line, m.start()) || !bounded_match(line, m) {
                        continue;
                    }
                    let v = isbn(m.as_str());
                    if !v.is_empty() {
                        e.labelled.insert(v);
                    }
                }
            }
        }
        for c in ANY_ISBN.captures_iter(text) {
            let m = c.get(1).unwrap();
            if !bounded_match(text, m) {
                continue;
            }
            let v = isbn(m.as_str());
            if !v.is_empty() && !e.labelled.contains(&v) {
                e.isbns.insert(v);
            }
        }
    }
    static PRINT_PHRASE_EXCLUSION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:(?:not[\s-]+in|out[\s-]+of)[\s-]+print|(?:non|e)-print)\b").unwrap()
    });
    static NON_EBOOK_QUALIFIER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)\b(?:hard[- ]?(?:cover|back|bound)|soft[- ]?(?:cover|back|bound)|paper(?:[- ]?(?:back|bound))?|cloth(?:[- ]?bound)?|mass[\s-]+market|print|library\s+binding|audio(?:book|\s+cd)?|pbk|hbk|tpb|pb|hb|hc|lccn|issn|oclc|doi|library\s+of\s+congress)\b",
        )
        .unwrap()
    });
    static TRAILING_ISBN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:e[- ]?)?ISBN(?:-1[03])?\s*\)?\s*[:#]?\s*$").unwrap()
    });
    static LEADING_ISBN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^ISBN(?:-1[03])?\b\s*[:#]?\s*").unwrap());
    fn has_non_ebook_qualifier(text: &str) -> bool {
        let cleaned = PRINT_PHRASE_EXCLUSION.replace_all(text, " ");
        NON_EBOOK_QUALIFIER.is_match(&cleaned)
    }
    fn scan_dl_group(group: scraper::ElementRef<'_>, e: &mut Evidence) {
        let mut terms: Vec<String> = Vec::new();
        let mut terms_disqualified = false;
        let mut terms_mention_isbn = false;
        let mut saw_dd = false;
        for child in group.children() {
            let Some(el) = scraper::ElementRef::wrap(child) else {
                continue;
            };
            match el.value().name() {
                "div" => scan_dl_group(el, e),
                "dt" => {
                    if saw_dd {
                        terms.clear();
                        terms_disqualified = false;
                        terms_mention_isbn = false;
                        saw_dd = false;
                    }
                    let mut raw = String::new();
                    flatten_block_text(el, false, &mut raw);
                    if has_non_ebook_qualifier(&raw) {
                        terms_disqualified = true;
                    }
                    if raw.to_ascii_lowercase().contains("isbn") {
                        terms_mention_isbn = true;
                    }
                    if el.select(&NESTED_CONTAINER).next().is_some() {
                        continue;
                    }
                    let term = normalize_block_lines(&raw);
                    if !term.is_empty() && !term.contains('\n') {
                        terms.push(term);
                    }
                }
                "dd" => {
                    saw_dd = true;
                    if el.select(&NESTED_CONTAINER).next().is_some() {
                        continue;
                    }
                    let mut raw = String::new();
                    flatten_block_text(el, false, &mut raw);
                    let dd_text = normalize_block_lines(&raw);
                    if dd_text.is_empty() || dd_text.contains('\n') {
                        continue;
                    }
                    if terms_mention_isbn {
                        let prefixed = format!("ISBN {dd_text}");
                        for c in ANY_ISBN.captures_iter(&prefixed) {
                            let m = c.get(1).unwrap();
                            if !bounded_match(&prefixed, m) {
                                continue;
                            }
                            let v = isbn(m.as_str());
                            if !v.is_empty() && !e.labelled.contains(&v) {
                                e.isbns.insert(v);
                            }
                        }
                    }
                    if terms.is_empty() {
                        continue;
                    }
                    let allow_label = !terms_disqualified
                        && terms.iter().all(|t| !has_non_ebook_qualifier(t))
                        && !has_non_ebook_qualifier(&dd_text);
                    for term in &terms {
                        let combined = format!("{term} {dd_text}");
                        if allow_label {
                            let dd_body = if TRAILING_ISBN.is_match(term) {
                                LEADING_ISBN
                                    .find(&dd_text)
                                    .map_or(dd_text.as_str(), |m| &dd_text[m.end()..])
                            } else {
                                dd_text.as_str()
                            };
                            let label_combined = format!("{term} {dd_body}");
                            let dd_offset = term.len() + 1;
                            for pat in PATTERNS.iter() {
                                for c in pat.captures_iter(&label_combined) {
                                    let m = c.get(1).unwrap();
                                    // ISBNs inside `<dt>` are already scanned by `BLOCKS`; only
                                    // pair a `<dt>` label with an ISBN inside `<dd>`.
                                    if m.start() < dd_offset
                                        || non_isbn_label_before(&label_combined, m.start())
                                        || !bounded_match(&label_combined, m)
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
                        for c in ANY_ISBN.captures_iter(&combined) {
                            let m = c.get(1).unwrap();
                            if !bounded_match(&combined, m) {
                                continue;
                            }
                            let v = isbn(m.as_str());
                            if !v.is_empty() && !e.labelled.contains(&v) {
                                e.isbns.insert(v);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    fn has_direct_inline_text(el: scraper::ElementRef<'_>) -> bool {
        el.children().any(|c| match c.value() {
            scraper::Node::Text(t) => !t.trim().is_empty(),
            scraper::Node::Element(tag) if !is_block_tag(tag.name()) => {
                scraper::ElementRef::wrap(c).is_some_and(has_direct_inline_text)
            }
            _ => false,
        })
    }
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
            let is_container = matches!(
                block.value().name(),
                "body"
                    | "div"
                    | "section"
                    | "article"
                    | "header"
                    | "footer"
                    | "main"
                    | "aside"
                    | "address"
                    | "figure"
                    | "figcaption"
                    | "nav"
                    | "details"
                    | "summary"
            );
            if is_container
                && !has_direct_inline_text(block)
                && block.select(&NESTED_CONTAINER).next().is_some()
            {
                continue;
            }
            let mut raw_text = String::new();
            flatten_block_text(block, false, &mut raw_text);
            let text = normalize_block_lines(&raw_text);
            scan_text(&text, &mut e);
        }
        for dl in html.select(&DL_SELECTOR) {
            scan_dl_group(dl, &mut e);
        }
    }
    e.isbns.retain(|v| !e.labelled.contains(v));
    Ok(e)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn write_test_epub(path: &Path, copyright_xhtml: &str) {
        let mut z = ZipWriter::new(File::create(path).unwrap());
        let o = SimpleFileOptions::default();
        z.start_file("META-INF/container.xml", o).unwrap();
        z.write_all(
            br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
        )
        .unwrap();
        z.start_file("OEBPS/content.opf", o).unwrap();
        z.write_all(
            br#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Test</dc:title></metadata><manifest><item id="cp" href="copyright.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="cp"/></spine></package>"#,
        )
        .unwrap();
        z.start_file("OEBPS/copyright.xhtml", o).unwrap();
        z.write_all(copyright_xhtml.as_bytes()).unwrap();
        z.finish().unwrap();
    }

    #[test]
    fn copyright_page_scans_section_headings_and_inline_spans() {
        let dir = tempfile::tempdir().unwrap();

        let p1 = dir.path().join("section.epub");
        write_test_epub(
            &p1,
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><section epub:type="copyright-page">eBook ISBN: 978-0-15-603030-4</section></body></html>"#,
        );
        let e1 = read(&p1).unwrap();
        assert!(
            e1.labelled.contains("9780156030304"),
            "section copyright ISBN dropped: {:?}",
            e1.labelled
        );

        let p2 = dir.path().join("heading.epub");
        write_test_epub(
            &p2,
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><section><h6>eBook ISBN: 978-0-15-603030-4</h6></section></body></html>"#,
        );
        let e2 = read(&p2).unwrap();
        assert!(
            e2.labelled.contains("9780156030304"),
            "heading copyright ISBN dropped: {:?}",
            e2.labelled
        );

        let p3 = dir.path().join("inline_span.epub");
        write_test_epub(
            &p3,
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><div class="copyright"><span class="isbn">eBook ISBN: 978-0-306-40615-7</span><p>Copyright 2024</p></div></body></html>"#,
        );
        let e3 = read(&p3).unwrap();
        assert!(
            e3.labelled.contains("9780306406157"),
            "inline span copyright ISBN dropped: {:?}",
            e3.labelled
        );

        let p4 = dir.path().join("aside_sep.epub");
        write_test_epub(
            &p4,
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><div><span>eBook ISBN: 978-0-15-603030-4</span><aside>Copyright 2024</aside></div></body></html>"#,
        );
        let e4 = read(&p4).unwrap();
        assert!(
            e4.labelled.contains("9780156030304"),
            "aside boundary merged with preceding ISBN: {:?}",
            e4.labelled
        );

        let p5 = dir.path().join("dl_dt.epub");
        write_test_epub(
            &p5,
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><div><dl><dt>eBook ISBN: 978-0-15-603030-4</dt><dd>First edition</dd></dl></div></body></html>"#,
        );
        let e5 = read(&p5).unwrap();
        assert!(
            e5.labelled.contains("9780156030304"),
            "dt inside dl dropped: {:?}",
            e5.labelled
        );

        let p6 = dir.path().join("dl_pair.epub");
        write_test_epub(
            &p6,
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><dl><dt>eBook ISBN</dt><dd>978-0-15-603030-4</dd></dl></body></html>"#,
        );
        let e6 = read(&p6).unwrap();
        assert!(
            e6.labelled.contains("9780156030304"),
            "dl dt/dd pair dropped: {:?}",
            e6.labelled
        );
        assert!(
            !e6.isbns.contains("9780156030304"),
            "labelled ISBN should not duplicate in unlabelled set: {:?}",
            e6.isbns
        );

        let p7 = dir.path().join("html5_blocks.epub");
        write_test_epub(
            &p7,
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>
                <div><span>eBook ISBN: 978-0-15-603030-4</span>
                <address>123 Main St, New York</address></div>
                <div><span>Hardcover ISBN: 978-0-306-40615-7</span><figure><figcaption>(eBook)</figcaption></figure></div>
            </body></html>"#,
        );
        let e7 = read(&p7).unwrap();
        assert!(
            e7.labelled.contains("9780156030304"),
            "address boundary merged with preceding ISBN: {:?}",
            e7.labelled
        );
        assert!(
            !e7.labelled.contains("9780306406157"),
            "figure/figcaption leaked (eBook) onto hardcover ISBN: {:?}",
            e7.labelled
        );

        let p8 = dir.path().join("nested_and_multiline_dl.epub");
        write_test_epub(
            &p8,
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>
                <dl>
                    <dt>eBook Edition</dt>
                    <dd>
                        <dl>
                            <dt>Hardcover ISBN</dt>
                            <dd>978-0-306-40615-7</dd>
                            <dt>eBook ISBN</dt>
                            <dd>978-0-15-603030-4</dd>
                        </dl>
                    </dd>
                </dl>
                <dl>
                    <dt>eBook Edition</dt>
                    <dd>
                        <p>ISBN 978-0-14-044913-6 (hardcover)</p>
                    </dd>
                </dl>
                <dl>
                    <dt>eBook Edition</dt>
                    <dd>Hardcover ISBN:<br/>978-0-14-143951-8</dd>
                </dl>
            </body></html>"#,
        );
        let e8 = read(&p8).unwrap();
        assert_eq!(e8.labelled, BTreeSet::from(["9780156030304".to_owned()]));
        assert!(e8.isbns.contains("9780306406157"));
        assert!(e8.isbns.contains("9780140449136"));
        assert!(e8.isbns.contains("9780141439518"));

        let p9 = dir.path().join("dl_qualifiers.epub");
        write_test_epub(
            &p9,
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>
                <dl><div><dt>eBook ISBN</dt><dd>978-0-15-603030-4 (not in print)</dd></div></dl>
                <dl><dt>eBook ISBN</dt><dd>978-0-7432-7356-5 (out-of-print)</dd></dl>
                <dl><dt>eBook ISBN</dt><dd>978-0-14-312774-1 (print ISBN: 978-0-306-40615-7)</dd></dl>
                <dl><dt>ISBN</dt><dd>978-0-14-044913-6 (hardcover)</dd></dl>
                <dl><dt>eBook Edition</dt><dt>Hardcover<br/>ISBN</dt><dd>978-0-14-143951-8</dd></dl>
                <dl><dt>Print / eBook ISBN</dt><dd>978-0-679-78326-8</dd></dl>
                <dl><dt>eBook Edition</dt><dd>ISBN 978-0-553-21311-9 (alk. paper)</dd></dl>
                <dl><dt>eBook Edition</dt><dd>ISBN 978-0-316-76948-8 (ISBN-10: 0-316-76948-7), hardcover</dd></dl>
                <dl><dt>eBook Edition</dt><dd>ISBN 978-0-451-52493-5, pbk. ISBN 978-0-06-112008-4 (eBook)</dd></dl>
                <dl><dt>eBook Edition<br/>ISBN 978-0-374-52837-9</dt><dd>Hardcover</dd></dl>
                <dl><dt>In Print / eBook ISBN</dt><dd>978-0-452-28423-4</dd></dl>
                <dl><dt>eBook Edition</dt><dd>ISBN 978-0-262-53305-8 (paper)</dd></dl>
                <dl><dt>eBook Edition</dt><dd>ISBN 978-0-385-50420-1 (hard-cover)</dd></dl>
                <dl><dt>eBook Edition</dt><dd>ISBN 978-0-345-39180-3 (audio)</dd></dl>
                <dl><dt>eBook Edition</dt><dd>ISBN 978-0-393-31848-7 (softback)</dd></dl>
                <dl><dt>eBook Edition</dt><dd>ISBN 978-0-14-243723-0 (paperbound)</dd></dl>
                <dl><dt>eBook Edition</dt><dd>ISBN 978-0-312-42227-1 (mass-market)</dd></dl>
                <dl><dt>eBook ISBN</dt><dd>ISBN-13: 978-0-679-72020-1</dd></dl>
                <dl><dt>e-ISBN</dt><dd>ISBN-13: 978-0-679-73276-1</dd></dl>
                <dl><dt>eBook Edition</dt><dt>LCCN</dt><dd>2024000002</dd></dl>
                <dl><dt>eBook Edition</dt><dd>2024000002 (LCCN)</dd></dl>
                <dl><dt>LCCN, eBook</dt><dd>2024000002</dd></dl>
            </body></html>"#,
        );
        let e9 = read(&p9).unwrap();
        assert_eq!(
            e9.labelled,
            BTreeSet::from([
                "9780156030304".to_owned(),
                "9780743273565".to_owned(),
                "9780061120084".to_owned(),
                "9780679720201".to_owned(),
                "9780679732761".to_owned(),
            ])
        );
        for unlabelled in [
            "9780143127741",
            "9780306406157",
            "9780140449136",
            "9780141439518",
            "9780679783268",
            "9780553213119",
            "9780316769488",
            "9780451524935",
            "9780374528379",
            "9780452284234",
            "9780262533058",
            "9780385504201",
            "9780345391803",
            "9780393318487",
            "9780142437230",
            "9780312422271",
        ] {
            assert!(
                e9.isbns.contains(unlabelled),
                "expected {unlabelled} in unlabelled isbns: {:?}",
                e9.isbns
            );
        }
    }
}
