//! Edit FictionBook's description and referenced artwork without serializing its prose.
use crate::escape_xml_text as xml_escape;
use crate::metadata::{
    BookMetadata, decode_xml, element_inner_range, expand_self_closing, node_text as value,
    opening_tag_end, parse_xml_dtd, save_edited, split_comma_tags,
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use roxmltree::{Document, Node};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
};
use zip::{ZipArchive, ZipWriter};

type Result<T> = std::result::Result<T, String>;

const XL: &str = "http://www.w3.org/1999/xlink";
const LIMIT: u64 = 256 * 1024 * 1024;

type Fb2Source = (Vec<u8>, Option<(ZipArchive<File>, String)>);

pub(crate) fn find_fbz_entry(
    z: &mut ZipArchive<File>,
    require_fb2_ext: bool,
) -> Result<Option<String>> {
    let mut fallback = None;
    for i in 0..z.len() {
        let member = z.by_index(i).map_err(err)?;
        if member.is_dir() {
            continue;
        }
        let name = member.name().map_err(err)?;
        let lower = name.to_ascii_lowercase();
        let leaf = name.rsplit(['/', '\\']).next().unwrap_or(name.as_ref());
        if lower.starts_with("__macosx/")
            || lower.starts_with("__macosx\\")
            || leaf.starts_with("._")
        {
            continue;
        }
        if lower.ends_with(".fb2") {
            return Ok(Some(name.into_owned()));
        }
        if !require_fb2_ext && fallback.is_none() {
            fallback = Some(name.into_owned());
        }
    }
    Ok(fallback)
}

fn input(path: &Path) -> Result<Fb2Source> {
    let mut f = File::open(path).map_err(err)?;
    let mut header = [0; 4];
    let zipped = f.read_exact(&mut header).is_ok() && &header == b"PK\x03\x04";
    f.seek(SeekFrom::Start(0)).map_err(err)?;
    if !zipped {
        if f.metadata().map_err(err)?.len() > LIMIT {
            return Err("FictionBook exceeds the edit size limit".into());
        }
        let mut bytes = Vec::new();
        f.take(LIMIT + 1).read_to_end(&mut bytes).map_err(err)?;
        if bytes.len() as u64 > LIMIT {
            return Err("FictionBook exceeds the edit size limit".into());
        }
        return Ok((bytes, None));
    }
    let mut z = ZipArchive::new(f).map_err(err)?;
    let name = find_fbz_entry(&mut z, false)?.ok_or("Empty FictionBook archive")?;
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
fn root<'a>(d: &'a Document<'a>) -> Result<Node<'a, 'a>> {
    let r = d.root_element();
    if r.tag_name().name() != "FictionBook" {
        Err("Missing FictionBook root".into())
    } else {
        Ok(r)
    }
}
fn image_href_id<'a>(img: Node<'a, 'a>) -> Option<&'a str> {
    img.attribute((XL, "href"))
        .or_else(|| img.attribute("href"))
        .map(|h| h.trim().trim_start_matches('#'))
        .filter(|s| !s.is_empty())
}
fn used_in_body(root: Node<'_, '_>, id: &str) -> bool {
    !id.is_empty()
        && root.descendants().any(|n| {
            n.is_element()
                && n.tag_name().name() == "image"
                && image_href_id(n) == Some(id)
                && !n
                    .ancestors()
                    .any(|a| a.is_element() && a.tag_name().name() == "coverpage")
        })
}
fn cover_id<'a>(ti: Node<'a, 'a>) -> Option<&'a str> {
    image_href_id(child(child(ti, "coverpage")?, "image")?)
}
fn read_annotation(node: Node<'_, '_>) -> String {
    fn flush_inline(inline: &mut String, blocks: &mut Vec<String>) {
        let trimmed = inline.trim();
        if !trimmed.is_empty() {
            blocks.push(trimmed.to_owned());
        }
        inline.clear();
    }
    fn collect_blocks(n: Node<'_, '_>, blocks: &mut Vec<String>) {
        let mut inline = String::new();
        for ch in n.children() {
            if ch.is_text() {
                if let Some(t) = ch.text() {
                    inline.push_str(t);
                }
            } else if ch.is_element() {
                match ch.tag_name().name() {
                    "p" | "subtitle" | "v" | "text-author" => {
                        flush_inline(&mut inline, blocks);
                        let text = value(ch);
                        if !text.is_empty() {
                            blocks.push(text);
                        }
                    }
                    "empty-line" => {
                        flush_inline(&mut inline, blocks);
                        if blocks.last().is_some_and(|b| !b.is_empty()) {
                            blocks.push(String::new());
                        }
                    }
                    "tr" => {
                        flush_inline(&mut inline, blocks);
                        let row = ch
                            .children()
                            .filter(|c| {
                                c.is_element() && matches!(c.tag_name().name(), "td" | "th")
                            })
                            .map(value)
                            .filter(|t| !t.is_empty())
                            .collect::<Vec<_>>()
                            .join(" ");
                        if !row.is_empty() {
                            blocks.push(row);
                        }
                    }
                    "cite" | "poem" | "stanza" | "table" | "epigraph" | "title" => {
                        flush_inline(&mut inline, blocks);
                        collect_blocks(ch, blocks);
                    }
                    _ => {
                        for d in ch.descendants().filter(Node::is_text) {
                            if let Some(t) = d.text() {
                                inline.push_str(t);
                            }
                        }
                    }
                }
            }
        }
        flush_inline(&mut inline, blocks);
    }
    let mut blocks = Vec::new();
    collect_blocks(node, &mut blocks);
    while blocks.last().is_some_and(String::is_empty) {
        blocks.pop();
    }
    blocks.join("\n")
}

