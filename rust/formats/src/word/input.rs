//! Rebuild EPUB note references from their OPC relationships before converting DOCX input.
use super::{Book, HtmlNode, R, Result, err, resolve, tag, xml_escape};
use roxmltree::Document;
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::Read,
    path::Path,
};
use zip::ZipArchive;
const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const MAX_XML: u64 = 64 * 1024 * 1024;
fn attr<'a>(n: HtmlNode<'a>, name: &str) -> Option<&'a str> {
    n.attribute((W, name)).or_else(|| n.attribute(name))
}
fn xml_file(zip: &mut ZipArchive<File>, name: &str, budget: &mut u64) -> Result<Option<String>> {
    let f = match zip.by_name(name) {
        Ok(f) => f,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(e) => return Err(err(e)),
    };
    let limit = MAX_XML.min(*budget);
    let mut b = Vec::new();
    f.take(limit + 1).read_to_end(&mut b).map_err(err)?;
    if b.len() as u64 > limit {
        return Err(format!("Word XML part exceeds limit: {name}"));
    }
    *budget -= b.len() as u64;
    Ok(Some(crate::decode_xml_text(&b, name)?))
}
#[derive(Default)]
struct Relationships {
    urls: HashMap<String, String>,
    notes: Vec<(String, String)>,
    styles: Option<String>,
}
fn relationships(
    zip: &mut ZipArchive<File>,
    part: &str,
    budget: &mut u64,
) -> Result<Relationships> {
    let (dir, file) = part.rsplit_once('/').unwrap_or(("", part));
    let mut rels = Relationships::default();
    let path = format!("{dir}/_rels/{file}.rels");
    let Some(xml) = xml_file(zip, &path, budget)? else {
        return Ok(rels);
    };
    let d = Document::parse(&xml).map_err(err)?;
    for n in d.root_element().children().filter(|n| n.is_element()) {
        let (Some(id), Some(target), Some(t)) = (
            n.attribute("Id"),
            n.attribute("Target"),
            n.attribute("Type"),
        ) else {
            continue;
        };
        let remote = n.attribute("TargetMode") == Some("External");
        let kind = t.rsplit('/').next().unwrap_or("");
        if kind == "hyperlink" && (remote || target.starts_with('#')) {
            rels.urls.insert(id.into(), target.into());
            continue;
        }
        if remote {
            continue;
        }
        let dest = if let Some(path) = target.strip_prefix('/') {
            resolve("root", path)
        } else {
            resolve(part, target)
        };
        if let Some(dest) = dest {
            if matches!(kind, "footnotes" | "endnotes") {
                rels.notes.push((kind.into(), dest));
            } else if kind == "styles" {
                rels.styles = Some(dest);
            } else if kind == "image"
                && let Some(url) = dest.strip_prefix("word/")
            {
                rels.urls.insert(id.into(), url.into());
            }
        }
    }
    Ok(rels)
}
fn heading(n: HtmlNode<'_>) -> Option<usize> {
    let style = n
        .children()
        .find(|&c| tag(c) == "pPr")?
        .children()
        .find(|&c| tag(c) == "pStyle")
        .and_then(|c| attr(c, "val"))?
        .to_ascii_lowercase();
    style
        .strip_prefix("heading")
        .unwrap_or(&style)
        .trim()
        .parse()
        .ok()
        .filter(|v| (1..=6).contains(v))
}
type Styles<'a> = HashMap<&'a str, HtmlNode<'a>>;
fn properties<'a>(node: HtmlNode<'a>, styles: &Styles<'a>, out: &mut HashMap<&'static str, bool>) {
    let props = node.children().find(|&n| tag(n) == "rPr");
    let Some(props) = props else { return };
    let style = props
        .children()
        .find(|&n| tag(n) == "rStyle")
        .and_then(|n| attr(n, "val"));
    let mut ancestors = Vec::new();
    let mut cur = style.and_then(|s| styles.get(s).copied());
    while let Some(n) = cur {
        if ancestors.contains(&n) {
            break;
        }
        ancestors.push(n);
        cur = n
            .children()
            .find(|&c| tag(c) == "basedOn")
            .and_then(|c| attr(c, "val"))
            .and_then(|s| styles.get(s).copied());
    }
    for p in ancestors
        .into_iter()
        .rev()
        .filter_map(|n| n.children().find(|&c| tag(c) == "rPr"))
        .chain(std::iter::once(props))
    {
        for el in p.children().filter(|c| c.is_element()) {
            let v = attr(el, "val");
            let label = match tag(el) {
                "b" => "strong",
                "i" => "em",
                "u" => "u",
                "strike" => "s",
                "vertAlign" => {
                    out.remove("sup");
                    out.remove("sub");
                    match v {
                        Some("superscript") => "sup",
                        Some("subscript") => "sub",
                        _ => continue,
                    }
                }
                _ => continue,
            };
            out.insert(label, !matches!(v, Some("0" | "off" | "false" | "none")));
        }
    }
}
struct Markup<'a> {
    styles: &'a Styles<'a>,
    rel: &'a Relationships,
    destinations: &'a HashMap<String, usize>,
    known: &'a HashSet<String>,
    notes_file: usize,
    section: usize,
    refs: &'a mut HashMap<String, Vec<(usize, String)>>,
}
fn address(from: usize, to: usize, id: &str) -> String {
    format!(
        "{}#{}",
        if from == to {
            String::new()
        } else {
            format!("section_{to}.html")
        },
        xml_escape(id)
    )
}
impl Markup<'_> {
    fn url(&self, rid: &str) -> Option<String> {
        let raw = self.rel.urls.get(rid)?;
        if let Some(mark) = raw.strip_prefix('#') {
            self.destinations
                .get(mark)
                .map(|&to| address(self.section, to, mark))
        } else {
            Some(xml_escape(raw))
        }
    }
    fn html(&mut self, n: HtmlNode<'_>, out: &mut String) {
        let t = tag(n);
        let mut close = String::new();
        match t {
            "pPr" | "rPr" | "sectPr" | "drawingPr" | "instrText" | "del" => return,
            "t" => {
                out.push_str(&xml_escape(n.text().unwrap_or("")));
                return;
            }
            "br" | "cr" => {
                out.push_str("<br/>");
                return;
            }
            "tab" => {
                out.push_str("&#9;");
                return;
            }
            "bookmarkStart" => {
                if let Some(id) = attr(n, "name") {
                    out.push_str(&format!(r#"<span id="{}"></span>"#, xml_escape(id)));
                }
                return;
            }
            "footnoteReference" | "endnoteReference" => {
                let Some(id) = attr(n, "id") else { return };
                let kind = t.trim_end_matches("Reference");
                let key = format!("word-{kind}-{id}");
                let refs = self.refs.entry(key.clone()).or_default();
                let rid = format!("ref-{key}-{}", refs.len() + 1);
                if self.known.contains(&key) {
                    refs.push((self.section, rid.clone()));
                    out.push_str(&format!(r#"<a id="{}" role="doc-noteref" epub:type="noteref" href="{}"><sup>{}</sup></a>"#,xml_escape(&rid),address(self.section,self.notes_file,&key),xml_escape(id)));
                }
                return;
            }
            "footnoteRef" | "endnoteRef" => return,
            "drawing" => {
                if let Some(click) = n.descendants().find(|&c| tag(c) == "hlinkClick")
                    && let Some(dest) = click.attribute((R, "id")).and_then(|rid| self.url(rid))
                {
                    let title = click
                        .attribute("tooltip")
                        .map(|s| format!(r#" title="{}""#, xml_escape(s)))
                        .unwrap_or_default();
                    out.push_str(&format!(r#"<a href="{dest}"{title}>"#));
                    close = "</a>".into();
                }
            }
            "hyperlink" => {
                let internal = attr(n, "anchor").and_then(|a| {
                    self.destinations
                        .get(a)
                        .map(|&to| address(self.section, to, a))
                });
                let dest = n
                    .attribute((R, "id"))
                    .and_then(|rid| self.url(rid))
                    .or(internal);
                if let Some(dest) = dest {
                    let title = attr(n, "tooltip")
                        .map(|s| format!(r#" title="{}""#, xml_escape(s)))
                        .unwrap_or_default();
                    out.push_str(&format!(r#"<a href="{dest}"{title}>"#));
                    close = "</a>".into();
                }
            }
            "fldSimple" => {
                let inst = attr(n, "instr").unwrap_or("");
                let mut it = inst.split_ascii_whitespace();
                if it.next().is_some_and(|s| s.eq_ignore_ascii_case("NOTEREF"))
                    && let Some(mark) = it.next()
                    && let Some(&to) = self.destinations.get(mark)
                {
                    out.push_str(&format!(
                        r#"<a role="doc-link" href="{}">"#,
                        address(self.section, to, mark)
                    ));
                    close = "</a>".into();
                }
            }
            "blip" => {
                if let Some(url) = n
                    .attribute((R, "embed"))
                    .and_then(|id| self.rel.urls.get(id))
                {
                    out.push_str(&format!(r#"<img src="{}" alt=""/>"#, xml_escape(url)));
                }
                return;
            }
            "r" => {
                let mut props = HashMap::new();
                properties(n, self.styles, &mut props);
                for label in ["strong", "em", "u", "s", "sup", "sub"] {
                    if props.get(label) == Some(&true) {
                        out.push_str(&format!("<{label}>"));
                        close.insert_str(0, &format!("</{label}>"));
                    }
                }
            }
            "p" => {
                let h = heading(n)
                    .map(|i| format!("h{i}"))
                    .unwrap_or_else(|| "p".into());
                out.push_str(&format!("<{h}>"));
                close = format!("</{h}>");
            }
            "tbl" | "tr" | "tc" => {
                let h = match t {
                    "tbl" => "table",
                    "tc" => "td",
                    _ => "tr",
                };
                out.push_str(&format!("<{h}>"));
                close = format!("</{h}>");
            }
            _ => {}
        }
        for child in n.children().filter(|n| n.is_element()) {
            self.html(child, out)
        }
        out.push_str(&close);
    }
}
pub(crate) fn open(path: &Path) -> Result<Book> {
    let baseline = Book::from_file(path).map_err(err)?;
    let mut zip = ZipArchive::new(File::open(path).map_err(err)?).map_err(err)?;
    let mut budget = 192 * 1024 * 1024;
    let main = "word/document.xml";
    let rel = relationships(&mut zip, main, &mut budget)?;
    let source = xml_file(&mut zip, main, &mut budget)?.ok_or("Missing Word document")?;
    if rel.notes.is_empty()
        && !source.contains("hyperlink")
        && !source.contains("<w:tbl")
        && !source.contains("<tbl")
    {
        return Ok(baseline);
    }
    let doc = ebook_rs::dom::parse_xml_document(&source)?;
    let body = doc
        .descendants()
        .find(|&n| tag(n) == "body")
        .ok_or("Missing Word document body")?;
    let mut sections = vec![Vec::new()];
    let mut labels = vec![baseline.metadata().title.clone()];
    let mut destinations = HashMap::new();
    for block in body
        .children()
        .filter(|n| n.is_element() && tag(*n) != "sectPr")
    {
        if tag(block) == "p" && heading(block).is_some_and(|i| i <= 3) {
            let label = block
                .descendants()
                .filter(|&n| tag(n) == "t")
                .filter_map(|n| n.text())
                .collect::<String>();
            if !sections.last().unwrap().is_empty() {
                sections.push(Vec::new());
                labels.push(label);
            } else {
                *labels.last_mut().unwrap() = label;
            }
        }
        let idx = sections.len() - 1;
        for m in block.descendants().filter(|&n| tag(n) == "bookmarkStart") {
            if let Some(id) = attr(m, "name") {
                destinations.insert(id.into(), idx);
            }
        }
        sections[idx].push(block);
    }
    let ni = sections.len();
    let styles_xml = if let Some(path) = &rel.styles {
        xml_file(&mut zip, path, &mut budget)?
    } else {
        None
    };
    let styles_doc = styles_xml
        .as_deref()
        .map(ebook_rs::dom::parse_xml_document)
        .transpose()?;
    let styles: Styles = styles_doc
        .iter()
        .flat_map(|d| d.root_element().children())
        .filter_map(|n| attr(n, "styleId").map(|id| (id, n)))
        .collect();
    let mut note_parts = Vec::new();
    for (kind, path) in &rel.notes {
        if let Some(part) = xml_file(&mut zip, path, &mut budget)? {
            note_parts.push((
                kind.trim_end_matches('s'),
                part,
                relationships(&mut zip, path, &mut budget)?,
            ));
        }
    }
    let note_docs: Vec<_> = note_parts
        .iter()
        .map(|(_, s, _)| ebook_rs::dom::parse_xml_document(s))
        .collect::<std::result::Result<_, _>>()?;
    let mut notes = Vec::new();
    let mut known = HashSet::new();
    for ((kind, _, rels), d) in note_parts.iter().zip(&note_docs) {
        for n in d
            .root_element()
            .children()
            .filter(|n| tag(*n) == *kind && attr(*n, "type").is_none())
        {
            if let Some(id) = attr(n, "id") {
                let key = format!("word-{kind}-{id}");
                known.insert(key.clone());
                notes.push((kind, key, n, rels));
            }
        }
    }
    let mut refs = HashMap::new();
    let mut html = Vec::new();
    for (i, blocks) in sections.iter().enumerate() {
        let mut out = String::new();
        let mut m = Markup {
            styles: &styles,
            rel: &rel,
            destinations: &destinations,
            known: &known,
            notes_file: ni,
            section: i,
            refs: &mut refs,
        };
        for &n in blocks {
            m.html(n, &mut out)
        }
        html.push(out);
    }
    if !notes.is_empty() {
        let mut out = String::new();
        for (kind, key, n, rels) in notes {
            let Some(calls) = refs.get(&key) else {
                continue;
            };
            let backs = calls
                .iter()
                .map(|(sec, id)| {
                    format!(
                        r#"<a role="doc-backlink" href="{}">↩</a>"#,
                        address(ni, *sec, id)
                    )
                })
                .collect::<String>();
            out.push_str(&format!(
                r#"<aside role="doc-{kind}" epub:type="{kind}" id="{}">"#,
                xml_escape(&key)
            ));
            Markup {
                styles: &styles,
                rel: rels,
                destinations: &destinations,
                known: &known,
                notes_file: ni,
                section: ni,
                refs: &mut refs,
            }
            .html(n, &mut out);
            out.push_str(&backs);
            out.push_str("</aside>");
        }
        if !out.is_empty() {
            labels.push("Notes".into());
            html.push(out);
        }
    }
    let mut archive = ebook_rs::EpubArchive::empty();
    let mut manifest = String::new();
    let mut spine = String::new();
    let mut toc = String::new();
    for (i, chapter) in html.iter().enumerate() {
        let href = format!("section_{i}.html");
        let label = xml_escape(&labels[i]);
        archive.insert(&href,format!(r#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><head><title>{label}</title></head><body>{chapter}</body></html>"#).into_bytes());
        manifest.push_str(&format!(
            r#"<item id="c{i}" href="{href}" media-type="application/xhtml+xml"/>"#
        ));
        spine.push_str(&format!(r#"<itemref idref="c{i}"/>"#));
        toc.push_str(&format!(r#"<li><a href="{href}">{label}</a></li>"#));
    }
    for (i, (name, data)) in baseline
        .archive()
        .files()
        .iter()
        .filter(|(k, _)| k.starts_with("media/"))
        .enumerate()
    {
        let ext = name.rsplit('.').next().unwrap_or("");
        let mime = match ext.to_ascii_lowercase().as_str() {
            "jpg" | "jpeg" => "image/jpeg",
            "png" => "image/png",
            "gif" => "image/gif",
            "svg" => "image/svg+xml",
            "webp" => "image/webp",
            "bmp" => "image/bmp",
            "tif" | "tiff" => "image/tiff",
            _ => "application/octet-stream",
        };
        archive.insert(name, data.clone());
        manifest.push_str(&format!(
            r#"<item id="m{i}" href="{}" media-type="{mime}"/>"#,
            xml_escape(name)
        ));
    }
    let title = xml_escape(&baseline.metadata().title);
    let authors = baseline
        .metadata()
        .creators
        .iter()
        .map(|v| format!("<dc:creator>{}</dc:creator>", xml_escape(v)))
        .collect::<String>();
    archive.insert("META-INF/container.xml",br#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#.to_vec());
    archive.insert("nav.xhtml",format!(r#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><head><title>{title}</title></head><body><nav epub:type="toc"><ol>{toc}</ol></nav></body></html>"#).into_bytes());
    archive.insert("book.opf",format!(r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>{title}</dc:title>{authors}<dc:language>en</dc:language></metadata><manifest><item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>{manifest}</manifest><spine>{spine}</spine></package>"#).into_bytes());
    let mut book = Book::from_archive_with_passphrase(archive, None).map_err(err)?;
    book.opf_mut().metadata = baseline.metadata().clone();
    Ok(book)
}
