//! Lossless Kobo KEPUB instrumentation and stripping on a staged EPUB copy.
use crate::metadata::{
    epub_has_encrypted_content, package_path, parse_xml_dtd, resolve, save_edited, xml_source,
};
use roxmltree::Node;
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::Write,
    ops::Range,
    path::Path,
};
use zip::{ZipArchive, ZipWriter};

fn restore_css(css: &str) -> String {
    let mut output = String::new();
    let mut rest = css;
    while let Some((before, comment)) = rest.split_once("/* calibre-removed-css-for-kobo: ") {
        let Some((rule, tail)) = comment.split_once(" */") else {
            break;
        };
        output.push_str(before);
        output.push_str(&rule.replace("*\u{200c}/", "*/"));
        rest = tail;
    }
    output.push_str(rest);
    output
        .replace("-calibre-removed-css-for-kobo-widows", "widows")
        .replace("-calibre-removed-css-for-kobo-orphans", "orphans")
}

fn replace_bytes(haystack: &[u8], needle: &[u8], replacement: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(haystack.len());
    let mut i = 0;
    while i < haystack.len() {
        if haystack[i..].starts_with(needle) {
            out.extend_from_slice(replacement);
            i += needle.len();
        } else {
            out.push(haystack[i]);
            i += 1;
        }
    }
    out
}

fn restore_css_bytes(bytes: &[u8]) -> Option<Vec<u8>> {
    if let Ok((text, codec)) = crate::metadata::decode_xml(bytes, "stylesheet.css") {
        let cleaned = restore_css(&text);
        return (cleaned != text).then(|| codec.encode(&cleaned));
    }
    const COOKIE: &[u8] = b"calibre-removed-css-for-kobo";
    if !bytes.windows(COOKIE.len()).any(|w| w == COOKIE) {
        return None;
    }
    const OPEN: &[u8] = b"/* calibre-removed-css-for-kobo: ";
    const CLOSE: &[u8] = b" */";
    let mut out = Vec::with_capacity(bytes.len());
    let mut rest = bytes;
    while let Some(pos) = rest.windows(OPEN.len()).position(|w| w == OPEN) {
        let after_open = &rest[pos + OPEN.len()..];
        let Some(end) = after_open.windows(CLOSE.len()).position(|w| w == CLOSE) else {
            break;
        };
        out.extend_from_slice(&rest[..pos]);
        out.extend_from_slice(&replace_bytes(
            &after_open[..end],
            "*\u{200c}/".as_bytes(),
            b"*/",
        ));
        rest = &after_open[end + CLOSE.len()..];
    }
    out.extend_from_slice(rest);
    let out = replace_bytes(&out, b"-calibre-removed-css-for-kobo-widows", b"widows");
    let out = replace_bytes(&out, b"-calibre-removed-css-for-kobo-orphans", b"orphans");
    (out != bytes).then_some(out)
}

// Slice out tags only. Re-serializing the DOM can alter whitespace, entity
// spelling and namespace prefixes in the publisher's content.
fn unwrap_tag(node: Node<'_, '_>, cuts: &mut Vec<Range<usize>>) {
    let range = node.range();
    // Adjacent text and CDATA can share a node with a truncated source range.
    // Start after all attributes so a quoted '>' cannot end the opening tag.
    let src = node.document().input_text();
    let after_attrs = node
        .attributes()
        .next_back()
        .map_or(range.start, |a| a.range().end);
    let Some(end) = src[after_attrs..range.end].find('>') else {
        return;
    };
    let content = after_attrs + end + 1;
    if let Some(close) = src[content..range.end].rfind("</") {
        cuts.extend([range.start..content, content + close..range.end]);
    } else if src[range.clone()].ends_with("/>") {
        cuts.push(range);
    }
}

fn without_ranges(src: &str, mut cuts: Vec<Range<usize>>) -> String {
    cuts.sort_unstable_by_key(|r| r.start);
    let mut out = String::with_capacity(src.len());
    let mut pos = 0;
    for r in cuts {
        if pos < r.start {
            out.push_str(&src[pos..r.start]);
        }
        pos = pos.max(r.end);
    }
    out.push_str(&src[pos..]);
    out
}

