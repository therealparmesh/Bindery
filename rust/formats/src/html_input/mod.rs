//! Local HTML books may span a tree of chapters, with relative art, styles and fonts.
mod css;
use crate::{epub_options::uri, metadata::resolve};
use ebook_rs::dom::xml_escape;
use scraper::{ElementRef, Html};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs::File,
    io::{Read, Write},
    path::Path,
    sync::LazyLock,
};
use zip::{ZipWriter, write::SimpleFileOptions};

type Result<T> = std::result::Result<T, String>;
const MAX_LEVELS: usize = 5;
const BUDGET: u64 = 512 * 1024 * 1024;
const TEXT_LIMIT: u64 = 32 * 1024 * 1024;
pub(super) fn is_html(ext: &str) -> bool {
    matches!(ext, "html" | "htm" | "xhtml" | "xhtm" | "shtm" | "shtml")
}

fn extension(name: &str) -> String {
    Path::new(name)
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}
fn mime(name: &str) -> Option<&'static str> {
    let mime = match extension(name).as_str() {
        "css" => "text/css",
        "svg" | "svgz" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "avif" => "image/avif",
        "tif" | "tiff" => "image/tiff",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp3" => "audio/mpeg",
        "aac" => "audio/aac",
        "m4a" => "audio/mp4",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        _ => return None,
    };
    Some(mime)
}
fn decode(bytes: &[u8]) -> String {
    if let Some((encoding, n)) = encoding_rs::Encoding::for_bom(bytes) {
        return encoding
            .decode_without_bom_handling(&bytes[n..])
            .0
            .into_owned();
    }
    static LABEL: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
        regex::bytes::Regex::new(
            r#"(?i)(?:charset\s*=\s*["']?\s*|encoding\s*=\s*["']|@charset\s+["'])([\w.-]+)"#,
        )
        .unwrap()
    });
    if let Some(c) = LABEL.captures(&bytes[..1024.min(bytes.len())])
        && let Some(enc) = encoding_rs::Encoding::for_label(&c[1])
    {
        return enc.decode(bytes).0.into_owned();
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => encoding_rs::WINDOWS_1252.decode(bytes).0.into_owned(),
    }
}
fn xml_text(v: &str) -> String {
    xml_escape(
        &v.chars()
            .filter(|c| *c >= ' ' || matches!(*c, '\r' | '\n' | '\t'))
            .collect::<String>(),
    )
}
struct Chapter {
    markup: String,
    label: String,
    header: String,
    links: Vec<String>,
    assets: Vec<String>,
}

