//! Edit FictionBook's description and referenced artwork without serializing its prose.
use crate::metadata::{BookMetadata, decode_xml, save_edited};
use base64::{Engine, engine::general_purpose::STANDARD};
use ebook_rs::dom::xml_escape;
use roxmltree::{Document, Node};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{Read, Write},
    path::Path,
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

type Result<T> = std::result::Result<T, String>;

const XL: &str = "http://www.w3.org/1999/xlink";
const LIMIT: u64 = 256 * 1024 * 1024;

type Fb2Source = (Vec<u8>, Option<(ZipArchive<File>, String)>);

fn input(path: &Path) -> Result<Fb2Source> {
    let mut f = File::open(path).map_err(err)?;
    let mut header = [0; 4];
    let zipped = f.read(&mut header).map_err(err)? == 4 && &header == b"PK\x03\x04";
    if !zipped {
        if f.metadata().map_err(err)?.len() > LIMIT {
            return Err("FictionBook exceeds the edit size limit".into());
        }
        return Ok((fs::read(path).map_err(err)?, None));
    }
    let mut z = ZipArchive::new(f).map_err(err)?;
    let mut list = Vec::new();
    for i in 0..z.len() {
        let member = z.by_index(i).map_err(err)?;
        if !member.is_dir() {
            list.push(member.name().map_err(err)?.into_owned());
        }
    }
    let name = list
        .iter()
        .find(|s| s.to_ascii_lowercase().ends_with(".fb2"))
        .or(list.first())
        .cloned()
        .ok_or("Empty FictionBook archive")?;
    let bytes = crate::metadata::entry(&mut z, &name, LIMIT)?;
    Ok((bytes, Some((z, name))))
}
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn child<'a>(n: Node<'a, 'a>, name: &str) -> Option<Node<'a, 'a>> {
    n.children().find(|v| {
        v.tag_name().name() == name && v.tag_name().namespace() == n.tag_name().namespace()
    })
}
fn named<'a>(n: Node<'a, 'a>, name: &'a str) -> impl Iterator<Item = Node<'a, 'a>> {
    n.children().filter(move |v| {
        v.tag_name().name() == name && v.tag_name().namespace() == n.tag_name().namespace()
    })
}
fn value(n: Node<'_, '_>) -> String {
    n.descendants()
        .filter(Node::is_text)
        .filter_map(|a| a.text())
        .collect::<String>()
        .trim()
        .to_string()
}
fn root<'a>(d: &'a Document<'a>) -> Result<Node<'a, 'a>> {
    let r = d.root_element();
    if r.tag_name().name() != "FictionBook" {
        Err("Missing FictionBook root".into())
    } else {
        Ok(r)
    }
}
fn cover_id<'a>(ti: Node<'a, 'a>) -> Option<&'a str> {
    child(child(ti, "coverpage")?, "image")?
        .attribute((XL, "href"))?
        .strip_prefix('#')
}
pub(crate) fn read(path: &Path) -> Result<BookMetadata> {
    let (bytes, _) = input(path)?;
    let (xml, _) = decode_xml(&bytes, "FictionBook")?;
    let doc = Document::parse(&xml).map_err(err)?;
    let r = root(&doc)?;
    let mut m = BookMetadata::default();
    let desc = child(r, "description");
    let ti = desc.and_then(|s| child(s, "title-info"));
    let src = desc.and_then(|s| child(s, "src-title-info"));
    let pi = desc.and_then(|s| child(s, "publish-info"));
    let first = |nodes: &[Option<Node<'_, '_>>], tag: &str| {
        nodes
            .iter()
            .flatten()
            .find_map(|s| child(*s, tag).map(value).filter(|v| !v.is_empty()))
    };
    m.title = first(&[ti, pi, src], "book-title").unwrap_or_else(|| {
        path.file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    });
    for s in [ti, src, desc.and_then(|s| child(s, "document-info"))]
        .into_iter()
        .flatten()
    {
        m.authors = named(s, "author")
            .filter_map(|a| {
                let name = ["first-name", "middle-name", "last-name"]
                    .into_iter()
                    .filter_map(|k| child(a, k))
                    .map(value)
                    .filter(|v| !v.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                if name.is_empty() {
                    child(a, "nickname").map(value)
                } else {
                    Some(name)
                }
            })
            .filter(|v| !v.is_empty())
            .collect();
        if !m.authors.is_empty() {
            break;
        }
    }
    if m.authors.is_empty() {
        m.authors.push("Unknown".into())
    }
    m.comments = first(&[ti, src], "annotation");
    m.publisher = first(&[pi], "publisher");
    if let Some(y) =
        first(&[pi], "year").filter(|s| s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()))
    {
        m.pubdate = Some(format!("{y}-{}-15", chrono::Utc::now().format("%m")));
    }
    if let Some(l) = first(&[ti], "lang") {
        m.languages
            .push(crate::languages::canonical(&l).unwrap_or(&l).to_owned());
    }
    if let Some(id) = first(&[pi], "isbn") {
        let cleaned = id.split(',').next().unwrap_or_default().trim();
        if !cleaned.is_empty() {
            m.identifiers.insert("isbn".into(), cleaned.into());
        }
    }
    for s in [ti, src].into_iter().flatten() {
        m.tags = named(s, "genre")
            .map(value)
            .filter(|v| !v.is_empty())
            .collect();
        if !m.tags.is_empty() {
            break;
        }
    }
    if let Some(seq) = [ti, pi]
        .into_iter()
        .flatten()
        .find_map(|s| child(s, "sequence"))
    {
        m.series = seq.attribute("name").map(str::to_owned);
        m.series_index = seq.attribute("number").and_then(|s| {
            s.split_whitespace()
                .take(2)
                .collect::<Vec<_>>()
                .join(".")
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
        });
    }
    if let Some(id) = [ti, src].into_iter().flatten().find_map(cover_id)
        && let Some(bin) = named(r, "binary").find(|v| v.attribute("id") == Some(id))
    {
        let bytes = value(bin)
            .bytes()
            .filter(|b| !b.is_ascii_whitespace())
            .collect::<Vec<_>>();
        m.cover = STANDARD
            .decode(bytes)
            .ok()
            .filter(|v| image::guess_format(v).is_ok());
    }
    Ok(m)
}
fn tag(name: &str, raw: &str, ns: &str) -> String {
    format!("<{name} xmlns=\"{}\">{raw}</{name}>", xml_escape(ns))
}
fn member(name: &str, val: &str, ns: &str) -> String {
    tag(name, &xml_escape(val), ns)
}
struct Change<'a> {
    source: &'a str,
    edits: Vec<(std::ops::Range<usize>, String)>,
}
impl Change<'_> {
    fn add(&mut self, n: Node<'_, '_>, v: &str) -> Result<()> {
        if v.is_empty() {
            return Ok(());
        }
        let text = &self.source[n.range()];
        if text.ends_with("/>") {
            let name = text[1..]
                .split(|c: char| c.is_whitespace() || c == '/')
                .next()
                .ok_or("Invalid empty XML node")?;
            self.edits
                .push((n.range().end - 2..n.range().end, format!(">{v}</{name}>")));
        } else {
            let pos = n.range().start + text.rfind("</").ok_or("Missing XML end tag")?;
            self.edits.push((pos..pos, v.to_owned()));
        }
        Ok(())
    }
    fn finish(mut self) -> Result<String> {
        let mut xml = self.source.to_owned();
        self.edits.sort_by_key(|(r, _)| (r.start, r.end));
        for (r, v) in self.edits.into_iter().rev() {
            xml.replace_range(r, &v);
        }
        Document::parse(&xml).map_err(err)?;
        Ok(xml)
    }
}
fn author(name: &str, ns: &str) -> String {
    let pieces: Vec<_> = name.split_whitespace().collect();
    let inner = match pieces.as_slice() {
        [] => return String::new(),
        [n] => member("nickname", n, ns),
        [f, l] => member("first-name", f, ns) + &member("last-name", l, ns),
        [f, m, last @ ..] => {
            member("first-name", f, ns)
                + &member("middle-name", m, ns)
                + &member("last-name", &last.join(" "), ns)
        }
    };
    tag("author", &inner, ns)
}
fn title_info_order(name: &str) -> usize {
    match name {
        "genre" => 0,
        "author" => 1,
        "book-title" => 2,
        "annotation" => 3,
        "keywords" => 4,
        "date" => 5,
        "coverpage" => 6,
        "lang" => 7,
        "src-lang" => 8,
        "translator" => 9,
        "sequence" => 10,
        _ => 11,
    }
}