fn clean_html(src: &str) -> Result<String, String> {
    let doc = parse_xml_dtd(src).map_err(|e| e.to_string())?;
    let mut cuts = Vec::new();

    for n in doc.descendants() {
        if n.is_comment() && n.text() == Some(" kobo-style ") {
            cuts.push(n.range());
        }
        if !n.is_element()
            || !matches!(
                n.tag_name().namespace(),
                None | Some("http://www.w3.org/1999/xhtml")
            )
        {
            continue;
        }
        let id = n.attribute("id").unwrap_or_default();
        let filename = |attr| n.attribute(attr).and_then(|s| s.rsplit('/').next());
        match n.tag_name().name() {
            "style"
                if matches!(
                    id,
                    "kobostylehacks" | "kepubify-extra-css" | "koboSpanStyle"
                ) =>
            {
                cuts.push(n.range())
            }

            "link"
                if n.attribute("rel") == Some("stylesheet")
                    && n.attribute("type") == Some("text/css")
                    && filename("href") == Some("kobo.css") =>
            {
                cuts.push(n.range())
            }
            "script"
                if n.attribute("type") == Some("text/javascript")
                    && filename("src") == Some("kobo.js") =>
            {
                cuts.push(n.range())
            }
            "span" if n.attribute("class") == Some("koboSpan") && id.starts_with("kobo.") => {
                unwrap_tag(n, &mut cuts)
            }
            "div"
                if id == "book-columns"
                    && n.parent_element().is_some_and(|p| p.has_tag_name("body")) =>
            {
                if let Some(inner) = n
                    .children()
                    .find(|c| c.has_tag_name("div") && c.attribute("id") == Some("book-inner"))
                {
                    unwrap_tag(n, &mut cuts);
                    unwrap_tag(inner, &mut cuts);
                }
            }
            _ => {}
        }
    }
    let mut result = without_ranges(src, cuts);
    if result.contains("calibre-removed-css-for-kobo") {
        let doc = parse_xml_dtd(&result).map_err(|e| e.to_string())?;
        let is_css_style = |n: &Node<'_, '_>| {
            n.has_tag_name("style") && n.attribute("type").unwrap_or("text/css") == "text/css"
        };
        let styles: Vec<_> = doc
            .descendants()
            .filter(|n| is_css_style(n) && !n.ancestors().skip(1).any(|a| is_css_style(&a)))
            .map(|n| n.range())
            .collect();
        for r in styles.into_iter().rev() {
            result.replace_range(r.clone(), &restore_css(&result[r]));
        }
    }
    parse_xml_dtd(&result).map_err(|e| e.to_string())?;
    Ok(result)
}

fn clean_package(
    src: &str,
    package: &str,
    removed: &mut HashSet<String>,
    documents: &mut HashMap<String, bool>,
) -> Result<String, String> {
    let doc = parse_xml_dtd(src).map_err(|e| e.to_string())?;
    let first = doc
        .descendants()
        .find(|n| n.has_tag_name("itemref") && n.attribute("linear") != Some("no"))
        .and_then(|n| n.attribute("idref"));
    let mut ids = HashSet::new();
    let mut cuts = Vec::new();
    for item in doc.descendants().filter(|n| n.has_tag_name("item")) {
        let Some(path) = item.attribute("href").and_then(|h| resolve(package, h)) else {
            continue;
        };
        let mime = item.attribute("media-type").unwrap_or_default();
        let filename = path.rsplit('/').next().unwrap_or_default();
        if matches!(
            (mime, filename),
            ("application/javascript", "kobo.js") | ("text/css", "kobo.css")
        ) || path.contains("kobo-cover-image-generated-by-calibre")
            || (first.is_some()
                && item.attribute("id") == first
                && path.contains("kobo-title-page-generated-by-calibre"))
        {
            if let Some(id) = item.attribute("id") {
                ids.insert(id);
            }
            cuts.push(item.range());
            removed.insert(path);
        } else if matches!(mime, "application/xhtml+xml" | "text/html" | "text/css") {
            documents.insert(path, mime == "text/css");
        }
    }
    for n in doc.descendants().filter(Node::is_element) {
        if n.attribute("idref").is_some_and(|id| ids.contains(id))
            || (n.has_tag_name("meta")
                && n.attribute("name") == Some("cover")
                && n.attribute("content").is_some_and(|id| ids.contains(id)))
            || (n.has_tag_name("reference")
                && n.attribute("href")
                    .and_then(|h| resolve(package, h))
                    .is_some_and(|p| removed.contains(&p)))
        {
            cuts.push(n.range());
        }
    }
    Ok(without_ranges(src, cuts))
}

fn is_xhtml_node(n: Node<'_, '_>) -> bool {
    n.is_element()
        && matches!(
            n.tag_name().namespace(),
            None | Some("http://www.w3.org/1999/xhtml")
        )
}

