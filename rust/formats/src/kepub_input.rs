//! Remove Kobo presentation markup while keeping the original EPUB package and resources.
use crate::{
    kepub::{Edits, apply},
    metadata::{self, package_path, resolve, xml_source},
};
use roxmltree::{Document, Node, ParsingOptions};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::File,
    io::Write,
    path::Path,
};
use zip::{ZipArchive, ZipWriter};
type Result<T> = std::result::Result<T, String>;
const DUMMY_TITLE: &str = "kobo-title-page-generated-by-calibre";
const DUMMY_COVER: &str = "kobo-cover-image-generated-by-calibre";
const COOKIE: &str = "calibre-removed-css-for-kobo";
fn parse(s: &str) -> Result<Document<'_>> {
    Document::parse_with_options(
        s,
        ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        },
    )
    .map_err(|e| e.to_string())
}
fn xhtml(n: Node<'_, '_>, tag: &str) -> bool {
    n.tag_name().name() == tag
        && matches!(
            n.tag_name().namespace(),
            None | Some("http://www.w3.org/1999/xhtml")
        )
}
fn filename(href: Option<&str>) -> &str {
    href.unwrap_or("").rsplit('/').next().unwrap_or("")
}
fn is_kobo_script_name(name: &str) -> bool {
    name == "kobo.js" || (name.starts_with("rune-kobo-") && name.ends_with(".js"))
}

