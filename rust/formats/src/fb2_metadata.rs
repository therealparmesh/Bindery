//! Edit FictionBook's description and referenced artwork without serializing its prose.
use crate::escape_xml_text as xml_escape;
use crate::metadata::{
    BookMetadata, decode_xml, element_inner_range, expand_self_closing, node_text as value,
    parse_xml_dtd, save_edited,
};
use base64::{Engine, engine::general_purpose::STANDARD};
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
fn used_in_body(root: Node<'_, '_>, id: &str) -> bool {
    !id.is_empty()
        && root.descendants().any(|n| {
            n.is_element()
                && n.tag_name().name() == "image"
                && n.attribute((XL, "href")).and_then(|h| h.strip_prefix('#')) == Some(id)
                && !n
                    .ancestors()
                    .any(|a| a.is_element() && a.tag_name().name() == "coverpage")
        })
}
fn cover_id<'a>(ti: Node<'a, 'a>) -> Option<&'a str> {
    child(child(ti, "coverpage")?, "image")?
        .attribute((XL, "href"))?
        .strip_prefix('#')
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
        if let Some(edit) = expand_self_closing(self.source, n, v) {
            self.edits.push(edit);
        } else {
            let text = &self.source[n.range()];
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
    let pi = desc.and_then(|n| child(n, "publish-info"));
    let mut changes = Change {
        source: &xml,
        edits: Vec::new(),
    };
    let mut replaced_ti_tags: Vec<&str> = Vec::new();
    let mut new_ti_items: Vec<(&str, String)> = Vec::new();
    let mut publishing = String::new();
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
                (
                    "lang",
                    if short.is_empty() {
                        String::new()
                    } else {
                        member("lang", short, ns)
                    },
                    false,
                )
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
                (
                    "year",
                    if y.is_empty() {
                        String::new()
                    } else {
                        member("year", y, ns)
                    },
                    true,
                )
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
        if let Some(p) = pi {
            for old in named(p, element) {
                changes.edits.push((old.range(), String::new()));
            }
        }
        if !publication {
            replaced_ti_tags.push(element);
        }
        if !new.is_empty() {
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
        if let Some(cid) = ti.and_then(cover_id)
            && !used_in_body(r, cid)
        {
            for bin in named(r, "binary").filter(|v| v.attribute("id") == Some(cid)) {
                changes.edits.push((bin.range(), String::new()));
            }
        }
    } else if let Some(Some(image)) = cover {
        let (encoded_bytes, content_type, default_ext) = match image::guess_format(image) {
            Ok(image::ImageFormat::Jpeg) => (image.to_vec(), "image/jpeg", "jpg"),
            Ok(image::ImageFormat::Png) => (image.to_vec(), "image/png", "png"),
            _ => {
                let mut v = Vec::new();
                let img = image::load_from_memory(image).map_err(err)?.to_rgb8();
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut v, 90)
                    .encode_image(&img)
                    .map_err(err)?;
                (v, "image/jpeg", "jpg")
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
        replaced_ti_tags.push("coverpage");
        new_ti_items.push(("coverpage", tag("coverpage", &image, ns)));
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
    let mut sections = String::new();
    if !replaced_ti_tags.is_empty() || !new_ti_items.is_empty() {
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

        // Reorder children in place while preserving original `<title-info ...>` attributes & namespaces.
        if let Some(n) = ti {
            if let Some(edit) = expand_self_closing(&xml, n, &ordered_ti) {
                if !ordered_ti.is_empty() {
                    changes.edits.push(edit);
                }
            } else if let Some(inner) = element_inner_range(&xml, n) {
                changes.edits.push((inner, ordered_ti));
            } else {
                changes
                    .edits
                    .push((n.range(), tag("title-info", &ordered_ti, ns)));
            }
        } else if !ordered_ti.is_empty() {
            sections += &tag("title-info", &ordered_ti, ns);
        }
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
    let dom = ebook_rs::EbookDomTree::parse(html);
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
}