fn is_skip_container(tag: &str) -> bool {
    matches!(
        tag,
        "script"
            | "style"
            | "pre"
            | "code"
            | "svg"
            | "math"
            | "textarea"
            | "title"
            | "rt"
            | "rp"
            | "option"
            | "noscript"
    )
}

fn is_block_container(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "li"
            | "blockquote"
            | "dt"
            | "dd"
            | "figcaption"
            | "caption"
            | "td"
            | "th"
    )
}

fn tag_prefix<'a>(src: &'a str, n: Node<'_, '_>) -> Option<&'a str> {
    let raw = &src[n.range()];
    let name = raw
        .strip_prefix('<')?
        .split(|c: char| c.is_whitespace() || c == '/' || c == '>')
        .next()?;
    name.split_once(':').map(|(prefix, _)| prefix)
}

fn qualified(prefix: Option<&str>, local: &str) -> String {
    match prefix {
        Some(p) if !p.is_empty() => format!("{p}:{local}"),
        _ => local.to_owned(),
    }
}

/// Split raw XML text content into sentence slices while preserving original
/// entity spellings and byte-for-byte text content.
fn split_sentence_slices(raw: &str) -> Vec<&str> {
    let mut slices = Vec::new();
    let mut start = 0usize;
    let mut chars = raw.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        let is_ender = matches!(ch, '.' | '!' | '?' | '。' | '！' | '？' | '…');
        if !is_ender {
            continue;
        }
        // Keep closing quotes/brackets attached to the sentence.
        let mut end = idx + ch.len_utf8();
        while let Some(&(next_idx, next_ch)) = chars.peek() {
            if matches!(
                next_ch,
                '"' | '\'' | ')' | ']' | '»' | '”' | '’' | '」' | '』'
            ) {
                end = next_idx + next_ch.len_utf8();
                chars.next();
            } else {
                break;
            }
        }
        let mut split_at = None;
        if let Some(&(_, next_ch)) = chars.peek() {
            if next_ch.is_whitespace() {
                // Include trailing whitespace with the preceding sentence, matching Kobo spans.
                while let Some(&(ws_idx, ws_ch)) = chars.peek() {
                    if ws_ch.is_whitespace() {
                        end = ws_idx + ws_ch.len_utf8();
                        chars.next();
                    } else {
                        break;
                    }
                }
                if end < raw.len() {
                    split_at = Some(end);
                }
            } else if matches!(ch, '。' | '！' | '？') && end < raw.len() {
                split_at = Some(end);
            }
        }
        if let Some(at) = split_at {
            slices.push(&raw[start..at]);
            start = at;
        }
    }
    if start < raw.len() {
        slices.push(&raw[start..]);
    }
    slices
}

fn collect_span_edits(
    node: Node<'_, '_>,
    src: &str,
    span_tag: &str,
    body_content: Range<usize>,
    para_idx: &mut usize,
    sent_idx: &mut usize,
    edits: &mut Vec<(Range<usize>, String)>,
) -> Result<(), String> {
    let parent_range = node.range();
    for child in node.children() {
        if child.is_text() {
            let range = child.range();
            if range.start < body_content.start
                || range.end > body_content.end
                || range.start < parent_range.start
                || range.end > parent_range.end
            {
                return Err("Internal DTD entity expansion cannot be instrumented in place".into());
            }
            let raw = &src[range.clone()];
            if raw.trim().is_empty()
                || raw.starts_with("<![CDATA[")
                || src[range.end..].starts_with("<![CDATA[")
            {
                continue;
            }
            if *para_idx == 0 {
                *para_idx = 1;
                *sent_idx = 0;
            }
            let mut wrapped = String::with_capacity(raw.len() + 64);
            for piece in split_sentence_slices(raw) {
                if piece.trim().is_empty() {
                    wrapped.push_str(piece);
                } else {
                    *sent_idx += 1;
                    wrapped.push('<');
                    wrapped.push_str(span_tag);
                    wrapped.push_str(" class=\"koboSpan\" id=\"kobo.");
                    wrapped.push_str(&para_idx.to_string());
                    wrapped.push('.');
                    wrapped.push_str(&sent_idx.to_string());
                    wrapped.push_str("\">");
                    wrapped.push_str(piece);
                    wrapped.push_str("</");
                    wrapped.push_str(span_tag);
                    wrapped.push('>');
                }
            }
            edits.push((range, wrapped));
            continue;
        }
        if !child.is_element() || !is_xhtml_node(child) {
            continue;
        }
        let name = child.tag_name().name();
        if is_skip_container(name) {
            continue;
        }
        if is_block_container(name)
            || (name == "div"
                && child.children().any(|c| {
                    c.is_text()
                        && c.range().start >= child.range().start
                        && c.range().end <= child.range().end
                        && !src[c.range()].trim().is_empty()
                }))
        {
            *para_idx += 1;
            *sent_idx = 0;
            collect_span_edits(
                child,
                src,
                span_tag,
                body_content.clone(),
                para_idx,
                sent_idx,
                edits,
            )?;
        } else {
            collect_span_edits(
                child,
                src,
                span_tag,
                body_content.clone(),
                para_idx,
                sent_idx,
                edits,
            )?;
        }
    }
    Ok(())
}