fn presentation(n: Node<'_, '_>) -> bool {
    (xhtml(n, "style")
        && matches!(
            n.attribute("id"),
            Some("kobostylehacks" | "kepubify-extra-css" | "koboSpanStyle")
        ))
        || (xhtml(n, "script")
            && n.attribute("type") == Some("text/javascript")
            && is_kobo_script_name(filename(n.attribute("src"))))
        || (xhtml(n, "link")
            && n.attribute("rel") == Some("stylesheet")
            && n.attribute("type") == Some("text/css")
            && filename(n.attribute("href")) == "kobo.css")
        || (n.is_comment() && n.text() == Some(" kobo-style "))
}
fn unwrap(source: &str, n: Node<'_, '_>, edits: &mut Edits) {
    let range = n.range();
    if let (Some(first), Some(last)) = (n.first_child(), n.last_child()) {
        edits.push((range.start..first.range().start, String::new()));
        edits.push((last.range().end..range.end, String::new()));
    } else if !source[range.clone()].is_empty() {
        edits.push((range, String::new()));
    }
}
pub(crate) fn clean_document(source: &str) -> Result<String> {
    if !["kobo", "book-columns", COOKIE]
        .iter()
        .any(|s| source.contains(s))
    {
        return Ok(source.into());
    }
    let fixed;
    let (source, doc) = match parse(source) {
        Ok(d) => (source, d),
        Err(original) => {
            fixed = ebook_rs::dom::sanitize_and_repair_xml(source);
            match parse(&fixed) {
                Ok(d) => (fixed.as_str(), d),
                Err(_) => return Err(original),
            }
        }
    };
    let mut edits = Edits::new();
    let mut unwrapped = HashSet::new();
    for n in doc.descendants() {
        if n.ancestors().skip(1).any(presentation) {
            continue;
        }
        if presentation(n) {
            edits.push((n.range(), String::new()));
            continue;
        }
        if xhtml(n, "div")
            && n.attribute("id") == Some("book-inner")
            && let Some(parent) = n.parent_element()
            && xhtml(parent, "div")
            && parent.attribute("id") == Some("book-columns")
            && parent.parent_element().is_some_and(|p| xhtml(p, "body"))
        {
            if unwrapped.insert(parent.id()) {
                unwrap(source, parent, &mut edits);
            }
            unwrap(source, n, &mut edits);
        } else if xhtml(n, "span")
            && n.attribute("class") == Some("koboSpan")
            && n.attribute("id").is_some_and(|s| s.starts_with("kobo."))
        {
            unwrap(source, n, &mut edits);
        } else if xhtml(n, "style") && n.attribute("type").unwrap_or("text/css") == "text/css" {
            for t in n.children().filter(|n| n.is_text()) {
                let raw = &source[t.range()];
                let clean = restore_css(raw);
                if clean != raw {
                    edits.push((t.range(), clean));
                }
            }
        }
    }
    Ok(apply(source.into(), edits))
}
/// Restore only calibre's top-level @page comments and renamed declaration
/// properties. A publisher's string or ordinary comment containing a cookie is literal.
pub(crate) fn restore_css(source: &str) -> String {
    if !source.contains(COOKIE) {
        return source.into();
    }
    let b = source.as_bytes();
    let mut i = 0;
    let mut depth = 0usize;
    let mut property = false;
    let mut edits = Edits::new();
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' => {
                let q = b[i];
                i += 1;
                while i < b.len() {
                    let c = b[i];
                    i += 1;
                    if c == b'\\' {
                        i = (i + 1).min(b.len());
                    } else if c == q {
                        break;
                    }
                }
                property = false;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                let Some(end) = source[i + 2..].find("*/").map(|v| i + 2 + v) else {
                    break;
                };
                if depth == 0
                    && let Some(css) = source[i + 2..end]
                        .strip_prefix(" calibre-removed-css-for-kobo: ")
                        .and_then(|s| s.strip_suffix(' '))
                    && css.trim_start().to_ascii_lowercase().starts_with("@page")
                {
                    edits.push((i..end + 2, css.replace("*\u{200c}/", "*/")));
                }
                i = end + 2;
            }
            b'{' => {
                depth += 1;
                property = true;
                i += 1;
            }
            b'}' => {
                depth = depth.saturating_sub(1);
                property = false;
                i += 1;
            }
            b';' => {
                property = true;
                i += 1;
            }
            b if b.is_ascii_whitespace() => i += 1,
            b'-' if property && depth > 0 => {
                for prop in ["widows", "orphans"] {
                    let pref = format!("-{COOKIE}-{prop}");
                    if source[i..].starts_with(&pref)
                        && source[i + pref.len()..].trim_start().starts_with(':')
                    {
                        edits.push((i..i + pref.len(), prop.into()));
                        break;
                    }
                }
                property = false;
                i += 1;
            }
            _ => {
                property = false;
                i += 1;
            }
        }
    }
    apply(source.into(), edits)
}
fn stylesheet(z: &mut ZipArchive<File>, name: &str) -> Result<Option<Vec<u8>>> {
    let raw = metadata::entry(z, name, 16 * 1024 * 1024)?;
    if matches!(
        encoding_rs::Encoding::for_bom(&raw),
        Some((e, _)) if e==encoding_rs::UTF_16LE || e==encoding_rs::UTF_16BE
    ) {
        let (text, encoding) = metadata::decode_xml(&raw, name)?;
        let new = restore_css(&text);
        return Ok((new != text).then(|| encoding.encode(&new)));
    }
    if !raw.windows(COOKIE.len()).any(|v| v == COOKIE.as_bytes()) {
        return Ok(None);
    }
    if let Ok(text) = std::str::from_utf8(&raw) {
        let new = restore_css(text);
        return Ok((new != text).then(|| new.into_bytes()));
    }
    // The markers and property names are ASCII. Map each byte reversibly so
    // editing those markers never re-encodes a publisher's legacy stylesheet.
    let text: String = raw.iter().copied().map(char::from).collect();
    let new = restore_css(&text);
    Ok((new != text).then(|| new.chars().map(|c| c as u8).collect()))
}
pub(crate) fn write(source: &Path, out: &mut File) -> Result<()> {
    metadata::check_epub_content(source)?;
    let mut z = ZipArchive::new(File::open(source).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let package = package_path(&mut z)?;
    let (opf, enc) = xml_source(&mut z, &package)?;
    let doc = parse(&opf)?;
    let elements = doc.descendants().filter(|n| n.is_element());
    let mut items = HashMap::new();
    let mut types = BTreeMap::new();
    for n in elements.clone().filter(|n| {
        n.tag_name().name() == "item"
            && n.parent_element()
                .is_some_and(|p| p.tag_name().name() == "manifest")
    }) {
        if let (Some(id), Some(path)) = (
            n.attribute("id"),
            n.attribute("href").and_then(|h| resolve(&package, h)),
        ) {
            items.insert(id, path.clone());
            types.insert(path, n.attribute("media-type").unwrap_or(""));
        }
    }
    let mut removed = HashSet::new();
    for i in 0..z.len() {
        let f = z.by_index(i).map_err(|e| e.to_string())?;
        let name = f.name().map_err(|e| e.to_string())?;
        let base = filename(Some(&name));
        let mime = types.get(name.as_ref()).copied();
        if name.contains(DUMMY_COVER)
            || (is_kobo_script_name(base)
                && matches!(
                    mime,
                    None | Some("application/javascript" | "text/javascript")
                ))
            || (base == "kobo.css" && matches!(mime, None | Some("text/css")))
        {
            removed.insert(name.into_owned());
        }
    }
    if let Some(title) = elements
        .clone()
        .filter(|n| n.tag_name().name() == "itemref" && n.attribute("linear") != Some("no"))
        .find_map(|n| items.get(n.attribute("idref")?))
        && title.contains(DUMMY_TITLE)
    {
        removed.insert(title.clone());
    }
    let ids: HashSet<_> = items
        .iter()
        .filter(|(_, p)| removed.contains(*p))
        .map(|(&id, _)| id)
        .collect();
    let mut opf_edits = Vec::new();
    for n in elements {
        let drop = match n.tag_name().name() {
            "item" => n.attribute("id").is_some_and(|id| ids.contains(id)),
            "itemref" => n.attribute("idref").is_some_and(|id| ids.contains(id)),
            "reference" => n
                .attribute("href")
                .and_then(|h| resolve(&package, h))
                .is_some_and(|p| removed.contains(&p)),
            "meta" => {
                (n.attribute("name") == Some("cover")
                    && n.attribute("content").is_some_and(|id| ids.contains(id)))
                    || n.attribute("refines")
                        .and_then(|v| v.strip_prefix('#'))
                        .is_some_and(|id| ids.contains(id))
            }
            _ => false,
        };
        if drop {
            opf_edits.push((n.range(), String::new()));
        } else if n.tag_name().name() == "spine"
            && let Some(a) = n.attribute_node("toc")
            && ids.contains(a.value())
        {
            opf_edits.push((a.range(), String::new()));
        }
    }
    let mut changed_opf = if opf_edits.is_empty() {
        None
    } else {
        Some(enc.encode(&apply(opf.clone(), opf_edits)))
    };
    let mut w = ZipWriter::new(out);
    w.set_raw_comment(z.comment().to_vec().into_boxed_slice())
        .map_err(|e| e.to_string())?;
    for index in 0..z.len() {
        let name = z
            .by_index(index)
            .map_err(|e| e.to_string())?
            .name()
            .map_err(|e| e.to_string())?
            .into_owned();
        if removed.contains(&name) {
            continue;
        }
        let mut data = None;
        if name == package {
            data = changed_opf.take();
        } else if let Some(mt) = types.get(&name).copied().or_else(|| {
            match name.rsplit('.').next()?.to_ascii_lowercase().as_str() {
                "css" => Some("text/css"),
                "htm" | "html" | "xhtml" => Some("application/xhtml+xml"),
                _ => None,
            }
        }) && matches!(
            mt,
            "application/xhtml+xml"
                | "text/html"
                | "text/css"
                | "text/x-oeb-document"
                | "text/x-oeb1-document"
        ) {
            if mt == "text/css" {
                data = stylesheet(&mut z, &name)?;
            } else {
                let (raw, codec) = xml_source(&mut z, &name)?;
                let next = clean_document(&raw).map_err(|e| format!("{name}: {e}"))?;
                if next != raw {
                    data = Some(codec.encode(&next));
                }
            }
        }
        let f = z.by_index(index).map_err(|e| e.to_string())?;
        if let Some(data) = data {
            w.start_file(&name, f.options())
                .map_err(|e| e.to_string())?;
            w.write_all(&data).map_err(|e| e.to_string())?;
        } else {
            w.raw_copy_file(f).map_err(|e| e.to_string())?;
        }
    }
    w.finish().map_err(|e| e.to_string())?;
    Ok(())
}
pub(crate) fn cleaned(source: &Path) -> Result<tempfile::NamedTempFile> {
    let mut temp = tempfile::Builder::new()
        .suffix(".epub")
        .tempfile()
        .map_err(|e| e.to_string())?;
    write(source, temp.as_file_mut())?;
    temp.as_file_mut().flush().map_err(|e| e.to_string())?;
    Ok(temp)
}
