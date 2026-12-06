//! Native Word note parts, repeat-reference fields and package-scoped hyperlinks.
pub(super) mod input;
mod notes;
mod render;
use crate::metadata::resolve;
use ebook_rs::{
    Book,
    dom::{DomNode, EbookDomTree, decode_html_entities, xml_escape},
};
use roxmltree::{Document, Node};
use std::{
    collections::{BTreeMap, HashMap},
    io::{Cursor, Read, Write},
    path::Path,
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PKG: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
type HtmlNode<'a> = Node<'a, 'a>;
type Parts = BTreeMap<String, Vec<u8>>;
type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DocxNotes {
    #[default]
    Footnotes,
    Endnotes,
    Links,
}
impl DocxNotes {
    fn kind(self) -> &'static str {
        if self == Self::Endnotes {
            "endnote"
        } else {
            "footnote"
        }
    }
    fn style(self) -> &'static str {
        if self == Self::Endnotes {
            "EndnoteReference"
        } else {
            "FootnoteReference"
        }
    }
}
pub fn convert_docx(source: &Path, destination: &Path, mode: DocxNotes) -> Result<()> {
    let ext = crate::format(source)?;
    if matches!(ext.as_str(), "epub" | "kepub") {
        crate::metadata::check_epub_content(source)?;
    }
    let book = crate::open_book(source, &ext)?;
    let bytes = encode(&book, mode)?;
    let folder = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut t = tempfile::NamedTempFile::new_in(folder).map_err(err)?;
    t.write_all(&bytes).map_err(err)?;
    t.persist(destination).map_err(err)?;
    Ok(())
}
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn tag(n: HtmlNode<'_>) -> &str {
    n.tag_name().name()
}
fn xml_html(raw: &str) -> String {
    if Document::parse(raw).is_ok() {
        return raw.into();
    }
    // HTML inputs can contain unclosed void tags, unbound epub:type and named entities.
    fn node(n: &DomNode, out: &mut String) {
        match n {
            DomNode::Text(t) => out.push_str(&xml_escape(&decode_html_entities(t))),
            DomNode::Comment(_) => {}
            DomNode::Element {
                tag_name,
                attributes,
                children,
            } => {
                let tag = tag_name.replace(':', "_");
                let valid = |s: &str| {
                    s.chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                        && s.chars()
                            .all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c))
                };
                if !valid(&tag) {
                    for child in children {
                        node(child, out);
                    }
                    return;
                }
                out.push_str(&format!("<{tag}"));
                for (k, v) in attributes {
                    let k = k.replace(':', "_");
                    if valid(&k) && !k.starts_with("xmlns") {
                        out.push_str(&format!(
                            " {k}=\"{}\"",
                            xml_escape(&decode_html_entities(v))
                        ))
                    }
                }
                out.push('>');
                for c in children {
                    node(c, out)
                }
                out.push_str(&format!("</{tag}>"));
            }
        }
    }
    let mut out = "<root>".to_owned();
    for n in &EbookDomTree::parse(raw).root_nodes {
        node(n, &mut out)
    }
    out.push_str("</root>");
    out
}
struct Model<'a> {
    roots: Vec<HtmlNode<'a>>,
    links: Vec<HtmlNode<'a>>,
    section: HashMap<HtmlNode<'a>, usize>,
    paths: Vec<String>,
    ids: HashMap<(usize, String), HtmlNode<'a>>,
    marks: HashMap<HtmlNode<'a>, usize>,
    rules: Vec<Vec<(String, String)>>,
}
impl<'a> Model<'a> {
    fn new(docs: &'a [Document<'a>], book: &Book) -> Self {
        let mut m = Self {
            roots: vec![],
            links: vec![],
            section: HashMap::new(),
            paths: vec![],
            ids: HashMap::new(),
            marks: HashMap::new(),
            rules: vec![],
        };
        for (i, d) in docs.iter().enumerate() {
            let root = d
                .descendants()
                .find(|&n| tag(n) == "body")
                .unwrap_or(d.root_element());
            m.roots.push(root);
            let path = &book.sections()[i].full_path;
            m.paths.push(path.clone());
            m.section.insert(d.root(), i);
            let mut css = String::new();
            for n in d.descendants().filter(|n| n.is_element()) {
                if tag(n) == "style" {
                    css.push_str(n.text().unwrap_or(""));
                    css.push('\n');
                }
                if tag(n) == "link"
                    && n.attribute("rel")
                        .is_some_and(|s| s.eq_ignore_ascii_case("stylesheet"))
                    && let Some(p) = n.attribute("href").and_then(|h| resolve(path, h))
                    && let Ok(s) = book.archive().read_string(&p)
                {
                    css.push_str(&s);
                    css.push('\n');
                }
            }
            let mut rules = Vec::new();
            for block in css.split('}') {
                if let Some((selectors, decl)) = block.split_once('{') {
                    for s in selectors.split(',') {
                        rules.push((s.trim().to_string(), decl.to_string()));
                    }
                }
            }
            m.rules.push(rules);
            m.ids.insert((i, String::new()), root);
            for n in root.descendants().filter(|n| n.is_element()) {
                if let Some(id) = n
                    .attribute("id")
                    .or_else(|| (tag(n) == "a").then(|| n.attribute("name")).flatten())
                {
                    m.ids.entry((i, id.into())).or_insert(n);
                }
                if tag(n) == "a" && n.attribute("href").is_some() {
                    m.links.push(n)
                }
            }
        }
        for target in m
            .links
            .iter()
            .filter_map(|&a| m.destination(a))
            .collect::<Vec<_>>()
        {
            let id = m.marks.len() + 1;
            m.marks.entry(target).or_insert(id);
        }
        m
    }
    fn index(&self, n: HtmlNode<'_>) -> usize {
        self.section[&n.document().root()]
    }
    fn destination(&self, n: HtmlNode<'a>) -> Option<HtmlNode<'a>> {
        let href = n.attribute("href")?;
        if href.is_empty() || href.starts_with("//") || href.split(['#', '/']).next()?.contains(':')
        {
            return None;
        }
        let (file, frag) = href.split_once('#').unwrap_or((href, ""));
        let i = self.index(n);
        let dest = if file.is_empty() {
            i
        } else {
            let p = resolve(&self.paths[i], file)?;
            self.paths.iter().position(|s| s == &p)?
        };
        let frag = percent_encoding::percent_decode_str(frag).decode_utf8_lossy();
        self.ids.get(&(dest, frag.into_owned())).copied()
    }
    fn has_style(&self, n: HtmlNode<'_>, prop: &str, values: &[&str]) -> bool {
        fn property<'a>(css: &'a str, prop: &str) -> Option<&'a str> {
            css.split(';')
                .filter_map(|d| d.split_once(':'))
                .rev()
                .find(|(k, _)| k.trim().eq_ignore_ascii_case(prop))
                .map(|(_, v)| v.trim().trim_end_matches("!important").trim())
        }
        let matches = |s: &str| {
            if let Some((t, class)) = s.split_once('.') {
                (t.is_empty() || t == tag(n))
                    && n.attribute("class")
                        .is_some_and(|c| c.split_whitespace().any(|v| v == class))
            } else if let Some(id) = s.strip_prefix('#') {
                n.attribute("id") == Some(id)
            } else {
                s == tag(n)
            }
        };
        property(n.attribute("style").unwrap_or(""), prop)
            .or_else(|| {
                self.rules[self.index(n)]
                    .iter()
                    .rev()
                    .filter(|(s, _)| matches(s))
                    .find_map(|(_, v)| property(v, prop))
            })
            .is_some_and(|v| values.iter().any(|s| v.eq_ignore_ascii_case(s)))
    }
    fn hidden(&self, n: HtmlNode<'_>) -> bool {
        n.attribute("hidden").is_some()
            || self.has_style(n, "display", &["none"])
            || self.has_style(n, "visibility", &["hidden", "collapse"])
    }
}
fn unzip(bytes: Vec<u8>) -> Result<Parts> {
    let mut zip = ZipArchive::new(Cursor::new(bytes)).map_err(err)?;
    let mut parts = Parts::new();
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).map_err(err)?;
        let mut buf = vec![];
        f.read_to_end(&mut buf).map_err(err)?;
        parts.insert(f.name().map_err(err)?.into_owned(), buf);
    }
    Ok(parts)
}
pub(super) fn pack(parts: Parts) -> Result<Vec<u8>> {
    let mut z = ZipWriter::new(Cursor::new(vec![]));
    for (n, b) in parts {
        z.start_file(n, SimpleFileOptions::default()).map_err(err)?;
        z.write_all(&b).map_err(err)?;
    }
    Ok(z.finish().map_err(err)?.into_inner())
}
fn append(parts: &mut Parts, path: &str, closing: &str, extra: &str) -> Result<()> {
    let mut xml = String::from_utf8(
        parts
            .remove(path)
            .ok_or_else(|| format!("Missing {path}"))?,
    )
    .map_err(err)?;
    let pos = xml
        .rfind(closing)
        .ok_or_else(|| format!("Malformed {path}"))?;
    xml.insert_str(pos, extra);
    parts.insert(path.into(), xml.into_bytes());
    Ok(())
}
const DEFAULT_SECT_PR_BODY: &str = r#"<w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>"#;