fn serialize(el: ElementRef<'_>, parent_ns: &str, out: &mut String, depth: usize) -> Result<()> {
    if depth > 512 {
        return Err("HTML nesting exceeds 512 elements".into());
    }
    let element = el.value();
    let name = element.name();
    let ns = element.name.ns.as_ref();
    if name == "base" {
        return Ok(());
    }
    out.push('<');
    out.push_str(name);
    if ns != parent_ns {
        out.push_str(&format!(" xmlns=\"{}\"", xml_text(ns)))
    }
    if depth == 0 {
        out.push_str(r#" xmlns:epub="http://www.idpf.org/2007/ops" xmlns:xlink="http://www.w3.org/1999/xlink""#)
    }
    if name == "a"
        && element.attr("id").is_none()
        && let Some(anchor) = element.attr("name")
    {
        out.push_str(&format!(" id=\"{}\"", xml_text(anchor)));
    }
    for (k, v) in &element.attrs {
        let attr = k.local.as_ref();
        if matches!(attr, "xmlns" | "xmlns:xlink" | "xmlns:epub")
            || k.prefix.as_ref().is_some_and(|p| p.as_ref() == "xmlns")
        {
            continue;
        }
        if name == "meta"
            && (attr == "charset"
                || (attr == "content"
                    && element
                        .attr("http-equiv")
                        .is_some_and(|s| s.eq_ignore_ascii_case("content-type"))))
        {
            let val = if attr == "charset" {
                "utf-8"
            } else {
                "text/html; charset=utf-8"
            };
            out.push_str(&format!(" {attr}=\"{val}\""));
            continue;
        }
        out.push(' ');
        if let Some(p) = &k.prefix {
            out.push_str(p.as_ref());
            out.push(':')
        }
        out.push_str(attr);
        out.push_str("=\"");
        out.push_str(&xml_text(v));
        out.push('"');
    }
    if !el.has_children() {
        out.push_str("/>");
        return Ok(());
    }
    out.push('>');
    for child in el.children() {
        if let Some(e) = ElementRef::wrap(child) {
            serialize(e, ns, out, depth + 1)?
        } else if let Some(text) = child.value().as_text() {
            out.push_str(&xml_text(text))
        }
    }
    out.push_str("</");
    out.push_str(name);
    out.push('>');
    Ok(())
}
pub(super) fn xhtml(text: &str) -> Result<String> {
    let mut markup = String::new();
    serialize(
        Html::parse_document(text).root_element(),
        "",
        &mut markup,
        0,
    )?;
    Ok(markup)
}

fn chapter(text: &str, name: &str) -> Result<Chapter> {
    let html = Html::parse_document(text);
    let root = html.root_element();
    let mut markup = String::new();
    serialize(root, "", &mut markup, 0)?;
    let mut links = Vec::new();
    let mut assets = Vec::new();
    let mut label = String::new();
    let mut header = String::new();
    for el in root.descendants().filter_map(ElementRef::wrap) {
        let v = el.value();
        let tag = v.name();
        if tag == "title" && label.is_empty() {
            label = el.text().collect::<String>().trim().to_owned()
        }
        if matches!(tag, "h1" | "h2" | "h3" | "h4" | "h5") && header.is_empty() {
            header = el.text().collect::<String>().trim().to_owned()
        }
        let mut asset = |url: &str| {
            if let Some(path) = resolve(name, url.trim())
                && mime(&path).is_some()
            {
                assets.push(path)
            }
        };
        if matches!(tag, "a" | "area")
            && let Some(url) = v.attr("href")
            && let Some(path) = resolve(name, url.trim())
        {
            if is_html(&extension(&path)) {
                links.push(path)
            } else {
                asset(url)
            }
        }
        if tag == "link"
            && v.attr("rel").is_some_and(|s| {
                s.split_whitespace()
                    .any(|x| x.eq_ignore_ascii_case("stylesheet"))
            })
            && let Some(url) = v.attr("href")
        {
            asset(url)
        }
        for attr in ["src", "poster", "data", "background"] {
            if let Some(url) = v.attr(attr) {
                asset(url)
            }
        }
        if matches!(tag, "img" | "source")
            && let Some(candidates) = v.attr("srcset")
        {
            // A data URI has embedded commas. Its bytes are already inside the document.
            if !candidates.contains("data:") {
                for candidate in candidates
                    .split(',')
                    .filter_map(|s| s.split_whitespace().next())
                {
                    asset(candidate)
                }
            }
        }
        if tag == "image" {
            for (k, url) in &v.attrs {
                if k.local.as_ref() == "href" {
                    asset(url)
                }
            }
        }
        if let Some(s) = v.attr("style") {
            for u in css::references(s) {
                asset(&u)
            }
        }
        if tag == "style" {
            for u in css::references(&el.text().collect::<String>()) {
                asset(&u)
            }
        }
    }
    Ok(Chapter {
        markup,
        label,
        header,
        links,
        assets,
    })
}

fn local(root: &Path, name: &str, remaining: &mut u64, limit: u64) -> Result<Option<Vec<u8>>> {
    let path = match root.join(name).canonicalize() {
        Ok(p) if p.starts_with(root) && p.is_file() => p,
        _ => return Ok(None),
    };
    let f = File::open(path).map_err(|e| e.to_string())?;
    let max = limit.min(*remaining);
    if f.metadata().map_err(|e| e.to_string())?.len() > max {
        return Err(format!("HTML book resource exceeds size limit: {name}"));
    }
    let mut data = Vec::new();
    f.take(max + 1)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    if data.len() as u64 > max {
        return Err(format!("HTML book resource exceeds size limit: {name}"));
    }
    *remaining -= data.len() as u64;
    Ok(Some(data))
}
struct Package {
    chapters: BTreeMap<String, Chapter>,
    assets: BTreeMap<String, Vec<u8>>,
    root: String,
}
impl Package {
    fn collect(root: &Path, entry: &str, original: Vec<u8>) -> Result<Self> {
        let mut remaining = BUDGET.saturating_sub(original.len() as u64);
        let mut queue = VecDeque::from([(entry.to_owned(), 0)]);
        let mut chapters = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let mut source = Some(original);
        let mut pending = Vec::new();
        while let Some((name, depth)) = queue.pop_front() {
            if !seen.insert(name.clone()) {
                continue;
            }
            let bytes = if let Some(bytes) = source.take() {
                bytes
            } else if let Some(bytes) = local(root, &name, &mut remaining, TEXT_LIMIT)? {
                bytes
            } else {
                continue;
            };
            let document = chapter(&decode(&bytes), &name)?;
            if depth < MAX_LEVELS {
                queue.extend(document.links.iter().map(|s| (s.clone(), depth + 1)))
            }
            pending.extend(document.assets.iter().cloned());
            chapters.insert(name, document);
        }
        let mut assets = BTreeMap::new();
        seen.clear();
        while let Some(name) = pending.pop() {
            if !seen.insert(name.clone()) {
                continue;
            }
            let Some(bytes) = local(root, &name, &mut remaining, BUDGET)? else {
                continue;
            };
            if extension(&name) == "css" {
                pending.extend(
                    css::references(&decode(&bytes))
                        .iter()
                        .filter_map(|u| resolve(&name, u))
                        .filter(|p| mime(p).is_some()),
                )
            }
            assets.insert(name, bytes);
        }
        Ok(Self {
            chapters,
            assets,
            root: entry.into(),
        })
    }

    fn spine(&self) -> Vec<&str> {
        let mut pending = vec![self.root.as_str()];
        let mut seen = BTreeSet::new();
        let mut order = Vec::new();
        while let Some(name) = pending.pop() {
            if !seen.insert(name) {
                continue;
            }
            if let Some(c) = self.chapters.get(name) {
                order.push(name);
                pending.extend(c.links.iter().rev().map(String::as_str))
            }
        }
        order
    }

    fn identifier(&self) -> String {
        use ebook_rs::fingerprint::sha256_bytes;
        use std::fmt::Write;
        // Include linked chapters and artwork, even when books share a title and landing page.
        let mut digests = Vec::new();
        for (name, content) in self
            .chapters
            .iter()
            .map(|(n, c)| (n, c.markup.as_bytes()))
            .chain(self.assets.iter().map(|(n, v)| (n, v.as_slice())))
        {
            digests.extend_from_slice(&sha256_bytes(name.as_bytes()));
            digests.extend_from_slice(&sha256_bytes(content));
        }
        let mut id = String::from("sha256-");
        for byte in sha256_bytes(&digests) {
            write!(id, "{byte:02x}").unwrap();
        }
        id
    }

    fn write(&self, meta: &ebook_rs::Metadata, out: &mut File) -> Result<()> {
        let mut zip = ZipWriter::new(out);
        let deflate =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        let stored =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        let mut entry = |name: &str, data: &[u8]| -> Result<()> {
            zip.start_file(name, if name == "mimetype" { stored } else { deflate })
                .map_err(|e| e.to_string())?;
            zip.write_all(data).map_err(|e| e.to_string())
        };
        entry("mimetype", b"application/epub+zip")?;
        entry("META-INF/container.xml",br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#)?;
        let mut manifest = String::from(
            r#"<item id="toc" href="toc.ncx" media-type="application/x-dtbncx+xml"/>"#,
        );
        let mut spine = String::new();
        let mut nav = String::new();
        let order = self.spine();
        let mut labels = BTreeSet::new();
        let duplicate = order
            .iter()
            .map(|n| &self.chapters[*n].label)
            .any(|l| !labels.insert(l));
        for (i, &name) in order.iter().enumerate() {
            let chapter = &self.chapters[name];
            let href = format!("content/{}", xml_text(&uri(name)));
            let index = i + 1;
            let label = if duplicate || chapter.label.is_empty() {
                &chapter.header
            } else {
                &chapter.label
            };
            let label = xml_text(if label.is_empty() { name } else { label });
            manifest += &format!(
                r#"<item id="c{index}" href="{href}" media-type="application/xhtml+xml"/>"#
            );
            spine += &format!(r#"<itemref idref="c{index}"/>"#);
            nav += &format!(
                r#"<navPoint id="n{index}" playOrder="{index}"><navLabel><text>{label}</text></navLabel><content src="{href}"/></navPoint>"#
            );
            entry(&format!("OEBPS/content/{name}"), chapter.markup.as_bytes())?;
        }
        for (i, (name, bytes)) in self.assets.iter().enumerate() {
            manifest += &format!(
                r#"<item id="r{i}" href="content/{}" media-type="{}"/>"#,
                xml_text(&uri(name)),
                mime(name).ok_or("Unrecognized HTML resource")?
            );
            entry(&format!("OEBPS/content/{name}"), bytes)?;
        }
        let uid = meta
            .identifier
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| self.identifier());
        let title = xml_text(&meta.title);
        let identifier = xml_text(&uid);
        let mut metadata = format!(
            "<dc:title>{title}</dc:title><dc:identifier id=\"uid\">{identifier}</dc:identifier>"
        );
        for (tag, values) in [
            ("creator", &meta.creators),
            ("language", &meta.languages),
            ("publisher", &meta.publishers),
            ("subject", &meta.subjects),
        ] {
            for v in values {
                metadata += &format!("<dc:{tag}>{}</dc:{tag}>", xml_text(v))
            }
        }
        if let Some(d) = &meta.description {
            metadata += &format!("<dc:description>{}</dc:description>", xml_text(d))
        }
        let direction = if matches!(meta.direction, ebook_rs::PageProgressionDirection::Rtl) {
            "rtl"
        } else {
            "ltr"
        };
        entry("OEBPS/book.opf",format!(r#"<package xmlns="http://www.idpf.org/2007/opf" unique-identifier="uid" version="2.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/">{metadata}</metadata><manifest>{manifest}</manifest><spine toc="toc" page-progression-direction="{direction}">{spine}</spine></package>"#).as_bytes())?;
        entry("OEBPS/toc.ncx",format!(r#"<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1"><head><meta name="dtb:uid" content="{identifier}"/></head><docTitle><text>{title}</text></docTitle><navMap>{nav}</navMap></ncx>"#).as_bytes())?;
        zip.finish().map_err(|e| e.to_string())?;
        Ok(())
    }
}

/// Keep the existing standalone HTML path for documents with no local book resources.
pub(super) fn package(source: &Path) -> Result<Option<tempfile::NamedTempFile>> {
    let source = source.canonicalize().map_err(|e| e.to_string())?;
    let root = source
        .parent()
        .ok_or("HTML input has no parent directory")?;
    let name = source
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Invalid HTML file name")?;
    let mut budget = BUDGET;
    let original =
        local(root, name, &mut budget, TEXT_LIMIT)?.ok_or("HTML input is unavailable")?;
    let text = decode(&original);
    let package = Package::collect(root, name, original)?;
    if package.chapters.len() == 1 && package.assets.is_empty() {
        return Ok(None);
    }
    let book = ebook_rs::formats::parse_html(
        text.as_bytes(),
        source
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Unknown"),
    )
    .map_err(|e| e.to_string())?;
    let mut tmp = tempfile::Builder::new()
        .suffix(".epub")
        .tempfile()
        .map_err(|e| e.to_string())?;
    package.write(book.metadata(), tmp.as_file_mut())?;
    Ok(Some(tmp))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn nested_stylesheets_fonts_and_responsive_art() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        for dir in ["styles", "fonts", "images"] {
            fs::create_dir(root.join(dir)).unwrap();
        }
        fs::write(
            root.join("styles/main.css"),
            "@import url('type.css') screen;",
        )
        .unwrap();
        fs::write(root.join("styles/type.css"), "@font-face { src: url(../fonts/text.woff2) } @media screen { body { background: url('../images/g.png') } }").unwrap();
        for path in [
            "fonts/text.woff2",
            "images/g.png",
            "images/small.png",
            "images/large.png",
        ] {
            fs::write(root.join(path), path.as_bytes()).unwrap();
        }
        let src = br#"<link rel="stylesheet" href="styles/main.css"><img srcset="images/small.png 1x, images/large.png 2x">"#;
        let book = Package::collect(&root, "start.html", src.to_vec()).unwrap();
        assert_eq!(book.assets.len(), 6);
        assert_eq!(book.assets["fonts/text.woff2"], b"fonts/text.woff2");
        let a = book.identifier();
        fs::write(root.join("images/large.png"), b"other edition").unwrap();
        assert_ne!(
            a,
            Package::collect(&root, "start.html", src.to_vec())
                .unwrap()
                .identifier()
        );
    }

    #[cfg(unix)]
    #[test]
    fn linked_resources_stay_inside_the_book_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap().join("book");
        fs::create_dir(&root).unwrap();
        let external = root.parent().unwrap().join("private.png");
        fs::write(&external, b"outside the book").unwrap();
        std::os::unix::fs::symlink(&external, root.join("alias.png")).unwrap();
        let src = br#"<img src="../private.png"><img src="alias.png">"#;
        assert!(
            Package::collect(&root, "start.html", src.to_vec())
                .unwrap()
                .assets
                .is_empty()
        );
    }
}