pub(crate) const FIELDS: &[&str] = &[
    "authors",
    "title",
    "comments",
    "series",
    "series_index",
    "publisher",
    "pubdate",
    "tags",
    "languages",
    "identifiers",
];
pub(crate) fn edit(
    path: &Path,
    fields: &BTreeMap<String, String>,
    cover: Option<Option<&[u8]>>,
) -> Result<()> {
    if let Some(k) = fields.keys().find(|k| !FIELDS.contains(&k.as_str())) {
        return Err(format!("FictionBook cannot write {k}"));
    }
    let (bytes, wrapped) = input(path)?;
    let (xml, encoding) = decode_xml(&bytes, "FictionBook")?;
    let doc = Document::parse(&xml).map_err(err)?;
    let r = root(&doc)?;
    let ns = r.tag_name().namespace().unwrap_or("");
    let desc = child(r, "description");
    let ti = desc.and_then(|n| child(n, "title-info"));
    let pi = desc.and_then(|n| child(n, "publish-info"));
    let mut changes = Change {
        source: &xml,
        edits: Vec::new(),
    };
    let mut replaced_ti_tags: Vec<&str> = Vec::new();
    let mut new_ti_items: Vec<(&str, String)> = Vec::new();
    let mut publishing = String::new();
    let series = fields.get("series").cloned().or_else(|| {
        ti.and_then(|n| child(n, "sequence"))?
            .attribute("name")
            .map(str::to_owned)
    });
    for (key, val) in fields {
        let (element, new, publication) = match key.as_str() {
            "title" if !val.trim().is_empty() => {
                ("book-title", member("book-title", val, ns), false)
            }
            "authors" if !val.trim().is_empty() => (
                "author",
                crate::edit::split_authors(val)
                    .iter()
                    .map(|a| author(a, ns))
                    .collect(),
                false,
            ),
            "tags" => (
                "genre",
                val.split(',')
                    .map(str::trim)
                    .filter(|x| !x.is_empty())
                    .map(|s| member("genre", s, ns))
                    .collect(),
                false,
            ),
            "languages" => {
                let code = crate::languages::for_opf(std::iter::empty(), val)
                    .into_iter()
                    .next()
                    .unwrap_or_default();
                let short = isolang::Language::from_639_3(&code)
                    .and_then(|l| l.to_639_1())
                    .unwrap_or(&code);
                ("lang", member("lang", short, ns), false)
            }
            "publisher" => ("publisher", member("publisher", val, ns), true),
            "pubdate" => {
                let y = val.split('-').next().unwrap_or_default();
                ("year", member("year", y, ns), true)
            }
            "identifiers" => {
                let isbn = crate::edit::split_identifier_pairs(val)?
                    .into_iter()
                    .find(|(k, v)| k == "isbn" && !v.trim().is_empty())
                    .map(|(_, v)| member("isbn", v.trim(), ns))
                    .unwrap_or_default();
                ("isbn", isbn, true)
            }
            "comments" => {
                let text = crate::text_output::annotation(val);
                let paras = text
                    .lines()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(|v| member("p", v, ns))
                    .collect::<String>();
                ("annotation", tag("annotation", &paras, ns), false)
            }
            "series" | "series_index" if key == "series" || !fields.contains_key("series") => {
                let name = series.as_deref().unwrap_or_default();
                let index = fields
                    .get("series_index")
                    .map(String::as_str)
                    .or_else(|| ti.and_then(|n| child(n, "sequence"))?.attribute("number"))
                    .and_then(|i| i.parse::<f64>().ok())
                    .filter(|i| i.is_finite())
                    .unwrap_or(1.);
                (
                    "sequence",
                    if name.is_empty() {
                        String::new()
                    } else {
                        format!(
                            "<sequence xmlns=\"{}\" name=\"{}\" number=\"{index}\"/>",
                            xml_escape(ns),
                            xml_escape(name)
                        )
                    },
                    false,
                )
            }
            _ => continue,
        };
        if let Some(p) = pi {
            for old in named(p, element) {
                changes.edits.push((old.range(), String::new()));
            }
        }
        if !publication {
            replaced_ti_tags.push(element);
        }
        if !val.trim().is_empty() && !new.is_empty() {
            if publication {
                publishing += &new;
            } else {
                new_ti_items.push((element, new));
            }
        }
    }
    let mut extra = String::new();
    if let Some(None) = cover {
        replaced_ti_tags.push("coverpage");
        if let Some(cid) = ti.and_then(cover_id) {
            for bin in named(r, "binary").filter(|v| v.attribute("id") == Some(cid)) {
                changes.edits.push((bin.range(), String::new()));
            }
        }
    } else if let Some(Some(image)) = cover {
        let a = if matches!(image::guess_format(image), Ok(image::ImageFormat::Jpeg)) {
            image.to_vec()
        } else {
            let mut v = Vec::new();
            let img = image::load_from_memory(image).map_err(err)?.to_rgb8();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut v, 90)
                .encode_image(&img)
                .map_err(err)?;
            v
        };
        let mut id = ti.and_then(cover_id).unwrap_or_default().to_owned();
        if id.is_empty() {
            id = (0..)
                .map(|i| format!("calibre-cover-{i}.jpg"))
                .find(|id| !r.descendants().any(|v| v.attribute("id") == Some(id)))
                .unwrap();
        }
        let image = format!(
            "<image xmlns=\"{}\" xmlns:l=\"{XL}\" l:href=\"#{}\"/>",
            xml_escape(ns),
            xml_escape(&id)
        );
        replaced_ti_tags.push("coverpage");
        new_ti_items.push(("coverpage", tag("coverpage", &image, ns)));
        let bin = format!(
            "<binary xmlns=\"{}\" id=\"{}\" content-type=\"image/jpeg\">{}</binary>",
            xml_escape(ns),
            xml_escape(&id),
            STANDARD.encode(a)
        );
        if let Some(old) = named(r, "binary").find(|n| n.attribute("id") == Some(&id)) {
            changes.edits.push((old.range(), bin));
        } else {
            extra += &bin;
        }
    }
    let mut ti_children: Vec<(usize, String)> = Vec::new();
    if let Some(n) = ti {
        for ch in n.children().filter(Node::is_element) {
            let name = ch.tag_name().name();
            if !replaced_ti_tags.contains(&name) {
                ti_children.push((title_info_order(name), xml[ch.range()].to_owned()));
            }
        }
    }
    for (name, markup) in new_ti_items {
        ti_children.push((title_info_order(name), markup));
    }
    ti_children.sort_by_key(|(order, _)| *order);
    let ordered_ti: String = ti_children.into_iter().map(|(_, s)| s).collect();

    let mut sections = String::new();
    if let Some(n) = ti {
        changes
            .edits
            .push((n.range(), tag("title-info", &ordered_ti, ns)));
    } else if !ordered_ti.is_empty() {
        sections += &tag("title-info", &ordered_ti, ns);
    }
    if let Some(n) = pi {
        changes.add(n, &publishing)?;
    } else if !publishing.is_empty() {
        sections += &tag("publish-info", &publishing, ns);
    }
    if let Some(d) = desc {
        changes.add(d, &sections)?
    } else if !sections.is_empty() {
        let pos = r.children().find(Node::is_element).map(|v| v.range().start);
        let insert = tag("description", &sections, ns);
        if let Some(pos) = pos {
            changes.edits.push((pos..pos, insert))
        } else {
            extra = insert + &extra
        }
    }
    changes.add(r, &extra)?;
    let mut updated = changes.finish()?;
    if !updated.trim_start().starts_with("<?xml ") {
        updated.insert_str(
            0,
            &format!("<?xml version=\"1.0\" encoding=\"{}\"?>\n", encoding.name()),
        );
    }
    let next = encoding.encode(&updated);
    save_edited(path, |out| {
        if let Some((mut z, name)) = wrapped {
            let mut w = ZipWriter::new(out);
            for i in 0..z.len() {
                let f = z.by_index(i).map_err(err)?;
                if f.name().map_err(err)?.as_ref() == name {
                    w.start_file(
                        &*name,
                        SimpleFileOptions::default()
                            .compression_method(zip::CompressionMethod::Deflated),
                    )
                    .map_err(err)?;
                    w.write_all(&next).map_err(err)?
                } else {
                    w.raw_copy_file(f).map_err(err)?
                }
            }
            w.finish().map_err(err)?;
        } else {
            out.write_all(&next).map_err(err)?
        }
        Ok(())
    })
}