fn instrument_html(src: &str) -> Result<String, String> {
    let doc = parse_xml_dtd(src).map_err(|e| e.to_string())?;
    if doc.descendants().any(|n| {
        is_xhtml_node(n)
            && ((n.tag_name().name() == "div" && n.attribute("id") == Some("book-columns"))
                || (n.tag_name().name() == "span"
                    && n.attribute("class") == Some("koboSpan")
                    && n.attribute("id").is_some_and(|id| id.starts_with("kobo."))))
    }) {
        return Ok(src.to_owned());
    }
    let Some(body) = doc
        .descendants()
        .find(|n| is_xhtml_node(*n) && n.tag_name().name() == "body")
    else {
        return Ok(src.to_owned());
    };
    let range = body.range();
    if src[range.clone()].ends_with("/>") {
        return Ok(src.to_owned());
    }
    let after_attrs = body
        .attributes()
        .next_back()
        .map_or(range.start, |a| a.range().end);
    let Some(open_rel) = src[after_attrs..range.end].find('>') else {
        return Ok(src.to_owned());
    };
    let content_start = after_attrs + open_rel + 1;
    let Some(close_rel) = src[content_start..range.end].rfind("</") else {
        return Ok(src.to_owned());
    };
    let content_end = content_start + close_rel;

    let prefix = tag_prefix(src, body);
    let div_tag = qualified(prefix, "div");
    let span_tag = qualified(prefix, "span");

    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    let mut para_idx = 0usize;
    let mut sent_idx = 0usize;
    collect_span_edits(
        body,
        src,
        &span_tag,
        content_start..content_end,
        &mut para_idx,
        &mut sent_idx,
        &mut edits,
    )?;
    edits.push((
        content_start..content_start,
        format!("<{div_tag} id=\"book-columns\"><{div_tag} id=\"book-inner\">"),
    ));
    edits.push((
        content_end..content_end,
        format!("</{div_tag}></{div_tag}>"),
    ));

    edits.sort_by_key(|(r, _)| (r.start, r.end));
    let mut out = src.to_owned();
    let mut before = out.len();
    for (r, replacement) in edits.into_iter().rev() {
        if r.end > before {
            return Err("Overlapping KEPUB span edits".into());
        }
        before = r.start;
        out.replace_range(r, &replacement);
    }
    parse_xml_dtd(&out).map_err(|e| e.to_string())?;
    Ok(out)
}

fn spine_chapters(src: &str, package: &str) -> Result<HashSet<String>, String> {
    let doc = parse_xml_dtd(src).map_err(|e| e.to_string())?;
    let mut manifest = HashMap::new();
    for item in doc.descendants().filter(|n| n.has_tag_name("item")) {
        let Some(id) = item.attribute("id") else {
            continue;
        };
        let Some(path) = item.attribute("href").and_then(|h| resolve(package, h)) else {
            continue;
        };
        let mime = item.attribute("media-type").unwrap_or_default();
        let is_nav = item
            .attribute("properties")
            .is_some_and(|p| p.split_whitespace().any(|tok| tok == "nav"));
        if matches!(mime, "application/xhtml+xml" | "text/html") && !is_nav {
            manifest.insert(id, path);
        }
    }
    let mut chapters = HashSet::new();
    for itemref in doc.descendants().filter(|n| n.has_tag_name("itemref")) {
        if let Some(idref) = itemref.attribute("idref")
            && let Some(path) = manifest.get(idref)
        {
            chapters.insert(path.clone());
        }
    }
    Ok(chapters)
}