fn normalize_docx_document(xml: &str) -> Result<String> {
    let doc = Document::parse(xml).map_err(err)?;
    let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    for node in doc.descendants().filter(|n| n.is_element()) {
        if tag(node) == "tbl" {
            let has_tbl_pr = node.children().any(|c| c.is_element() && tag(c) == "tblPr");
            let has_tbl_grid = node
                .children()
                .any(|c| c.is_element() && tag(c) == "tblGrid");
            if !has_tbl_pr || !has_tbl_grid {
                let mut max_cols = 0usize;
                for tr in node
                    .children()
                    .filter(|c| c.is_element() && tag(*c) == "tr")
                {
                    let mut cols = 0usize;
                    for tc in tr.children().filter(|c| c.is_element() && tag(*c) == "tc") {
                        let span = tc
                            .children()
                            .find(|c| c.is_element() && tag(*c) == "tcPr")
                            .and_then(|pr| {
                                pr.children()
                                    .find(|c| c.is_element() && tag(*c) == "gridSpan")
                            })
                            .and_then(|gs| {
                                gs.attributes()
                                    .find(|a| a.name() == "val")
                                    .and_then(|a| a.value().trim().parse::<usize>().ok())
                            })
                            .filter(|&n| n > 0)
                            .unwrap_or(1);
                        cols += span;
                    }
                    max_cols = max_cols.max(cols);
                }
                let cols = max_cols.max(1);
                let col_w = (9360 / cols).max(720);
                let mut grid = String::from("<w:tblGrid>");
                for _ in 0..cols {
                    grid.push_str(&format!(r#"<w:gridCol w:w="{col_w}"/>"#));
                }
                grid.push_str("</w:tblGrid>");
                if !has_tbl_pr {
                    let open_end = xml[node.range().start..]
                        .find('>')
                        .map(|i| node.range().start + i + 1);
                    if let Some(pos) = open_end {
                        let mut insert =
                            String::from(r#"<w:tblPr><w:tblW w:w="0" w:type="auto"/></w:tblPr>"#);
                        if !has_tbl_grid {
                            insert.push_str(&grid);
                        }
                        edits.push((pos..pos, insert));
                    }
                } else if !has_tbl_grid
                    && let Some(tbl_pr) = node
                        .children()
                        .find(|c| c.is_element() && tag(*c) == "tblPr")
                {
                    let pos = tbl_pr.range().end;
                    edits.push((pos..pos, grid));
                }
            }
        } else if tag(node) == "sectPr" {
            let has_pg_sz = node.children().any(|c| c.is_element() && tag(c) == "pgSz");
            if !has_pg_sz {
                let raw = &xml[node.range()];
                if raw.ends_with("/>") {
                    let inner = raw.trim_end_matches("/>");
                    edits.push((
                        node.range(),
                        format!("{inner}>{DEFAULT_SECT_PR_BODY}</w:sectPr>"),
                    ));
                } else if let Some(close) = raw.rfind("</") {
                    let pos = node.range().start + close;
                    edits.push((pos..pos, DEFAULT_SECT_PR_BODY.to_string()));
                }
            }
        }
    }
    if edits.is_empty() {
        return Ok(xml.to_string());
    }
    edits.sort_unstable_by_key(|(r, _)| std::cmp::Reverse(r.start));
    let mut out = xml.to_string();
    for (range, replacement) in edits {
        out.replace_range(range, &replacement);
    }
    Ok(out)
}

fn normalize_docx_bytes(bytes: Vec<u8>) -> Result<Vec<u8>> {
    let mut parts = unzip(bytes)?;
    let Some(doc_bytes) = parts.get("word/document.xml") else {
        return pack(parts);
    };
    let xml = String::from_utf8(doc_bytes.clone()).map_err(err)?;
    let normalized = normalize_docx_document(&xml)?;
    if normalized != xml {
        parts.insert("word/document.xml".into(), normalized.into_bytes());
    }
    pack(parts)
}

pub(super) fn encode(book: &Book, mode: DocxNotes) -> Result<Vec<u8>> {
    let base = book.export_docx_bytes().map_err(err)?;
    if !book
        .sections()
        .iter()
        .any(|s| s.raw_html.to_ascii_lowercase().contains("<a"))
    {
        return normalize_docx_bytes(base);
    }
    let sources: Vec<_> = book
        .sections()
        .iter()
        .map(|s| xml_html(&s.raw_html))
        .collect();
    let docs: Vec<_> = sources
        .iter()
        .map(|s| Document::parse(s).map_err(err))
        .collect::<Result<_>>()?;
    let model = Model::new(&docs, book);
    if model.links.is_empty() {
        return normalize_docx_bytes(base);
    }
    let notes = if mode == DocxNotes::Links {
        notes::Notes::default()
    } else {
        model.detect()
    };
    let mut parts = unzip(base)?;
    let old = String::from_utf8(parts["word/document.xml"].clone()).map_err(err)?;
    let doc = Document::parse(&old).map_err(err)?;
    let body = doc
        .descendants()
        .find(|&n| tag(n) == "body")
        .ok_or("Missing DOCX body")?;
    let mut writer = render::Renderer::new(&model, &notes, mode, book, &parts, &old)?;
    for &n in &model.roots {
        writer.render(n);
        writer.flush();
    }
    let mut body_xml = format!("<w:body>{}", std::mem::take(&mut writer.blocks));
    let endnotes = mode == DocxNotes::Endnotes && !notes.items.is_empty();
    if endnotes {
        body_xml.push_str(&format!(
            r#"<w:sectPr><w:endnotePr><w:numFmt w:val="decimal"/></w:endnotePr>{DEFAULT_SECT_PR_BODY}</w:sectPr></w:body>"#
        ));
    } else {
        body_xml.push_str(&format!(
            "<w:sectPr>{DEFAULT_SECT_PR_BODY}</w:sectPr></w:body>"
        ));
    }
    let mut xml = old.clone();
    xml.replace_range(body.range(), &body_xml);
    let mut document_rels = std::mem::take(&mut writer.relationships);
    let kind = mode.kind();
    let mut note_part = None;
    if !notes.items.is_empty() {
        let decl = &old[doc.root_element().range().start
            ..old.find("<w:body").ok_or("Invalid generated DOCX")?];
        let mut xml = decl.replacen("w:document", &format!("w:{kind}s"), 1);
        xml.push_str(&format!(r#"<w:{kind} w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:{kind}><w:{kind} w:type="continuationSeparator" w:id="0"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:{kind}>"#));
        for (i, &n) in notes.items.iter().enumerate() {
            xml.push_str(&format!("<w:{kind} w:id=\"{}\">", i + 1));
            writer.note(n);
            xml.push_str(&std::mem::take(&mut writer.blocks));
            xml.push_str(&format!("</w:{kind}>"));
        }
        xml.push_str(&format!("</w:{kind}s>"));
        note_part = Some((xml, std::mem::take(&mut writer.relationships)));
        document_rels.push_str(&format!(
            r#"<Relationship Id="rCalibreNotes" Type="{R}/{kind}s" Target="{kind}s.xml"/>"#
        ));
    }
    drop(writer);
    if let Some((xml, rels)) = note_part {
        parts.insert(format!("word/{kind}s.xml"), xml.into_bytes());
        if !rels.is_empty() {
            parts.insert(
                format!("word/_rels/{kind}s.xml.rels"),
                format!(r#"<Relationships xmlns="{PKG}">{rels}</Relationships>"#).into_bytes(),
            );
        }
        append(
            &mut parts,
            "[Content_Types].xml",
            "</Types>",
            &format!(
                r#"<Override PartName="/word/{kind}s.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.{kind}s+xml"/>"#
            ),
        )?;
        append(
            &mut parts,
            "word/styles.xml",
            "</w:styles>",
            &format!(
                r#"<w:style w:type="character" w:styleId="{}"><w:name w:val="{kind} reference"/><w:rPr><w:vertAlign w:val="superscript"/></w:rPr></w:style>"#,
                mode.style()
            ),
        )?;
    }
    parts.insert("word/document.xml".into(), xml.into_bytes());
    append(
        &mut parts,
        "word/_rels/document.xml.rels",
        "</Relationships>",
        &document_rels,
    )?;
    pack(parts)
}

/// HTMLZ combines spine items into one HTML file. Original relative chapter
/// filenames must therefore become fragment links, including note backlinks.
pub(super) fn flatten_links(book: &mut Book) -> Result<()> {
    use std::collections::HashSet;
    if book.sections().len() < 2
        || !book
            .sections()
            .iter()
            .any(|s| s.raw_html.to_ascii_lowercase().contains("<a"))
    {
        return Ok(());
    }
    let sources: Vec<_> = book
        .sections()
        .iter()
        .map(|s| xml_html(&s.raw_html))
        .collect();
    let docs: Vec<_> = sources
        .iter()
        .map(|s| Document::parse(s).map_err(err))
        .collect::<Result<_>>()?;
    let m = Model::new(&docs, book);
    let mut used: HashSet<String> = (0..docs.len()).map(|i| format!("sec_{i}")).collect();
    let mut mapping = HashMap::new();
    let mut edits = vec![Vec::new(); docs.len()];
    for (i, root) in m.roots.iter().enumerate() {
        for n in root.descendants().filter(|n| n.is_element()) {
            if n == *root {
                mapping.insert(n, format!("sec_{i}"));
                continue;
            }
            let Some(attr) = n
                .attribute_node("id")
                .or_else(|| (tag(n) == "a").then(|| n.attribute_node("name")).flatten())
            else {
                continue;
            };
            let mut id = attr.value().to_owned();
            if !used.insert(id.clone()) {
                let mut j = 0;
                loop {
                    let candidate = format!("section_{i}_{}_{}", attr.value(), j);
                    if used.insert(candidate.clone()) {
                        id = candidate;
                        break;
                    }
                    j += 1;
                }
                edits[i].push((attr.range_value(), xml_escape(&id)));
            }
            mapping.insert(n, id);
        }
    }
    for &link in &m.links {
        let Some(target) = m.destination(link).and_then(|n| mapping.get(&n)) else {
            continue;
        };
        let value = format!("#{target}");
        let attr = link.attribute_node("href").unwrap();
        if attr.value() != value {
            edits[m.index(link)].push((attr.range_value(), xml_escape(&value)));
        }
    }
    for (i, mut changes) in edits.into_iter().enumerate() {
        if changes.is_empty() {
            continue;
        }
        changes.sort_unstable_by_key(|(range, _)| std::cmp::Reverse(range.start));
        let mut html = sources[i].clone();
        for (range, replacement) in changes {
            html.replace_range(range, &replacement);
        }
        book.sections_mut()[i].raw_html = html;
    }
    Ok(())
}