fn render_fb2_inline(node: Node<'_, '_>, out: &mut String, binaries: &BTreeMap<String, String>) {
    for ch in node.children() {
        if ch.is_text() {
            if let Some(t) = ch.text() {
                out.push_str(&xml_escape(t));
            }
            continue;
        }
        if !ch.is_element() {
            continue;
        }
        match ch.tag_name().name() {
            "emphasis" => {
                out.push_str("<em>");
                render_fb2_inline(ch, out, binaries);
                out.push_str("</em>");
            }
            "strong" => {
                out.push_str("<strong>");
                render_fb2_inline(ch, out, binaries);
                out.push_str("</strong>");
            }
            "strikethrough" => {
                out.push_str("<s>");
                render_fb2_inline(ch, out, binaries);
                out.push_str("</s>");
            }
            "sup" => {
                out.push_str("<sup>");
                render_fb2_inline(ch, out, binaries);
                out.push_str("</sup>");
            }
            "sub" => {
                out.push_str("<sub>");
                render_fb2_inline(ch, out, binaries);
                out.push_str("</sub>");
            }
            "code" => {
                out.push_str("<code>");
                render_fb2_inline(ch, out, binaries);
                out.push_str("</code>");
            }
            "a" => {
                let href = ch
                    .attribute((XL, "href"))
                    .or_else(|| ch.attribute("href"))
                    .unwrap_or("#");
                out.push_str(&format!("<a href=\"{}\">", xml_escape(href)));
                render_fb2_inline(ch, out, binaries);
                out.push_str("</a>");
            }
            "image" => {
                let raw = ch
                    .attribute((XL, "href"))
                    .or_else(|| ch.attribute("href"))
                    .unwrap_or("");
                let id = raw.trim_start_matches('#');
                if let Some(path) = binaries.get(id) {
                    let alt = ch.attribute("alt").unwrap_or("");
                    out.push_str(&format!(
                        "<img src=\"{}\" alt=\"{}\"/>",
                        xml_escape(path),
                        xml_escape(alt)
                    ));
                }
            }
            _ => render_fb2_inline(ch, out, binaries),
        }
    }
}