/// Losslessly instrument a staged EPUB copy with Kobo `#book-columns` /
/// `#book-inner` wrappers and `koboSpan` sentence spans while copying OPF,
/// `toc.ncx`, `nav.xhtml`, CSS, fonts, and images byte-for-byte.
pub fn kepubify_staged(path: &Path) -> Result<(), String> {
    if epub_has_encrypted_content(path)? {
        return Err("This EPUB has encrypted content and cannot be converted.".into());
    }
    let mut archive =
        ZipArchive::new(File::open(path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let package = package_path(&mut archive)?;
    let (opf_src, _) = xml_source(&mut archive, &package)?;
    let chapters = spine_chapters(&opf_src, &package)?;
    if chapters.is_empty() {
        return Err("EPUB has no spine chapters to instrument".into());
    }
    save_edited(path, move |out| {
        let mut writer = ZipWriter::new(out);
        writer
            .set_raw_comment(archive.comment().to_vec().into_boxed_slice())
            .map_err(|e| e.to_string())?;
        for i in 0..archive.len() {
            let name = archive
                .by_index(i)
                .map_err(|e| e.to_string())?
                .name()
                .map_err(|e| e.to_string())?
                .into_owned();
            if name == "META-INF/signatures.xml" {
                continue;
            }
            let data = if chapters.contains(&name) {
                let (text, codec) = xml_source(&mut archive, &name)?;
                let instrumented = instrument_html(&text).map_err(|e| format!("{name}: {e}"))?;
                (instrumented != text).then(|| codec.encode(&instrumented))
            } else {
                None
            };
            let entry = archive.by_index(i).map_err(|e| e.to_string())?;
            if let Some(bytes) = data {
                writer
                    .start_file(name, entry.options())
                    .map_err(|e| e.to_string())?;
                writer.write_all(&bytes).map_err(|e| e.to_string())?;
            } else {
                writer.raw_copy_file(entry).map_err(|e| e.to_string())?;
            }
        }
        writer.finish().map_err(|e| e.to_string())?;
        drop(archive);
        Ok(())
    })
}

/// Caller supplies a staged copy. Encrypted books pass through unmodified.
/// Replace the copy only after the entire output archive has been finalized.
pub fn unkepubify_staged(path: &Path) -> Result<(), String> {
    if epub_has_encrypted_content(path)? {
        return Ok(());
    }
    let mut archive =
        ZipArchive::new(File::open(path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let package = package_path(&mut archive)?;
    let (src, encoding) = xml_source(&mut archive, &package)?;
    let mut removed = HashSet::new();
    let mut documents = HashMap::new();
    let opf = clean_package(&src, &package, &mut removed, &mut documents)?;
    save_edited(path, move |out| {
        let mut writer = ZipWriter::new(out);
        writer
            .set_raw_comment(archive.comment().to_vec().into_boxed_slice())
            .map_err(|e| e.to_string())?;
        for i in 0..archive.len() {
            let name = archive
                .by_index(i)
                .map_err(|e| e.to_string())?
                .name()
                .map_err(|e| e.to_string())?
                .into_owned();
            if removed.contains(&name) || name == "META-INF/signatures.xml" {
                continue;
            }
            let data = if name == package {
                (opf != src).then(|| encoding.encode(&opf))
            } else if let Some(sheet) = documents.get(&name) {
                if *sheet {
                    let raw = crate::metadata::entry(&mut archive, &name, 16 * 1024 * 1024)?;
                    restore_css_bytes(&raw)
                } else {
                    let (text, codec) = xml_source(&mut archive, &name)?;
                    let cleaned = clean_html(&text).map_err(|e| format!("{name}: {e}"))?;
                    (cleaned != text).then(|| codec.encode(&cleaned))
                }
            } else {
                None
            };
            let entry = archive.by_index(i).map_err(|e| e.to_string())?;
            if let Some(bytes) = data {
                writer
                    .start_file(name, entry.options())
                    .map_err(|e| e.to_string())?;
                writer.write_all(&bytes).map_err(|e| e.to_string())?;
            } else {
                writer.raw_copy_file(entry).map_err(|e| e.to_string())?;
            }
        }
        writer.finish().map_err(|e| e.to_string())?;
        drop(archive);
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::xml;
    use zip::write::SimpleFileOptions;

    fn fixture(path: &Path, chapter: &str, encrypted: bool) {
        let mut zip = ZipWriter::new(File::create(path).unwrap());
        for (name, body) in [
            ("mimetype", "application/epub+zip"),
            (
                "META-INF/container.xml",
                r#"<container><rootfile full-path="OPS/content.opf"/></container>"#,
            ),
            (
                "OPS/content.opf",
                r#"<package><metadata><meta name="cover" content="img"/></metadata><manifest>
            <item id="title" href="kobo-title-page-generated-by-calibre.xhtml" media-type="application/xhtml+xml"/>
            <item id="img" href="kobo-cover-image-generated-by-calibre.jpg" media-type="image/jpeg"/>
            <item id="chapter" href="chapter%201.xhtml" media-type="application/xhtml+xml"/>
            <item id="script" href="kobo.js" media-type="application/javascript"/>
            <item id="css" href="style.css" media-type="text/css"/>
            </manifest><spine><itemref idref="title"/><itemref idref="chapter"/></spine></package>"#,
            ),
            ("OPS/kobo-title-page-generated-by-calibre.xhtml", "<html/>"),
            ("OPS/kobo-cover-image-generated-by-calibre.jpg", "image"),
            ("OPS/kobo.js", "script"),
            ("OPS/chapter 1.xhtml", chapter),
            (
                "OPS/style.css",
                "/* calibre-removed-css-for-kobo: @page {margin:0} */ p{-calibre-removed-css-for-kobo-widows:2}",
            ),
            ("OPS/misc", "untouched"),
        ] {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        if encrypted {
            zip.start_file("META-INF/encryption.xml", SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"<encryption><EncryptedData/></encryption>")
                .unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn import_unwraps_text_and_removes_generated_resources_and_references() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("original.kepub.epub");
        let staged = dir.path().join("copy.epub");
        fixture(
            &source,
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><script type="text/javascript" src="kobo.js"></script><style id="kobostylehacks">bad</style><style>p{-calibre-removed-css-for-kobo-orphans:3}</style></head><body><div id="book-columns"><div id="book-inner"><p> A <span class="koboSpan" id="kobo.1.2">é &amp; <b>two</b>!</span> <span class="koboSpan" id="own">keep</span></p></div></div></body></html>"#,
            false,
        );
        let original = std::fs::read(&source).unwrap();
        std::fs::copy(&source, &staged).unwrap();
        unkepubify_staged(&staged).unwrap();
        assert_eq!(std::fs::read(&source).unwrap(), original);
        let mut zip = ZipArchive::new(File::open(staged).unwrap()).unwrap();
        let opf = xml(&mut zip, "OPS/content.opf").unwrap();
        assert!(
            !opf.contains("kobo")
                && !opf.contains("idref=\"title\"")
                && !opf.contains("name=\"cover\"")
        );
        assert!(opf.contains("idref=\"chapter\""));
        assert!(!zip.file_names().any(|s| s.unwrap().contains("kobo")));
        assert_eq!(
            xml(&mut zip, "OPS/chapter 1.xhtml").unwrap(),
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><style>p{orphans:3}</style></head><body><p> A é &amp; <b>two</b>! <span class="koboSpan" id="own">keep</span></p></body></html>"#
        );
        assert_eq!(
            xml(&mut zip, "OPS/style.css").unwrap(),
            "@page {margin:0} p{widows:2}"
        );
        assert_eq!(xml(&mut zip, "OPS/misc").unwrap(), "untouched");
    }

    #[test]
    fn unwrap_keeps_adjacent_text_cdata_and_escaped_delimiters() {
        let src = r#"<html><body><span id="kobo.1.1" class="koboSpan" title="a>b">one<![CDATA[<&>]]>two &amp; three</span></body></html>"#;
        assert_eq!(
            clean_html(src).unwrap(),
            "<html><body>one<![CDATA[<&>]]>two &amp; three</body></html>"
        );
    }

    #[test]
    fn encrypted_or_malformed_chapters_leave_the_copy_intact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book.epub");
        for encrypted in [true, false] {
            fixture(&path, "<html>", encrypted);
            let bytes = std::fs::read(&path).unwrap();
            assert_eq!(unkepubify_staged(&path).is_ok(), encrypted);
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
    }

    #[test]
    fn clean_html_handles_nested_style_elements_without_panicking() {
        let src = r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><style><style>/* calibre-removed-css-for-kobo: a */</style></style></head><body/></html>"#;
        assert_eq!(
            clean_html(src).unwrap(),
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><style><style>a</style></style></head><body/></html>"#
        );

        let mixed = r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><style type="text/plain"><style>/* calibre-removed-css-for-kobo: a */</style></style><style>/* calibre-removed-css-for-kobo: b */<style type="text/css">p{-calibre-removed-css-for-kobo-widows:2}</style></style></head><body/></html>"#;
        assert_eq!(
            clean_html(mixed).unwrap(),
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><style type="text/plain"><style>a</style></style><style>b<style type="text/css">p{widows:2}</style></style></head><body/></html>"#
        );
    }

    #[test]
    fn unkepubify_staged_accepts_bare_relative_filename() {
        let temp_path = tempfile::Builder::new()
            .prefix(".kepub-bare-rel-test-")
            .suffix(".epub")
            .tempfile_in(".")
            .unwrap()
            .into_temp_path();
        let bare = std::path::PathBuf::from(temp_path.file_name().unwrap());
        assert_eq!(bare.parent(), Some(Path::new("")));
        fixture(
            &bare,
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><head/><body><p><span class="koboSpan" id="kobo.1.1">hi</span></p></body></html>"#,
            false,
        );
        unkepubify_staged(&bare).unwrap();
        let mut zip = ZipArchive::new(File::open(&bare).unwrap()).unwrap();
        assert_eq!(
            xml(&mut zip, "OPS/chapter 1.xhtml").unwrap(),
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><head/><body><p>hi</p></body></html>"#
        );
        drop(zip);
        drop(temp_path);
        assert!(!bare.exists());
    }

    #[test]
    fn kepubify_preserves_assets_toc_ncx_and_roundtrips_byte_for_byte_with_unkepubify() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("publisher.kepub.epub");
        let chapter = concat!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n",
            "<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.1//EN\" \"http://www.w3.org/TR/xhtml11/DTD/xhtml11.dtd\">\n",
            "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>Ch 1</title></head>",
            "<body><p>First sentence. Second &amp; final! </p>",
            "<pre>keep. untouched.</pre>",
            "<p><![CDATA[raw <cdata>.]]></p></body></html>"
        );
        let opf = concat!(
            "<package xmlns=\"http://www.idpf.org/2007/opf\" version=\"2.0\">",
            "<metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:title>Book</dc:title></metadata>",
            "<manifest>",
            "<item id=\"ncx\" href=\"toc.ncx\" media-type=\"application/x-dtbncx+xml\"/>",
            "<item id=\"ch1\" href=\"ch1.xhtml\" media-type=\"application/xhtml+xml\"/>",
            "<item id=\"font\" href=\"font.ttf\" media-type=\"font/ttf\"/>",
            "</manifest>",
            "<spine toc=\"ncx\"><itemref idref=\"ch1\"/></spine>",
            "</package>"
        );
        let ncx = "<ncx><navMap><navPoint id=\"n1\"><navLabel><text>Ch 1</text></navLabel><content src=\"ch1.xhtml\"/></navPoint></navMap></ncx>";
        let font = b"\x00\x01\x00\x00FAKEFONTBYTES";
        {
            let mut z = ZipWriter::new(File::create(&path).unwrap());
            let o = SimpleFileOptions::default();
            for (name, body) in [
                ("mimetype", b"application/epub+zip".as_slice()),
                (
                    "META-INF/container.xml",
                    br#"<container><rootfile full-path="OPS/content.opf"/></container>"#,
                ),
                ("OPS/content.opf", opf.as_bytes()),
                ("OPS/toc.ncx", ncx.as_bytes()),
                ("OPS/ch1.xhtml", chapter.as_bytes()),
                ("OPS/font.ttf", font.as_slice()),
            ] {
                z.start_file(name, o).unwrap();
                z.write_all(body).unwrap();
            }
            z.finish().unwrap();
        }

        kepubify_staged(&path).unwrap();
        {
            let mut z = ZipArchive::new(File::open(&path).unwrap()).unwrap();
            assert_eq!(xml(&mut z, "OPS/content.opf").unwrap(), opf);
            assert_eq!(xml(&mut z, "OPS/toc.ncx").unwrap(), ncx);
            let mut fbytes = Vec::new();
            std::io::Read::read_to_end(&mut z.by_name("OPS/font.ttf").unwrap(), &mut fbytes)
                .unwrap();
            assert_eq!(fbytes, font);
            let ch = xml(&mut z, "OPS/ch1.xhtml").unwrap();
            assert!(ch.contains("id=\"book-columns\""));
            assert!(ch.contains("id=\"book-inner\""));
            assert!(ch.contains("id=\"kobo.1.1\">First sentence. </span>"));
            assert!(ch.contains("id=\"kobo.1.2\">Second &amp; final! </span>"));
            assert!(ch.contains("<pre>keep. untouched.</pre>"));
            assert!(ch.contains("<![CDATA[raw <cdata>.]]>"));
        }

        // Idempotent when called twice.
        let after_first = std::fs::read(&path).unwrap();
        kepubify_staged(&path).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), after_first);

        // Lossless round-trip back to original chapter XHTML.
        unkepubify_staged(&path).unwrap();
        let mut z = ZipArchive::new(File::open(&path).unwrap()).unwrap();
        assert_eq!(xml(&mut z, "OPS/ch1.xhtml").unwrap(), chapter);
    }

    #[test]
    fn kepubify_guards_dtd_entities_skips_foreign_ns_and_strips_signatures() {
        let dtd_entity = concat!(
            "<!DOCTYPE html [ <!ENTITY nbsp '&#160;'> ]>",
            "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head/>",
            "<body><p>&nbsp;Hello world.</p></body></html>"
        );
        assert!(
            instrument_html(dtd_entity).is_err(),
            "internal DTD entity expansion must not corrupt DOCTYPE"
        );

        let foreign = concat!(
            "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head/><body>",
            "<p>Normal.</p>",
            "<widget xmlns=\"http://example.com/custom\">Foreign text.</widget>",
            "</body></html>"
        );
        let instrumented = instrument_html(foreign).unwrap();
        assert!(
            instrumented
                .contains("<widget xmlns=\"http://example.com/custom\">Foreign text.</widget>")
        );
        assert_eq!(clean_html(&instrumented).unwrap(), foreign);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("signed.kepub.epub");
        {
            let mut z = ZipWriter::new(File::create(&path).unwrap());
            let o = SimpleFileOptions::default();
            for (name, body) in [
                ("mimetype", b"application/epub+zip".as_slice()),
                (
                    "META-INF/container.xml",
                    br#"<container><rootfile full-path="content.opf"/></container>"#,
                ),
                ("META-INF/signatures.xml", br#"<signatures/>"#),
                (
                    "content.opf",
                    br#"<package><metadata/><manifest><item id="c" href="c.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/></spine></package>"#,
                ),
                ("c.xhtml", foreign.as_bytes()),
            ] {
                z.start_file(name, o).unwrap();
                z.write_all(body).unwrap();
            }
            z.finish().unwrap();
        }
        kepubify_staged(&path).unwrap();
        let z = ZipArchive::new(File::open(&path).unwrap()).unwrap();
        assert!(z.index_for_name("META-INF/signatures.xml").is_none());
    }

    #[test]
    fn unkepubify_preserves_non_utf8_css_and_restores_kobo_markers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cp1252.kepub.epub");
        // Windows-1252 copyright 0xa9 and em-dash 0x97 bytes inside CSS comments.
        let mut css_raw = b"/* \xa9 Publisher \x97 2026 */\n".to_vec();
        css_raw.extend_from_slice(
            b"/* calibre-removed-css-for-kobo: @page { margin: 1em; } */ p { -calibre-removed-css-for-kobo-widows: 2; }",
        );
        let untouched_raw = b"/* \xa9 untouched \x97 */ body { color: black; }".to_vec();
        {
            let mut z = ZipWriter::new(File::create(&path).unwrap());
            let o = SimpleFileOptions::default();
            for (name, body) in [
                ("mimetype", b"application/epub+zip".as_slice()),
                (
                    "META-INF/container.xml",
                    br#"<container><rootfile full-path="OPS/content.opf"/></container>"#,
                ),
                (
                    "OPS/content.opf",
                    br#"<package><metadata/><manifest><item id="c" href="c.xhtml" media-type="application/xhtml+xml"/><item id="s1" href="s1.css" media-type="text/css"/><item id="s2" href="s2.css" media-type="text/css"/></manifest><spine><itemref idref="c"/></spine></package>"#,
                ),
                (
                    "OPS/c.xhtml",
                    br#"<html xmlns="http://www.w3.org/1999/xhtml"><head/><body><p><span class="koboSpan" id="kobo.1.1">Hi</span></p></body></html>"#,
                ),
                ("OPS/s1.css", css_raw.as_slice()),
                ("OPS/s2.css", untouched_raw.as_slice()),
            ] {
                z.start_file(name, o).unwrap();
                z.write_all(body).unwrap();
            }
            z.finish().unwrap();
        }
        unkepubify_staged(&path).unwrap();
        let mut z = ZipArchive::new(File::open(&path).unwrap()).unwrap();
        let mut s1 = Vec::new();
        std::io::Read::read_to_end(&mut z.by_name("OPS/s1.css").unwrap(), &mut s1).unwrap();
        assert_eq!(
            s1,
            b"/* \xa9 Publisher \x97 2026 */\n@page { margin: 1em; } p { widows: 2; }"
        );
        let mut s2 = Vec::new();
        std::io::Read::read_to_end(&mut z.by_name("OPS/s2.css").unwrap(), &mut s2).unwrap();
        assert_eq!(s2, untouched_raw);
    }
}