pub(crate) fn read(path: &Path) -> Result<BookMetadata> {
    let (bytes, _) = input(path)?;
    let (xml, _) = decode_xml(&bytes, "FictionBook")?;
    let doc = parse_xml_dtd(&xml).map_err(err)?;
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
    m.comments = [ti, src].into_iter().flatten().find_map(|s| {
        child(s, "annotation")
            .map(read_annotation)
            .filter(|v| !v.is_empty())
    });
    m.publisher = first(&[pi], "publisher");
    if let Some(y) = first(&[pi], "year")
        .filter(|s| s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse::<u16>().ok())
        .filter(|&yr| (102..=9999).contains(&yr))
    {
        m.pubdate = Some(format!("{y:04}-06-02"));
    }
    if let Some(l) = first(&[ti], "lang")
        && let Some(canon) = crate::languages::canonical(&l).filter(|&c| c != "und")
    {
        m.languages.push(canon.to_owned());
    }
    if let Some(id) = first(&[pi], "isbn")
        && let Some(isbn) = id
            .split(',')
            .find_map(crate::metadata::normalize_isbn_value)
    {
        m.identifiers.insert("isbn".into(), isbn);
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
        m.series = seq
            .attribute("name")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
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
        let mut bytes = value(bin)
            .bytes()
            .filter(|b| !b.is_ascii_whitespace())
            .collect::<Vec<_>>();
        while bytes.last() == Some(&b'=') {
            bytes.pop();
        }
        m.cover = STANDARD_NO_PAD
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
#[derive(Default)]
struct SectionEdits<'a> {
    replaced: Vec<&'a str>,
    added: Vec<(&'a str, String)>,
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
        if let Some(edit) = expand_self_closing(self.source, n, v) {
            self.edits.push(edit);
        } else {
            let text = &self.source[n.range()];
            let pos = n.range().start + text.rfind("</").ok_or("Missing XML end tag")?;
            self.edits.push((pos..pos, v.to_owned()));
        }
        Ok(())
    }
    fn update_section(
        &mut self,
        ns: &str,
        section_name: &str,
        existing: Option<Node<'_, '_>>,
        section: SectionEdits<'_>,
        order_fn: fn(&str) -> usize,
    ) -> Option<String> {
        if section.replaced.is_empty() && section.added.is_empty() {
            return None;
        }
        let mut children: Vec<(usize, String)> = Vec::new();
        if let Some(n) = existing {
            for ch in n.children().filter(Node::is_element) {
                let name = ch.tag_name().name();
                if !section.replaced.contains(&name) {
                    children.push((order_fn(name), self.source[ch.range()].to_owned()));
                }
            }
        }
        for (name, markup) in section.added {
            children.push((order_fn(name), markup));
        }
        children.sort_by_key(|(order, _)| *order);
        let ordered: String = children.into_iter().map(|(_, s)| s).collect();

        // Reorder children in place while preserving original section attributes & namespaces.
        if let Some(n) = existing {
            if let Some(edit) = expand_self_closing(self.source, n, &ordered) {
                if !ordered.is_empty() {
                    self.edits.push(edit);
                }
            } else if let Some(inner) = element_inner_range(self.source, n) {
                self.edits.push((inner, ordered));
            } else {
                self.edits
                    .push((n.range(), tag(section_name, &ordered, ns)));
            }
            None
        } else if !ordered.is_empty() {
            Some(tag(section_name, &ordered, ns))
        } else {
            None
        }
    }
    fn finish(mut self) -> Result<String> {
        let mut xml = self.source.to_owned();
        self.edits.sort_by_key(|(r, _)| (r.start, r.end));
        for (r, v) in self.edits.into_iter().rev() {
            xml.replace_range(r, &v);
        }
        parse_xml_dtd(&xml).map_err(err)?;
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

fn publish_info_order(name: &str) -> usize {
    match name {
        "book-name" => 0,
        "publisher" => 1,
        "city" => 2,
        "year" => 3,
        "isbn" => 4,
        "sequence" => 5,
        _ => 6,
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
    if fields.is_empty() && cover.is_none() {
        return Ok(());
    }
    let (bytes, wrapped) = input(path)?;
    let (xml, encoding) = decode_xml(&bytes, "FictionBook")?;
    let doc = parse_xml_dtd(&xml).map_err(err)?;
    let r = root(&doc)?;
    let ns = r.tag_name().namespace().unwrap_or("");
    let desc = child(r, "description");
    let ti = desc.and_then(|n| child(n, "title-info"));
    let src = desc.and_then(|n| child(n, "src-title-info"));
    let pi = desc.and_then(|n| child(n, "publish-info"));
    let mut changes = Change {
        source: &xml,
        edits: Vec::new(),
    };
    let mut ti_edits = SectionEdits::default();
    let mut src_edits = SectionEdits::default();
    let mut pi_edits = SectionEdits::default();
    let existing_seq = [ti, pi]
        .into_iter()
        .flatten()
        .find_map(|s| child(s, "sequence"));
    let series = fields
        .get("series")
        .cloned()
        .or_else(|| existing_seq?.attribute("name").map(str::to_owned));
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
                split_comma_tags(val)
                    .map(|s| member("genre", s, ns))
                    .collect(),
                false,
            ),
            "languages" => {
                let code = crate::languages::for_opf(std::iter::empty(), val)
                    .into_iter()
                    .find(|c| {
                        let base = c.split(['-', '_']).next().unwrap_or(c);
                        !matches!(
                            base.to_ascii_lowercase().as_str(),
                            "" | "und" | "mul" | "zxx"
                        )
                    });
                let Some(code) = code else {
                    continue;
                };
                ("lang", member("lang", &code, ns), false)
            }
            "publisher" => (
                "publisher",
                if val.trim().is_empty() {
                    String::new()
                } else {
                    member("publisher", val, ns)
                },
                true,
            ),
            "pubdate" => {
                let y = val.trim().split('-').next().unwrap_or_default();
                let valid = y.len() == 4
                    && y.bytes().all(|b| b.is_ascii_digit())
                    && y.parse::<u16>().is_ok_and(|yr| (102..=9999).contains(&yr));
                (
                    "year",
                    if valid {
                        member("year", y, ns)
                    } else {
                        String::new()
                    },
                    true,
                )
            }
            "identifiers" => {
                let isbn = crate::edit::split_identifier_pairs(val)?
                    .into_iter()
                    .find(|(k, _)| k == "isbn")
                    .and_then(|(_, v)| crate::metadata::normalize_isbn_value(&v))
                    .map(|v| member("isbn", &v, ns))
                    .unwrap_or_default();
                ("isbn", isbn, true)
            }
            "comments" => {
                let text = annotation_text(val);
                let paras = text
                    .lines()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(|v| member("p", v, ns))
                    .collect::<String>();
                (
                    "annotation",
                    if paras.is_empty() {
                        String::new()
                    } else {
                        tag("annotation", &paras, ns)
                    },
                    false,
                )
            }
            "series" | "series_index" if key == "series" || !fields.contains_key("series") => {
                let name = series.as_deref().map(str::trim).unwrap_or_default();
                let clearing_index_only = !fields.contains_key("series")
                    && fields
                        .get("series_index")
                        .is_some_and(|s| s.trim().is_empty());
                let seq = if name.is_empty() {
                    String::new()
                } else if clearing_index_only {
                    format!(
                        "<sequence xmlns=\"{}\" name=\"{}\"/>",
                        xml_escape(ns),
                        xml_escape(name)
                    )
                } else {
                    let index = fields
                        .get("series_index")
                        .map(String::as_str)
                        .or_else(|| existing_seq.and_then(|s| s.attribute("number")))
                        .and_then(|i| i.trim().parse::<f64>().ok())
                        .filter(|i| i.is_finite())
                        .unwrap_or(1.);
                    format!(
                        "<sequence xmlns=\"{}\" name=\"{}\" number=\"{index}\"/>",
                        xml_escape(ns),
                        xml_escape(name)
                    )
                };
                ("sequence", seq, false)
            }
            _ => continue,
        };
        if publication {
            pi_edits.replaced.push(element);
            if !new.is_empty() {
                pi_edits.added.push((element, new));
            }
        } else {
            ti_edits.replaced.push(element);
            if element == "sequence" && new.is_empty() {
                if pi.is_some() {
                    pi_edits.replaced.push("sequence");
                }
                if src.is_some_and(|s| child(s, "sequence").is_some()) {
                    src_edits.replaced.push("sequence");
                }
            } else if matches!(element, "annotation" | "genre" | "book-title" | "author")
                && src.is_some_and(|s| child(s, element).is_some())
            {
                src_edits.replaced.push(element);
            }
            if element == "book-title" && pi.is_some_and(|p| child(p, "book-title").is_some()) {
                pi_edits.replaced.push("book-title");
            }
            if !new.is_empty() {
                ti_edits.added.push((element, new));
            }
        }
    }
    let mut extra = String::new();
    if let Some(None) = cover {
        ti_edits.replaced.push("coverpage");
        if src.is_some_and(|s| child(s, "coverpage").is_some()) {
            src_edits.replaced.push("coverpage");
        }
        let mut removed_cids = Vec::new();
        for cid in [ti, src].into_iter().flatten().filter_map(cover_id) {
            if !removed_cids.contains(&cid) && !used_in_body(r, cid) {
                removed_cids.push(cid);
                for bin in named(r, "binary").filter(|v| v.attribute("id") == Some(cid)) {
                    changes.edits.push((bin.range(), String::new()));
                }
            }
        }
    } else if let Some(Some(image)) = cover {
        let (encoded_bytes, content_type, default_ext) = match image::guess_format(image) {
            Ok(image::ImageFormat::Jpeg) => (image.to_vec(), "image/jpeg", "jpg"),
            Ok(image::ImageFormat::Png) => (image.to_vec(), "image/png", "png"),
            _ => {
                let img = crate::cover::decode_oriented(image)?;
                (crate::cover::encode_jpeg(&img, 90)?, "image/jpeg", "jpg")
            }
        };
        let old_id = ti.and_then(cover_id).unwrap_or_default();
        let ext_matches = old_id.rsplit_once('.').is_some_and(|(_, ext)| {
            (default_ext == "png" && ext.eq_ignore_ascii_case("png"))
                || (default_ext == "jpg"
                    && (ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg")))
        });
        let old_id_used_in_body = used_in_body(r, old_id);
        let id = if !old_id.is_empty() && !old_id_used_in_body && ext_matches {
            old_id.to_owned()
        } else {
            if !old_id.is_empty() && !old_id_used_in_body {
                for old_bin in named(r, "binary").filter(|n| n.attribute("id") == Some(old_id)) {
                    changes.edits.push((old_bin.range(), String::new()));
                }
            }
            (0..)
                .map(|i| format!("calibre-cover-{i}.{default_ext}"))
                .find(|id| !r.descendants().any(|v| v.attribute("id") == Some(id)))
                .unwrap()
        };
        let image = format!(
            "<image xmlns=\"{}\" xmlns:l=\"{XL}\" l:href=\"#{}\"/>",
            xml_escape(ns),
            xml_escape(&id)
        );
        ti_edits.replaced.push("coverpage");
        ti_edits
            .added
            .push(("coverpage", tag("coverpage", &image, ns)));
        let bin = format!(
            "<binary xmlns=\"{}\" id=\"{}\" content-type=\"{content_type}\">{}</binary>",
            xml_escape(ns),
            xml_escape(&id),
            STANDARD.encode(encoded_bytes)
        );
        if let Some(old) = named(r, "binary").find(|n| n.attribute("id") == Some(&id)) {
            changes.edits.push((old.range(), bin));
        } else {
            extra += &bin;
        }
    }
    let new_ti = changes.update_section(ns, "title-info", ti, ti_edits, title_info_order);
    changes.update_section(ns, "src-title-info", src, src_edits, title_info_order);
    let new_pi = changes.update_section(ns, "publish-info", pi, pi_edits, publish_info_order);
    if let Some(d) = desc {
        let combined = format!(
            "{}{}",
            new_ti.as_deref().unwrap_or(""),
            new_pi.as_deref().unwrap_or("")
        );
        if !combined.is_empty() {
            if let Some(edit) = expand_self_closing(&xml, d, &combined) {
                changes.edits.push(edit);
            } else {
                if let Some(ti_xml) = new_ti {
                    let pos =
                        opening_tag_end(&xml, d).ok_or("Invalid FictionBook description tag")?;
                    changes.edits.push((pos..pos, ti_xml));
                }
                if let Some(pi_xml) = new_pi {
                    if let Some(after_pi) = d.children().find(|n| {
                        n.is_element() && matches!(n.tag_name().name(), "custom-info" | "output")
                    }) {
                        let pos = after_pi.range().start;
                        changes.edits.push((pos..pos, pi_xml));
                    } else {
                        changes.add(d, &pi_xml)?;
                    }
                }
            }
        }
    } else {
        let sections = format!(
            "{}{}",
            new_ti.as_deref().unwrap_or(""),
            new_pi.as_deref().unwrap_or("")
        );
        if !sections.is_empty() {
            let pos = r.children().find(Node::is_element).map(|v| v.range().start);
            let insert = tag("description", &sections, ns);
            if let Some(pos) = pos {
                changes.edits.push((pos..pos, insert));
            } else {
                extra = insert + &extra;
            }
        }
    }
    changes.add(r, &extra)?;
    let mut updated = changes.finish()?;
    let has_xml_decl = updated
        .trim_start()
        .strip_prefix("<?xml")
        .is_some_and(|rest| rest.starts_with([' ', '\t', '\r', '\n']));
    if !has_xml_decl {
        updated.insert_str(
            0,
            &format!("<?xml version=\"1.0\" encoding=\"{}\"?>\n", encoding.name()),
        );
    }
    let next = encoding.encode(&updated);
    save_edited(path, |out| {
        if let Some((mut z, name)) = wrapped {
            let mut w = ZipWriter::new(out);
            w.set_raw_comment(z.comment().to_vec().into_boxed_slice())
                .map_err(err)?;
            for i in 0..z.len() {
                let f = z.by_index(i).map_err(err)?;
                if f.name().map_err(err)?.as_ref() == name {
                    w.start_file(&*name, f.options()).map_err(err)?;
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

/// Return `true` when `name` is a recognized HTML tag name.
fn is_html_tag(name: &str) -> bool {
    let lower = name.rsplit(':').next().unwrap_or(name).to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "a" | "abbr"
            | "acronym"
            | "address"
            | "article"
            | "aside"
            | "audio"
            | "b"
            | "bdi"
            | "bdo"
            | "big"
            | "blockquote"
            | "body"
            | "br"
            | "button"
            | "canvas"
            | "caption"
            | "center"
            | "cite"
            | "code"
            | "col"
            | "colgroup"
            | "data"
            | "dd"
            | "del"
            | "details"
            | "dfn"
            | "div"
            | "dl"
            | "dt"
            | "em"
            | "embed"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "font"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "head"
            | "header"
            | "hr"
            | "html"
            | "i"
            | "iframe"
            | "img"
            | "input"
            | "ins"
            | "kbd"
            | "label"
            | "legend"
            | "li"
            | "link"
            | "main"
            | "mark"
            | "meta"
            | "nav"
            | "nobr"
            | "noscript"
            | "object"
            | "ol"
            | "option"
            | "p"
            | "picture"
            | "pre"
            | "q"
            | "rp"
            | "rt"
            | "ruby"
            | "s"
            | "samp"
            | "script"
            | "section"
            | "select"
            | "small"
            | "source"
            | "span"
            | "strike"
            | "strong"
            | "style"
            | "sub"
            | "summary"
            | "sup"
            | "svg"
            | "table"
            | "tbody"
            | "td"
            | "textarea"
            | "tfoot"
            | "th"
            | "thead"
            | "time"
            | "title"
            | "tr"
            | "tt"
            | "u"
            | "ul"
            | "var"
            | "video"
            | "wbr"
    )
}

fn is_html_boolean_attr(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "async"
            | "autoplay"
            | "checked"
            | "compact"
            | "controls"
            | "defer"
            | "disabled"
            | "hidden"
            | "ismap"
            | "itemscope"
            | "loop"
            | "multiple"
            | "muted"
            | "noshade"
            | "novalidate"
            | "nowrap"
            | "open"
            | "readonly"
            | "reversed"
            | "selected"
    )
}

/// If `s[lt_pos..]` begins a real HTML tag, comment, or DOCTYPE, return the byte offset
/// immediately after its closing `>`; otherwise return `None` so `<` is preserved as text.
fn html_tag_end(s: &str, lt_pos: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let rest = &s[lt_pos + 1..];
    if let Some(after_comment) = rest.strip_prefix("!--") {
        let end = after_comment.find("-->")?;
        return Some(lt_pos + 4 + end + 3);
    }
    if rest
        .as_bytes()
        .get(..8)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"!doctype"))
    {
        let end = rest.find('>')?;
        return Some(lt_pos + 1 + end + 1);
    }
    if rest.starts_with('/') {
        let mut i = lt_pos + 2;
        let name_start = i;
        while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b':') {
            i += 1;
        }
        let name = &s[name_start..i];
        if name.is_empty() || !is_html_tag(name) {
            return None;
        }
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        return (bytes.get(i) == Some(&b'>')).then_some(i + 1);
    }

    let mut i = lt_pos + 1;
    let name_start = i;
    while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b':') {
        i += 1;
    }
    let name = &s[name_start..i];
    if name.is_empty() || !bytes[name_start].is_ascii_alphabetic() || !is_html_tag(name) {
        return None;
    }
    loop {
        let ws_start = i;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes.get(i) == Some(&b'>') {
            return Some(i + 1);
        }
        if bytes.get(i) == Some(&b'/') && bytes.get(i + 1) == Some(&b'>') {
            return Some(i + 2);
        }
        if i == ws_start || i >= bytes.len() {
            return None;
        }
        let attr_start = i;
        if !(bytes[i].is_ascii_alphabetic() || bytes[i] == b'_') {
            return None;
        }
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'-' | b'_' | b':'))
        {
            i += 1;
        }
        let attr_name = &s[attr_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes.get(i) == Some(&b'=') {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            match bytes.get(i).copied() {
                Some(q @ (b'"' | b'\'')) => {
                    i += 1;
                    while i < bytes.len() && bytes[i] != q {
                        i += 1;
                    }
                    if i >= bytes.len() {
                        return None;
                    }
                    i += 1;
                }
                Some(_) => {
                    let val_start = i;
                    while i < bytes.len()
                        && !bytes[i].is_ascii_whitespace()
                        && !matches!(bytes[i], b'<' | b'>' | b'"' | b'\'' | b'`' | b'=')
                    {
                        i += 1;
                    }
                    if i == val_start {
                        return None;
                    }
                }
                None => return None,
            }
        } else if !is_html_boolean_attr(attr_name) {
            return None;
        }
    }
}

/// Escape literal `<` characters that do not begin a real HTML tag so plain-text
/// comparisons like `a < b and c > d` or `<3 love > all` are preserved by HTML parsing.
fn escape_non_html_lt(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;
    while let Some(rel) = input[cursor..].find('<') {
        let lt = cursor + rel;
        out.push_str(&input[cursor..lt]);
        if let Some(end) = html_tag_end(input, lt) {
            out.push_str(&input[lt..end]);
            cursor = end;
        } else {
            out.push_str("&lt;");
            cursor = lt + 1;
        }
    }
    out.push_str(&input[cursor..]);
    out
}

/// Render HTML or plain-text comments into newline-separated paragraphs for FB2 `<annotation>`.
fn annotation_text(html: &str) -> String {
    fn walk(nodes: &[ebook_rs::DomNode], out: &mut String) {
        for node in nodes {
            match node {
                ebook_rs::DomNode::Text(t) => out.push_str(&ebook_rs::decode_html_entities(t)),
                ebook_rs::DomNode::Element {
                    tag_name, children, ..
                } => match tag_name.to_ascii_lowercase().as_str() {
                    "script" | "style" | "head" | "title" => {}
                    "br" => out.push('\n'),
                    "p" | "div" | "blockquote" | "pre" | "li" | "h1" | "h2" | "h3" | "h4"
                    | "h5" | "h6" | "section" | "article" | "tr" => {
                        if !out.is_empty() && !out.ends_with('\n') {
                            out.push('\n');
                        }
                        walk(children, out);
                        if !out.ends_with('\n') {
                            out.push('\n');
                        }
                    }
                    _ => walk(children, out),
                },
                ebook_rs::DomNode::Comment(_) => {}
            }
        }
    }
    let sanitized = escape_non_html_lt(html);
    let dom = ebook_rs::EbookDomTree::parse(&sanitized);
    let mut out = String::new();
    walk(&dom.root_nodes, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_trims_series_index_before_parsing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book.fb2");
        std::fs::write(
            &path,
            r#"<?xml version="1.0" encoding="utf-8"?><FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0"><description><title-info><book-title>Book</book-title><sequence name="Saga" number=" 3 "/></title-info></description><body><section><p>Hi</p></section></body></FictionBook>"#,
        )
        .unwrap();

        edit(
            &path,
            &BTreeMap::from([("series".into(), "Renamed Saga".into())]),
            None,
        )
        .unwrap();
        let meta = read(&path).unwrap();
        assert_eq!(meta.series.as_deref(), Some("Renamed Saga"));
        assert_eq!(meta.series_index, Some(3.0));

        edit(
            &path,
            &BTreeMap::from([("series_index".into(), " 2.5 ".into())]),
            None,
        )
        .unwrap();
        let meta = read(&path).unwrap();
        assert_eq!(meta.series.as_deref(), Some("Renamed Saga"));
        assert_eq!(meta.series_index, Some(2.5));
    }

    #[test]
    fn annotation_preserves_paragraph_separators_on_read_and_edit_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("annotated.fb2");
        std::fs::write(
            &path,
            r#"<?xml version="1.0" encoding="utf-8"?><FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0"><description><title-info><book-title>Book</book-title><annotation><p>First paragraph.</p><p>Second paragraph.</p></annotation></title-info></description><body><section><p>Hi</p></section></body></FictionBook>"#,
        )
        .unwrap();

        assert_eq!(
            read(&path).unwrap().comments.as_deref(),
            Some("First paragraph.\nSecond paragraph.")
        );

        // Pretty-printed XML with inline markup, empty-line, cite, and poem lines.
        std::fs::write(
            &path,
            r#"<?xml version="1.0" encoding="utf-8"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0">
  <description>
    <title-info>
      <book-title>Book</book-title>
      <annotation>
        <p>First <strong>bold</strong> paragraph.</p>
        <empty-line/>
        <subtitle>Subhead</subtitle>
        <cite><p>Quoted line.</p><text-author>Author</text-author></cite>
        <poem><stanza><v>Verse 1</v><v>Verse 2</v></stanza></poem>
      </annotation>
    </title-info>
  </description>
  <body><section><p>Hi</p></section></body>
</FictionBook>"#,
        )
        .unwrap();
        assert_eq!(
            read(&path).unwrap().comments.as_deref(),
            Some("First bold paragraph.\n\nSubhead\nQuoted line.\nAuthor\nVerse 1\nVerse 2")
        );

        // Edit roundtrip preserves paragraph breaks instead of fusing lines.
        edit(
            &path,
            &BTreeMap::from([("comments".into(), "Alpha line.\nBeta line.".into())]),
            None,
        )
        .unwrap();
        assert_eq!(
            read(&path).unwrap().comments.as_deref(),
            Some("Alpha line.\nBeta line.")
        );
    }

    #[test]
    fn cover_accepts_unpadded_base64_and_loose_href_attributes() {
        let dir = tempfile::tempdir().unwrap();
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(3, 5, image::Rgb([9, 8, 7])))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        // Ensure non-mod-3 length so STANDARD_NO_PAD actually omits '=' padding.
        if png.len().is_multiple_of(3) {
            png.push(0);
        }
        let unpadded = STANDARD_NO_PAD.encode(&png);
        assert!(!unpadded.ends_with('='));

        for img_tag in [
            r#"<image l:href="cov.png"/>"#,
            r##"<image href="#cov.png"/>"##,
            r#"<image href="cov.png"/>"#,
        ] {
            let path = dir.path().join("cov.fb2");
            let xml = format!(
                r#"<?xml version="1.0" encoding="utf-8"?><FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0" xmlns:l="{XL}"><description><title-info><book-title>Cover</book-title><coverpage>{img_tag}</coverpage><lang>UND</lang></title-info></description><body><section><image href="cov.png"/></section></body><binary id="cov.png" content-type="image/png">{unpadded}</binary></FictionBook>"#
            );
            std::fs::write(&path, xml).unwrap();
            let meta = read(&path).unwrap();
            assert_eq!(
                meta.cover.as_deref(),
                Some(png.as_slice()),
                "tag: {img_tag}"
            );
            assert!(meta.languages.is_empty(), "und lang must be skipped");

            // Removing cover must preserve shared binary referenced via unprefixed href in body.
            edit(&path, &BTreeMap::new(), Some(None)).unwrap();
            let after = std::fs::read_to_string(&path).unwrap();
            assert!(after.contains(r#"id="cov.png""#));
        }
    }

    #[test]
    fn new_title_info_is_inserted_before_document_info_in_xsd_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("no_ti.fb2");
        std::fs::write(
            &path,
            r#"<?xml version="1.0" encoding="utf-8"?><FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0"><description><document-info><id>1</id></document-info></description><body><section><p>Hi</p></section></body></FictionBook>"#,
        )
        .unwrap();

        edit(
            &path,
            &BTreeMap::from([
                ("title".into(), "Added".into()),
                ("publisher".into(), "Pub".into()),
            ]),
            None,
        )
        .unwrap();
        let after = std::fs::read_to_string(&path).unwrap();
        let ti_pos = after.find("<title-info").expect("title-info created");
        let di_pos = after
            .find("<document-info")
            .expect("document-info preserved");
        let pi_pos = after.find("<publish-info").expect("publish-info created");
        assert!(
            ti_pos < di_pos,
            "title-info must precede document-info: {after}"
        );
        assert!(
            di_pos < pi_pos,
            "publish-info must follow document-info: {after}"
        );
        assert_eq!(read(&path).unwrap().title, "Added");
        assert_eq!(read(&path).unwrap().publisher.as_deref(), Some("Pub"));
    }

    #[test]
    fn comments_preserve_plain_text_angle_brackets_while_stripping_html_tags() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("angles.fb2");
        let base = r#"<?xml version="1.0" encoding="utf-8"?><FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0"><description><title-info><book-title>Book</book-title></title-info></description><body><section><p>Hi</p></section></body></FictionBook>"#;
        std::fs::write(&path, base).unwrap();

        for plain in [
            "a < b and c > d",
            "x < 10 & y > 20",
            "<3 love > all",
            "a<b and c>d",
        ] {
            edit(
                &path,
                &BTreeMap::from([("comments".into(), plain.into())]),
                None,
            )
            .unwrap();
            assert_eq!(read(&path).unwrap().comments.as_deref(), Some(plain));
        }

        edit(
            &path,
            &BTreeMap::from([(
                "comments".into(),
                "<p>First <em>italic</em> and <strong>bold</strong>.</p><p>x < 10 &amp; y > 20<br/>Line 2</p>".into(),
            )]),
            None,
        )
        .unwrap();
        assert_eq!(
            read(&path).unwrap().comments.as_deref(),
            Some("First italic and bold.\nx < 10 & y > 20\nLine 2")
        );

        // Multibyte UTF-8 text after '<' must not panic on byte slicing in html_tag_end.
        for utf8_plain in ["x < глава 2", "<foo — bar>"] {
            edit(
                &path,
                &BTreeMap::from([("comments".into(), utf8_plain.into())]),
                None,
            )
            .unwrap();
            assert_eq!(read(&path).unwrap().comments.as_deref(), Some(utf8_plain));
        }
    }

    #[test]
    fn fb2_preserves_publish_sequence_normalizes_isbn_and_orders_publish_info_before_custom_info() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parity.fb2");
        std::fs::write(
            &path,
            r#"<?xml version="1.0" encoding="utf-8"?><FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0"><description><title-info><book-title>Book</book-title></title-info><document-info><id>1</id></document-info><custom-info info-type="note">Keep</custom-info><output mode="paid" include-all="allow"/></description><body><section><p>Hi</p></section></body></FictionBook>"#,
        )
        .unwrap();

        // Newly created <publish-info> must be inserted before <custom-info> and <output>,
        // and valid hyphenated ISBN is normalized while invalid ISBN is rejected.
        edit(
            &path,
            &BTreeMap::from([
                ("publisher".into(), "Press".into()),
                (
                    "identifiers".into(),
                    "isbn:urn:isbn:978-0-14-044913-6".into(),
                ),
            ]),
            None,
        )
        .unwrap();
        let after = std::fs::read_to_string(&path).unwrap();
        let pi_pos = after.find("<publish-info").unwrap();
        let ci_pos = after.find("<custom-info").unwrap();
        let out_pos = after.find("<output").unwrap();
        assert!(pi_pos < ci_pos && ci_pos < out_pos, "{after}");
        assert_eq!(
            read(&path)
                .unwrap()
                .identifiers
                .get("isbn")
                .map(String::as_str),
            Some("9780140449136")
        );

        // Invalid ISBN must not be written (and must be ignored on read).
        edit(
            &path,
            &BTreeMap::from([("identifiers".into(), "isbn:not-a-valid-isbn".into())]),
            None,
        )
        .unwrap();
        assert!(!std::fs::read_to_string(&path).unwrap().contains("<isbn"));
        assert!(!read(&path).unwrap().identifiers.contains_key("isbn"));

        // Preserving <publish-info><sequence> on non-empty series edits; removing only on clear.
        let seq_path = dir.path().join("pub_seq.fb2");
        std::fs::write(
            &seq_path,
            r#"<?xml version="1.0" encoding="utf-8"?><FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0"><description><title-info><book-title>Book</book-title></title-info><publish-info><isbn>978-0-306-40615-7</isbn><sequence name="PubSaga" number="2"/></publish-info></description><body><section><p>Hi</p></section></body></FictionBook>"#,
        )
        .unwrap();
        assert_eq!(
            read(&seq_path)
                .unwrap()
                .identifiers
                .get("isbn")
                .map(String::as_str),
            Some("9780306406157")
        );

        edit(
            &seq_path,
            &BTreeMap::from([
                ("series".into(), "NewSaga".into()),
                ("series_index".into(), "4".into()),
            ]),
            None,
        )
        .unwrap();
        let after_non_empty = std::fs::read_to_string(&seq_path).unwrap();
        let doc = roxmltree::Document::parse(&after_non_empty).unwrap();
        let pi = doc
            .descendants()
            .find(|n| n.tag_name().name() == "publish-info")
            .unwrap();
        assert!(
            child(pi, "sequence").is_some(),
            "<publish-info><sequence> must be preserved on non-empty series edit: {after_non_empty}"
        );
        let meta = read(&seq_path).unwrap();
        assert_eq!(meta.series.as_deref(), Some("NewSaga"));
        assert_eq!(meta.series_index, Some(4.0));

        // Clearing series removes both <title-info><sequence> and <publish-info><sequence>.
        edit(
            &seq_path,
            &BTreeMap::from([("series".into(), String::new())]),
            None,
        )
        .unwrap();
        let after_clear = std::fs::read_to_string(&seq_path).unwrap();
        assert!(!after_clear.contains("<sequence"), "{after_clear}");
        assert_eq!(read(&seq_path).unwrap().series, None);
    }

    #[test]
    fn edit_clears_src_title_info_fallbacks_while_preserving_src_lang() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("src_fallback.fb2");
        let mut jpg = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(4, 4, image::Rgb([10, 20, 30])))
            .write_to(
                &mut std::io::Cursor::new(&mut jpg),
                image::ImageFormat::Jpeg,
            )
            .unwrap();
        let encoded_cover = STANDARD.encode(&jpg);
        let xml = format!(
            r##"<?xml version="1.0" encoding="utf-8"?><FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0" xmlns:l="{XL}"><description><title-info><book-title>Translated</book-title><lang>ru</lang></title-info><src-title-info><genre>orig_genre</genre><book-title>Original</book-title><annotation><p>Source desc</p></annotation><coverpage><image l:href="#cover.jpg"/></coverpage><lang>en</lang></src-title-info></description><body><section><p>Hi</p></section></body><binary id="cover.jpg" content-type="image/jpeg">{encoded_cover}</binary></FictionBook>"##
        );
        std::fs::write(&path, xml).unwrap();

        let before = read(&path).unwrap();
        assert_eq!(before.comments.as_deref(), Some("Source desc"));
        assert_eq!(before.tags, vec!["orig_genre"]);
        assert_eq!(before.cover.as_deref(), Some(jpg.as_slice()));
        assert_eq!(before.languages, vec!["rus"]);

        edit(
            &path,
            &BTreeMap::from([
                ("comments".into(), String::new()),
                ("tags".into(), String::new()),
                ("languages".into(), "fr".into()),
            ]),
            Some(None),
        )
        .unwrap();

        let after = read(&path).unwrap();
        assert_eq!(after.comments, None);
        assert!(after.tags.is_empty());
        assert_eq!(after.cover, None);
        assert_eq!(after.languages, vec!["fra"]);

        let updated_xml = std::fs::read_to_string(&path).unwrap();
        let doc = parse_xml_dtd(&updated_xml).unwrap();
        let r = root(&doc).unwrap();
        let src = child(child(r, "description").unwrap(), "src-title-info").unwrap();
        assert_eq!(child(src, "lang").map(value).as_deref(), Some("en"));
        assert!(child(src, "annotation").is_none());
        assert!(child(src, "genre").is_none());
        assert!(child(src, "coverpage").is_none());
        assert!(
            !updated_xml.contains(r#"id="cover.jpg""#),
            "unreferenced src cover binary should be removed: {updated_xml}"
        );
    }

    #[test]
    fn read_drops_unrecognized_language_code() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad_lang.fb2");
        std::fs::write(
            &path,
            r#"<?xml version="1.0" encoding="utf-8"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0">
  <description><title-info><book-title>T</book-title><lang>xx-garbage</lang></title-info></description>
  <body><section><p>Hi</p></section></body>
</FictionBook>"#,
        )
        .unwrap();
        assert!(read(&path).unwrap().languages.is_empty());
    }
}