fn render_fb2_blocks(
    node: Node<'_, '_>,
    out: &mut String,
    binaries: &BTreeMap<String, String>,
    depth: usize,
) {
    for ch in node.children().filter(|n| n.is_element()) {
        match ch.tag_name().name() {
            "title" => {
                let h = format!("h{}", (depth + 1).clamp(1, 6));
                out.push_str(&format!("<{h}>"));
                let mut first = true;
                for p in ch.children().filter(|n| n.is_element()) {
                    if !first {
                        out.push_str("<br/>");
                    }
                    first = false;
                    render_fb2_inline(p, out, binaries);
                }
                if first {
                    render_fb2_inline(ch, out, binaries);
                }
                out.push_str(&format!("</{h}>"));
            }
            "subtitle" => {
                out.push_str("<h3>");
                render_fb2_inline(ch, out, binaries);
                out.push_str("</h3>");
            }
            "p" => {
                out.push_str("<p>");
                render_fb2_inline(ch, out, binaries);
                out.push_str("</p>");
            }
            "empty-line" => out.push_str("<p>&#160;</p>"),
            "epigraph" | "cite" => {
                out.push_str("<blockquote>");
                render_fb2_blocks(ch, out, binaries, depth + 1);
                out.push_str("</blockquote>");
            }
            "text-author" => {
                out.push_str("<p class=\"author\"><em>");
                render_fb2_inline(ch, out, binaries);
                out.push_str("</em></p>");
            }
            "poem" => {
                out.push_str("<div class=\"poem\">");
                render_fb2_blocks(ch, out, binaries, depth + 1);
                out.push_str("</div>");
            }
            "stanza" => {
                out.push_str("<div class=\"stanza\">");
                render_fb2_blocks(ch, out, binaries, depth + 1);
                out.push_str("</div>");
            }
            "v" => {
                out.push_str("<p class=\"verse\">");
                render_fb2_inline(ch, out, binaries);
                out.push_str("</p>");
            }
            "image" => {
                let raw = ch
                    .attribute((XL, "href"))
                    .or_else(|| ch.attribute("href"))
                    .unwrap_or("");
                let id = raw.trim_start_matches('#');
                if let Some(path) = binaries.get(id) {
                    let alt = ch.attribute("alt").unwrap_or("");
                    out.push_str(&format!(
                        "<div class=\"image\"><img src=\"{}\" alt=\"{}\"/></div>",
                        xml_escape(path),
                        xml_escape(alt)
                    ));
                }
            }
            "table" => {
                out.push_str("<table>");
                for row in ch
                    .children()
                    .filter(|n| n.is_element() && n.tag_name().name() == "tr")
                {
                    out.push_str("<tr>");
                    for cell in row.children().filter(|n| n.is_element()) {
                        let tag = if cell.tag_name().name() == "th" {
                            "th"
                        } else {
                            "td"
                        };
                        out.push_str(&format!("<{tag}>"));
                        render_fb2_inline(cell, out, binaries);
                        out.push_str(&format!("</{tag}>"));
                    }
                    out.push_str("</tr>");
                }
                out.push_str("</table>");
            }
            "section" => {
                out.push_str("<section>");
                render_fb2_blocks(ch, out, binaries, depth + 1);
                out.push_str("</section>");
            }
            _ => render_fb2_blocks(ch, out, binaries, depth),
        }
    }
}

