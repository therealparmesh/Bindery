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
    let mut prefix = text[..start]
        .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ':' | '#' | '-' | '.'));
    let mut saw_control_or_num = false;
    for _ in 0..4 {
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
                    | "aside" | "caption" | "blockquote" | "pre" | "hr" => Some('\n'),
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
            "p,li,td,tr,dt,dd,caption,div,pre,blockquote,section,article,h1,h2,h3,h4,h5,h6,header,footer,main,aside,body",
        )
        .unwrap()
    });
    static NESTED_CONTAINER: LazyLock<Selector> = LazyLock::new(|| {
        Selector::parse(
            ":scope > p, :scope > li, :scope > td, :scope > tr, :scope > dt, :scope > dd, :scope > caption, :scope > div, :scope > pre, :scope > blockquote, :scope > ul, :scope > ol, :scope > dl, :scope > table, :scope > section, :scope > article, :scope > h1, :scope > h2, :scope > h3, :scope > h4, :scope > h5, :scope > h6, :scope > header, :scope > footer, :scope > main, :scope > aside",
        )
        .unwrap()
    });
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
        )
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
                "body" | "div" | "section" | "article" | "header" | "footer" | "main" | "aside"
            );
            if is_container
                && !has_direct_inline_text(block)
                && block.select(&NESTED_CONTAINER).next().is_some()
            {
                continue;
            }
            let mut raw_text = String::new();
            flatten_block_text(block, false, &mut raw_text);
            let text = raw_text
                .split('\n')
                .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|line| !line.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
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
    }
}