fn fb2_section_title(section: Node<'_, '_>, fallback: &str) -> String {
    if let Some(title) = child(section, "title") {
        let label = title
            .descendants()
            .filter(|n| n.is_text())
            .filter_map(|n| n.text())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if !label.is_empty() {
            return label;
        }
    }
    fallback.to_owned()
}

/// Open an `.fb2` or zipped `.fbz` book (including non-UTF-8 encodings such as
/// Windows-1251/KOI8-R) into a well-formed `ebook_rs::Book` with coverpage,
/// inline `<binary>` images, and `<title>`-derived TOC labels.
pub(crate) fn open_book(path: &Path, fallback_title: &str) -> Result<ebook_rs::Book> {
    let (raw, _) = input(path)?;
    let (decoded, _) = decode_xml(&raw, "FB2")?;
    let repaired;
    let xml = match Document::parse_with_options(
        &decoded,
        roxmltree::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        },
    ) {
        Ok(_) => decoded.as_str(),
        Err(_) => {
            repaired = ebook_rs::dom::sanitize_and_repair_xml(&decoded);
            repaired.as_str()
        }
    };
    let doc = Document::parse_with_options(
        xml,
        roxmltree::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        },
    )
    .map_err(err)?;
    let root = doc.root_element();
    let meta = read(path).unwrap_or_default();
    let book_title = if meta.title.trim().is_empty() {
        fallback_title.to_owned()
    } else {
        meta.title.clone()
    };

    let mut archive = ebook_rs::EpubArchive::empty();
    let mut manifest = String::new();
    let mut spine = String::new();
    let mut binaries: BTreeMap<String, String> = BTreeMap::new();
    let mut cover_manifest_id: Option<String> = None;

    let cover_bin_id = child(root, "description")
        .and_then(|d| child(d, "title-info"))
        .and_then(|ti| child(ti, "coverpage"))
        .and_then(|cp| child(cp, "image"))
        .and_then(|img| {
            img.attribute((XL, "href"))
                .or_else(|| img.attribute("href"))
        })
        .map(|h| h.trim_start_matches('#').to_owned());

    for (idx, bin) in named(root, "binary").enumerate() {
        let Some(id) = bin.attribute("id") else {
            continue;
        };
        let mime = bin.attribute("content-type").unwrap_or("image/jpeg");
        let b64: String = bin
            .text()
            .unwrap_or("")
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        let Ok(bytes) = STANDARD.decode(b64.as_bytes()) else {
            continue;
        };
        let ext = match mime.to_ascii_lowercase().as_str() {
            "image/png" => "png",
            "image/gif" => "gif",
            "image/webp" => "webp",
            "image/svg+xml" => "svg",
            _ => "jpg",
        };
        let img_href = format!("images/img{idx}.{ext}");
        let item_id = format!("img{idx}");
        archive.insert(&img_href, bytes);
        manifest.push_str(&format!(
            "<item id=\"{item_id}\" href=\"{img_href}\" media-type=\"{}\"/>",
            xml_escape(mime)
        ));
        if cover_bin_id.as_deref() == Some(id) {
            cover_manifest_id = Some(item_id);
        }
        binaries.insert(id.to_owned(), img_href);
    }

    let mut chapters: Vec<(String, String, String)> = Vec::new();
    let mut chap_idx = 0usize;
    for body in named(root, "body") {
        let top_sections: Vec<_> = named(body, "section").collect();
        if top_sections.is_empty() {
            let mut html_body = String::new();
            render_fb2_blocks(body, &mut html_body, &binaries, 0);
            if !html_body.trim().is_empty() {
                let label = fb2_section_title(body, &book_title);
                let href = format!("chapter{chap_idx}.xhtml");
                chap_idx += 1;
                chapters.push((href, label, html_body));
            }
        } else {
            for sec in top_sections {
                let mut html_body = String::new();
                render_fb2_blocks(sec, &mut html_body, &binaries, 0);
                let label = fb2_section_title(sec, &format!("Section {}", chap_idx + 1));
                let href = format!("chapter{chap_idx}.xhtml");
                chap_idx += 1;
                chapters.push((href, label, html_body));
            }
        }
    }
    if chapters.is_empty() {
        chapters.push((
            "chapter0.xhtml".into(),
            book_title.clone(),
            "<p></p>".into(),
        ));
    }

    let mut nav_points = String::new();
    for (i, (href, label, html_body)) in chapters.iter().enumerate() {
        let id = format!("chap{i}");
        let xhtml = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>{}</title></head><body>{html_body}</body></html>",
            xml_escape(label)
        );
        archive.insert(href, xhtml.into_bytes());
        manifest.push_str(&format!(
            "<item id=\"{id}\" href=\"{href}\" media-type=\"application/xhtml+xml\"/>"
        ));
        spine.push_str(&format!("<itemref idref=\"{id}\"/>"));
        let order = i + 1;
        nav_points.push_str(&format!(
            "<navPoint id=\"np{order}\" playOrder=\"{order}\"><navLabel><text>{}</text></navLabel><content src=\"{href}\"/></navPoint>",
            xml_escape(label)
        ));
    }

    let ncx = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><ncx xmlns=\"http://www.daisy.org/z3986/2005/ncx/\" version=\"2005-1\"><head><meta name=\"dtb:uid\" content=\"fb2-book\"/></head><docTitle><text>{}</text></docTitle><navMap>{nav_points}</navMap></ncx>",
        xml_escape(&book_title)
    );
    archive.insert("toc.ncx", ncx.into_bytes());
    manifest
        .push_str("<item id=\"ncx\" href=\"toc.ncx\" media-type=\"application/x-dtbncx+xml\"/>");

    let mut meta_xml = format!("<dc:title>{}</dc:title>", xml_escape(&book_title));
    for a in &meta.authors {
        meta_xml.push_str(&format!("<dc:creator>{}</dc:creator>", xml_escape(a)));
    }
    if let Some(lang) = meta.languages.first() {
        meta_xml.push_str(&format!("<dc:language>{}</dc:language>", xml_escape(lang)));
    } else {
        meta_xml.push_str("<dc:language>en</dc:language>");
    }
    if let Some(pub_name) = &meta.publisher {
        meta_xml.push_str(&format!(
            "<dc:publisher>{}</dc:publisher>",
            xml_escape(pub_name)
        ));
    }
    if let Some(desc) = &meta.comments {
        meta_xml.push_str(&format!(
            "<dc:description>{}</dc:description>",
            xml_escape(desc)
        ));
    }
    for tag in &meta.tags {
        meta_xml.push_str(&format!("<dc:subject>{}</dc:subject>", xml_escape(tag)));
    }
    if let Some(cover_id) = cover_manifest_id {
        meta_xml.push_str(&format!("<meta name=\"cover\" content=\"{cover_id}\"/>"));
    }

    let opf = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><package xmlns=\"http://www.idpf.org/2007/opf\" version=\"2.0\"><metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">{meta_xml}</metadata><manifest>{manifest}</manifest><spine toc=\"ncx\">{spine}</spine></package>"
    );
    archive.insert("package.opf", opf.into_bytes());
    archive.insert(
        "META-INF/container.xml",
        br#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0"><rootfiles><rootfile full-path="package.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#
            .to_vec(),
    );
    ebook_rs::Book::from_archive_with_passphrase(archive, None).map_err(err)
}
