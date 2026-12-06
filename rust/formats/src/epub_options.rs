//! EPUB output options operate on packaged resources, retaining chapter contents and CSS.
pub(crate) mod kindle;
use crate::kepub::{Edits, apply, close, qualified, relative};
use crate::metadata::{decode_xml, package_path, resolve, xml};
use ebook_rs::{NavPoint, dom::xml_escape};
use regex::Regex;
use roxmltree::{Document, Node, ParsingOptions};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{Cursor, Read, Write},
    path::Path,
    sync::LazyLock,
    time::SystemTime,
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EpubVersion {
    #[default]
    Two,
    Three,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImageSize {
    #[default]
    None,
    Profile,
    Bounds(u32, u32),
}
impl std::str::FromStr for ImageSize {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "none" => Ok(Self::None),
            "profile" => Ok(Self::Profile),
            s => {
                let (w, h) = s
                    .split_once('x')
                    .ok_or("Expected none, profile or WIDTHxHEIGHT")?;
                let dim = |v: &str| -> Result<u32, String> {
                    if v.trim().is_empty() {
                        return Ok(u32::MAX);
                    }
                    v.trim()
                        .parse::<u32>()
                        .map(|v| if v == 0 { u32::MAX } else { v })
                        .map_err(|_| "Invalid image dimensions".into())
                };
                Ok(Self::Bounds(dim(w)?, dim(h)?))
            }
        }
    }
}

#[derive(Default, Debug)]
pub struct EpubOptions {
    pub flatten: bool,
    pub inline_toc: bool,
    pub toc_at_end: bool,
    pub version: EpubVersion,
    pub max_image_size: ImageSize,
    pub no_default_epub_cover: bool,
    pub no_svg_cover: bool,
    pub preserve_cover_aspect_ratio: bool,
    pub toc_title: Option<String>,
}
type Paths = BTreeMap<String, String>;
fn parse(s: &str) -> Result<Document<'_>, String> {
    Document::parse_with_options(
        s,
        ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        },
    )
    .map_err(|e| e.to_string())
}
fn child<'a, 'input>(n: Node<'a, 'input>, name: &str) -> Option<Node<'a, 'input>> {
    n.children().find(|x| x.tag_name().name() == name)
}
fn insert(edits: &mut Edits, pos: usize, s: String) {
    edits.push((pos..pos, s));
}
fn add_child(edits: &mut Edits, src: &str, n: Node<'_, '_>, content: String) -> Result<(), String> {
    if src[n.range()].ends_with("/>") {
        let pos = n.range().end - 2;
        edits.push((
            pos..pos + 2,
            format!(">{content}</{}>", qualified(n, n.tag_name().name())),
        ));
    } else {
        insert(edits, close(src, n)?, content);
    }
    Ok(())
}
pub(crate) fn uri(path: &str) -> String {
    const RESERVED: &percent_encoding::AsciiSet = &percent_encoding::CONTROLS
        .add(b' ')
        .add(b'%')
        .add(b'#')
        .add(b'?')
        .add(b'"')
        .add(b'<')
        .add(b'>');
    percent_encoding::utf8_percent_encode(path, RESERVED).to_string()
}
fn renamed(base: &str, value: &str, paths: &Paths) -> Option<String> {
    let (name, suffix) = value
        .find(['?', '#'])
        .map_or((value, ""), |i| value.split_at(i));
    if name.is_empty() {
        return None;
    }
    let target = resolve(base, name)?;
    let relocated = paths.get(&target)?;
    let from = paths.get(base).map(String::as_str).unwrap_or(base);
    let new = uri(&relative(from, relocated)) + suffix;
    (new != value).then_some(new)
}
static CSS_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?is)url\(\s*(?:"([^"]*)"|'([^']*)'|([^'")]*?))\s*\)|@import\s+(?:"([^"]*)"|'([^']*)')"#,
    )
    .unwrap()
});
fn css_urls(css: &str, base: &str, paths: &Paths) -> String {
    CSS_URL
        .replace_all(css, |cap: &regex::Captures<'_>| {
            let full = cap.get(0).unwrap();
            let Some(val) = (1..cap.len()).find_map(|i| cap.get(i)) else {
                return full.as_str().to_string();
            };
            let Some(url) = renamed(base, val.as_str(), paths) else {
                return full.as_str().to_string();
            };
            let mut out = full.as_str().to_owned();
            out.replace_range(val.start() - full.start()..val.end() - full.start(), &url);
            out
        })
        .into_owned()
}
fn rewrite_xml(src: String, base: &str, paths: &Paths) -> Result<String, String> {
    let doc = parse(&src)?;
    let mut edits = vec![];
    for n in doc.descendants().filter(|n| n.is_element()) {
        for a in n.attributes() {
            let v = a.value();
            let next = match a.name() {
                "full-path" if n.tag_name().name() == "rootfile" => paths
                    .get(v)
                    .or_else(|| resolve("", v).and_then(|key| paths.get(&key)))
                    .map(|p| uri(p)),
                "URI" if n.tag_name().name() == "CipherReference" => renamed("", v, paths),
                "href" | "src" | "poster" | "data" | "background" | "longdesc" => {
                    renamed(base, v, paths)
                }
                "style" => Some(css_urls(v, base, paths)),
                "srcset" if !v.contains("data:") => Some(
                    v.split(',')
                        .map(|item| {
                            let trimmed = item.trim();
                            let pos = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
                            let (url, descriptor) = trimmed.split_at(pos);
                            renamed(base, url, paths).unwrap_or_else(|| url.into()) + descriptor
                        })
                        .collect::<Vec<_>>()
                        .join(", "),
                ),
                _ => None,
            };
            if let Some(next) = next
                && next != v
            {
                edits.push((a.range_value(), xml_escape(&next)));
            }
        }
        if n.tag_name().name() == "style" {
            for t in n.children().filter(|n| n.is_text()) {
                let v = t.text().unwrap_or("");
                let next = css_urls(v, base, paths);
                if next != v {
                    edits.push((t.range(), xml_escape(&next)));
                }
            }
        }
    }
    Ok(apply(src, edits))
}
fn free_name(used: &mut BTreeSet<String>, prefix: &str, ext: &str) -> String {
    for i in 0.. {
        let suffix = if i == 0 {
            String::new()
        } else {
            format!("-{i}")
        };
        let name = format!("{prefix}{suffix}{ext}");
        if used.insert(name.to_ascii_lowercase()) {
            return name;
        }
    }
    unreachable!()
}
fn flattened(names: &BTreeSet<String>) -> Paths {
    let mut used: BTreeSet<_> = names
        .iter()
        .filter(|n| !n.contains('/') || n.starts_with("META-INF/"))
        .map(|n| n.to_ascii_lowercase())
        .collect();
    names
        .iter()
        .map(|n| {
            let name = if !n.contains('/') || n.starts_with("META-INF/") {
                n.clone()
            } else {
                let flat = n.replace('/', "_");
                let (stem, ext) = flat
                    .rfind('.')
                    .map_or((flat.as_str(), ""), |i| flat.split_at(i));
                free_name(&mut used, stem, ext)
            };
            (n.clone(), name)
        })
        .collect()
}
fn read_navigation(src: &str, base: &str, ncx: bool) -> Result<Vec<NavPoint>, String> {
    let doc = parse(src)?;
    fn entries(list: Node<'_, '_>, base: &str, ncx: bool) -> Vec<NavPoint> {
        let mut result = vec![];
        for n in list
            .children()
            .filter(|n| n.tag_name().name() == if ncx { "navPoint" } else { "li" })
        {
            let (label, href, children) = if ncx {
                (
                    child(n, "navLabel"),
                    child(n, "content")
                        .and_then(|a| a.attribute("src"))
                        .unwrap_or(""),
                    entries(n, base, true),
                )
            } else {
                let anchor = n
                    .children()
                    .find(|a| matches!(a.tag_name().name(), "a" | "span"));
                (
                    anchor,
                    anchor.and_then(|a| a.attribute("href")).unwrap_or(""),
                    child(n, "ol")
                        .map(|m| entries(m, base, false))
                        .unwrap_or_default(),
                )
            };
            let label = label
                .into_iter()
                .flat_map(|n| n.descendants())
                .filter(|n| n.is_text())
                .filter_map(|n| n.text())
                .collect::<String>();
            let full_path = if href.starts_with(['#', '?']) {
                base.into()
            } else {
                resolve(base, href).unwrap_or_default()
            };
            result.push(NavPoint {
                id: n.attribute("id").unwrap_or_default().to_owned(),
                label,
                href: href.into(),
                full_path,
                subitems: children,
            });
        }
        result
    }
    let list = if ncx {
        doc.descendants().find(|n| n.tag_name().name() == "navMap")
    } else {
        doc.descendants()
            .find(|n| {
                n.tag_name().name() == "nav"
                    && n.attribute(("http://www.idpf.org/2007/ops", "type"))
                        .unwrap_or_default()
                        .split_whitespace()
                        .any(|s| s == "toc")
            })
            .and_then(|n| child(n, "ol"))
    };
    Ok(list.map(|n| entries(n, base, ncx)).unwrap_or_default())
}
fn first_descendant_target(nodes: &[NavPoint]) -> Option<(&str, &str)> {
    for node in nodes {
        if !node.href.is_empty() || !node.full_path.is_empty() {
            return Some((node.href.as_str(), node.full_path.as_str()));
        }
        if let Some(found) = first_descendant_target(&node.subitems) {
            return Some(found);
        }
    }
    None
}

fn nav_to(nodes: &[NavPoint], file: &str, ncx: bool, order: &mut usize) -> String {
    let mut body = String::new();
    for node in nodes {
        *order += 1;
        let i = *order;
        let (eff_href, eff_full) = if ncx && node.href.is_empty() && node.full_path.is_empty() {
            first_descendant_target(&node.subitems).unwrap_or(("", ""))
        } else {
            (node.href.as_str(), node.full_path.as_str())
        };
        let suffix = eff_href.find(['#', '?']).map_or("", |p| &eff_href[p..]);
        let href = if eff_href.contains(':') || eff_full.is_empty() {
            eff_href.to_owned()
        } else {
            uri(&relative(file, eff_full)) + suffix
        };
        let href = xml_escape(&href);
        let label = xml_escape(&node.label);
        let children = nav_to(&node.subitems, file, ncx, order);
        if ncx {
            body += &format!(
                r#"<navPoint id="p{i}" playOrder="{i}"><navLabel><text>{label}</text></navLabel><content src="{href}"/>{children}</navPoint>"#
            );
        } else {
            let list = if children.is_empty() {
                String::new()
            } else {
                format!("<ol>{children}</ol>")
            };
            let anchor = if node.href.is_empty() {
                format!("<span>{label}</span>")
            } else {
                format!(r#"<a href="{href}">{label}</a>"#)
            };
            body += &format!("<li>{anchor}{list}</li>");
        }
    }
    body
}
fn toc_depth(nodes: &[NavPoint]) -> usize {
    nodes
        .iter()
        .map(|n| {
            if n.subitems.is_empty() {
                1
            } else {
                1 + toc_depth(&n.subitems)
            }
        })
        .max()
        .unwrap_or(1)
}
fn nav_page(nodes: &[NavPoint], file: &str, title: &str) -> String {
    let links = nav_to(nodes, file, false, &mut 0);
    let heading = xml_escape(title);
    format!(
        r#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><head><title>{heading}</title></head><body><nav epub:type="toc"><h1>{heading}</h1><ol>{links}</ol></nav></body></html>"#
    )
}
fn ncx_page(nodes: &[NavPoint], file: &str, uid: &str, title: &str) -> String {
    let links = nav_to(nodes, file, true, &mut 0);
    let depth = toc_depth(nodes);
    format!(
        r#"<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1"><head><meta name="dtb:uid" content="{}"/><meta name="dtb:depth" content="{depth}"/><meta name="dtb:totalPageCount" content="0"/><meta name="dtb:maxPageNumber" content="0"/></head><docTitle><text>{}</text></docTitle><navMap>{links}</navMap></ncx>"#,
        xml_escape(uid),
        xml_escape(title)
    )
}
struct Item {
    id: String,
    path: String,
    mime: String,
    properties: String,
}
fn resize(bytes: &[u8], size: ImageSize) -> Result<Option<Vec<u8>>, String> {
    let (w, h) = match size {
        ImageSize::None => return Ok(None),
        // Default 1600×1200 profile, 100 dpi, and 5 pt on each margin.
        ImageSize::Profile => (1600. - 10. * 100. / 72., 1200. - 10. * 100. / 72.),
        ImageSize::Bounds(w, h) => (f64::from(w), f64::from(h)),
    };
    let reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let Some(format) = reader.format() else {
        return Ok(None);
    };
    let (width, height) = reader.into_dimensions().map_err(|e| e.to_string())?;
    let (mut width, mut height) = (f64::from(width), f64::from(height));
    if width <= w && height <= h {
        return Ok(None);
    }
    if height > h {
        width = (h / height * width).floor();
        height = h;
    }
    if width > w {
        height = (w / width * height).floor();
        width = w;
    }
    let image = image::ImageReader::with_format(Cursor::new(bytes), format)
        .decode()
        .map_err(|e| e.to_string())?;
    let resized = image.resize_exact(
        width.max(1.) as u32,
        height.max(1.) as u32,
        image::imageops::FilterType::Lanczos3,
    );
    let mut buf = Cursor::new(vec![]);
    resized
        .write_to(&mut buf, format)
        .map_err(|e| e.to_string())?;
    Ok(Some(buf.into_inner()))
}
struct PackageChanges {
    opf: String,
    resources: BTreeMap<String, Vec<u8>>,
    removals: BTreeSet<String>,
    manifest: Vec<Item>,
}
fn package(
    src: String,
    package: &str,
    zip: &mut ZipArchive<File>,
    names: &BTreeSet<String>,
    opts: &EpubOptions,
) -> Result<PackageChanges, String> {
    use crate::edit::attribute;
    let doc = parse(&src)?;
    let root = doc.root_element();
    let metadata = child(root, "metadata").ok_or("Missing EPUB metadata")?;
    let manifest = child(root, "manifest").ok_or("Missing EPUB manifest")?;
    let spine = child(root, "spine").ok_or("Missing EPUB spine")?;
    let items: Vec<_> = manifest
        .children()
        .filter(|n| n.tag_name().name() == "item")
        .filter_map(|n| {
            Some(Item {
                id: n.attribute("id")?.into(),
                path: resolve(package, n.attribute("href")?)?,
                mime: n.attribute("media-type")?.into(),
                properties: n.attribute("properties").unwrap_or_default().into(),
            })
        })
        .collect();
    let nav = items
        .iter()
        .find(|i| i.properties.split_whitespace().any(|x| x == "nav"));
    let ncx = items.iter().find(|i| {
        i.id == spine.attribute("toc").unwrap_or("") || i.mime == "application/x-dtbncx+xml"
    });
    let mut toc = vec![];
    if let Some(nav) = nav {
        toc = read_navigation(&xml(zip, &nav.path)?, &nav.path, false)?;
    }
    if toc.is_empty()
        && let Some(ncx) = ncx
    {
        toc = read_navigation(&xml(zip, &ncx.path)?, &ncx.path, true)?;
    }
    if toc.is_empty() {
        for n in spine
            .children()
            .filter(|n| n.tag_name().name() == "itemref")
        {
            if let Some(i) = items
                .iter()
                .find(|i| Some(i.id.as_str()) == n.attribute("idref"))
            {
                let chapter = xml(zip, &i.path)?;
                let title = parse(&chapter)
                    .ok()
                    .and_then(|d| {
                        ["h1", "h2", "title"].into_iter().find_map(|tag| {
                            d.descendants()
                                .filter(|n| n.tag_name().name() == tag)
                                .map(|n| {
                                    n.descendants()
                                        .filter(|c| c.is_text())
                                        .filter_map(|c| c.text())
                                        .collect::<String>()
                                })
                                .map(|s| s.trim().to_owned())
                                .find(|s| !s.is_empty())
                        })
                    })
                    .unwrap_or_else(|| i.id.clone());
                toc.push(NavPoint {
                    id: i.id.clone(),
                    label: title,
                    href: i.path.clone(),
                    full_path: i.path.clone(),
                    subitems: vec![],
                });
            }
        }
    }
    let title = child(metadata, "title")
        .and_then(|n| n.text())
        .unwrap_or("Unknown");
    let uid = metadata
        .children()
        .find(|n| {
            n.attribute("id").is_some() && n.attribute("id") == root.attribute("unique-identifier")
        })
        .and_then(|n| n.text())
        .unwrap_or("");
    let mut additions = BTreeMap::new();
    let mut edits = vec![];
    let mut files = names.iter().map(|n| n.to_ascii_lowercase()).collect();
    let mut ids = doc
        .descendants()
        .filter_map(|n| n.attribute("id"))
        .map(str::to_ascii_lowercase)
        .collect();
    let directory = package.rfind('/').map_or("", |i| &package[..=i]);
    let mut added_items = String::new();
    let mut removals = BTreeSet::new();
    let item_tag = qualified(manifest, "item");
    let mut resource = |stem: &str, ext: &str, mime: &str, properties: &str| {
        let path = free_name(&mut files, &format!("{directory}{stem}"), ext);
        let id = free_name(&mut ids, stem, "");
        let href = xml_escape(&uri(&relative(package, &path)));
        added_items +=
            &format!(r#"<{item_tag} id="{id}" href="{href}" media-type="{mime}"{properties}/>"#);
        (path, id, href)
    };
    let make_three = opts.version == EpubVersion::Three;
    attribute(
        &mut edits,
        &src,
        root,
        "version",
        if make_three { "3.0" } else { "2.0" },
    );
    let mut inline_id = None;
    if opts.inline_toc && (toc.len() > 1 || toc.first().is_some_and(|n| !n.subitems.is_empty())) {
        let prop = if make_three && nav.is_none() {
            r#" properties="nav""#
        } else {
            ""
        };
        let previous = child(root, "guide")
            .and_then(|g| g.children().find(|n| n.attribute("type") == Some("toc")))
            .and_then(|n| resolve(package, n.attribute("href")?))
            .and_then(|p| items.iter().find(|i| i.path == p));
        let previous = if let Some(item) = previous {
            let page = xml(zip, &item.path)?;
            parse(&page)?
                .descendants()
                .any(|n| {
                    n.tag_name().name() == "body"
                        && n.attribute("id") == Some("calibre_generated_inline_toc")
                })
                .then_some(item)
        } else {
            None
        };
        let (path, id, href) = if let Some(item) = previous {
            for n in spine
                .children()
                .filter(|n| n.attribute("idref") == Some(&item.id))
            {
                edits.push((n.range(), String::new()));
            }
            if !prop.is_empty()
                && let Some(n) = manifest
                    .children()
                    .find(|n| n.attribute("id") == Some(&item.id))
            {
                attribute(&mut edits, &src, n, "properties", "nav");
            }
            (
                item.path.clone(),
                item.id.clone(),
                xml_escape(&uri(&relative(package, &item.path))),
            )
        } else {
            resource("contents", ".xhtml", "application/xhtml+xml", prop)
        };
        let toc_heading = opts
            .toc_title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Table of Contents");
        let mut body = nav_page(&toc, &path, toc_heading)
            .replace("<body>", r#"<body id="calibre_generated_inline_toc">"#);
        if !make_three {
            body = body
                .replace("<nav epub:type=\"toc\">", "<div>")
                .replace("</nav>", "</div>");
        }
        additions.insert(path, body.into_bytes());
        let tag = qualified(spine, "itemref");
        let item = format!(r#"<{tag} idref="{id}" linear="yes"/>"#);
        if let Some(first) = spine.children().find(|n| n.is_element())
            && !opts.toc_at_end
        {
            insert(&mut edits, first.range().start, item);
        } else {
            add_child(&mut edits, &src, spine, item)?;
        }
        let reference = qualified(root, "reference");
        let element = format!(
            r#"<{reference} type="toc" title="{}" href="{href}"/>"#,
            xml_escape(toc_heading)
        );
        if let Some(guide) = child(root, "guide") {
            for n in guide
                .children()
                .filter(|n| n.attribute("type") == Some("toc"))
            {
                edits.push((n.range(), String::new()));
            }
            add_child(&mut edits, &src, guide, element)?;
        } else {
            let tag = qualified(root, "guide");
            add_child(&mut edits, &src, root, format!("<{tag}>{element}</{tag}>"))?;
        }
        inline_id = Some(id);
    }
    let mt = qualified(metadata, "meta");
    if make_three {
        if nav.is_none() && inline_id.is_none() {
            let (path, _, _) = resource(
                "navigation",
                ".xhtml",
                "application/xhtml+xml",
                r#" properties="nav""#,
            );
            let toc_heading = opts
                .toc_title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Table of Contents");
            additions.insert(
                path.clone(),
                nav_page(&toc, &path, toc_heading).into_bytes(),
            );
        }
        let modified =
            chrono::DateTime::<chrono::Utc>::from(SystemTime::now()).format("%Y-%m-%dT%H:%M:%SZ");
        if let Some(n) = metadata
            .children()
            .find(|n| n.attribute("property") == Some("dcterms:modified"))
        {
            if let Some(t) = n.children().find(|n| n.is_text()) {
                edits.push((t.range(), modified.to_string()));
            }
        } else {
            add_child(
                &mut edits,
                &src,
                metadata,
                format!(r#"<{mt} property="dcterms:modified">{modified}</{mt}>"#),
            )?;
        }
        let cover_id = metadata
            .children()
            .find(|n| n.attribute("name") == Some("cover"))
            .and_then(|n| n.attribute("content"));
        if let Some(id) = cover_id
            && !items
                .iter()
                .any(|i| i.properties.split_whitespace().any(|p| p == "cover-image"))
            && let Some(item) = manifest.children().find(|n| n.attribute("id") == Some(id))
        {
            attribute(
                &mut edits,
                &src,
                item,
                "properties",
                (item.attribute("properties").unwrap_or("").to_owned() + " cover-image").trim(),
            );
        }
        if !root.attribute("version").unwrap_or("").starts_with('3') {
            let mut refines = String::new();
            for n in metadata.children().filter(|n| n.is_element()) {
                let attrs = n
                    .attributes()
                    .filter(|a| {
                        a.namespace() == Some(crate::metadata::OPF)
                            && matches!(a.name(), "file-as" | "role" | "scheme" | "event")
                    })
                    .collect::<Vec<_>>();
                if attrs.is_empty() {
                    continue;
                }
                let needs_refines = attrs.iter().any(|a| a.name() != "event");
                let id = if !needs_refines {
                    String::new()
                } else if let Some(id) = n.attribute("id") {
                    id.to_string()
                } else {
                    let id = free_name(&mut ids, "metadata-item", "");
                    attribute(&mut edits, &src, n, "id", &id);
                    id
                };
                for a in attrs {
                    let mut start = a.range().start;
                    while start > n.range().start
                        && src
                            .as_bytes()
                            .get(start - 1)
                            .is_some_and(u8::is_ascii_whitespace)
                    {
                        start -= 1;
                    }
                    edits.push((start..a.range().end, String::new()));
                    let (property, scheme) = match a.name() {
                        "role" => ("role", r#" scheme="marc:relators""#),
                        "file-as" => ("file-as", ""),
                        "scheme" => ("identifier-type", ""),
                        _ => continue,
                    };
                    refines += &format!(
                        r##"<{mt} refines="#{}" property="{property}"{scheme}>{}</{mt}>"##,
                        xml_escape(&id),
                        xml_escape(a.value())
                    );
                }
            }
            if !refines.is_empty() {
                add_child(&mut edits, &src, metadata, refines)?;
            }
        }
    } else {
        if let Some(c) = ncx {
            attribute(&mut edits, &src, spine, "toc", &c.id);
        } else {
            let (path, id, _) = resource("toc", ".ncx", "application/x-dtbncx+xml", "");
            additions.insert(path.clone(), ncx_page(&toc, &path, uid, title).into_bytes());
            attribute(&mut edits, &src, spine, "toc", &id);
        }
        if !root.attribute("version").unwrap_or("").starts_with('2') {
            if let Some(cover) = items
                .iter()
                .find(|i| i.properties.split_whitespace().any(|p| p == "cover-image"))
                && metadata
                    .children()
                    .all(|n| n.attribute("name") != Some("cover"))
            {
                add_child(
                    &mut edits,
                    &src,
                    metadata,
                    format!(
                        r#"<{mt} name="cover" content="{}"/>"#,
                        xml_escape(&cover.id)
                    ),
                )?;
            }
            let mut downgraded_meta = String::new();
            let has_meta_name = |name: &str| {
                metadata
                    .children()
                    .any(|m| m.attribute("name") == Some(name))
            };
            let mut series_written = has_meta_name("calibre:series");
            let mut series_idx_written = has_meta_name("calibre:series_index");
            let mut rating_written = has_meta_name("calibre:rating");
            for n in metadata
                .children()
                .filter(|n| n.attribute("property").is_some())
            {
                let property = n.attribute("property").unwrap_or_default();
                let val = n.text().unwrap_or_default().trim();
                if matches!(property, "file-as" | "role")
                    && let Some(id) = n.attribute("refines").and_then(|s| s.strip_prefix('#'))
                    && let Some(target) =
                        metadata.children().find(|m| m.attribute("id") == Some(id))
                    && target.attribute((crate::metadata::OPF, property)).is_none()
                {
                    let pos = src[target.range()]
                        .find([' ', '\t', '\r', '\n', '>'])
                        .ok_or("Invalid metadata element")?
                        + target.range().start;
                    let ns = if target.lookup_namespace_uri(Some("opf")).is_none() {
                        r#" xmlns:opf="http://www.idpf.org/2007/opf""#
                    } else {
                        ""
                    };
                    // Several refinements may target the same creator.
                    if !edits
                        .iter()
                        .any(|(p, s)| p.start == pos && s.contains("xmlns:opf"))
                        && !ns.is_empty()
                    {
                        insert(&mut edits, pos, ns.into());
                    }
                    insert(
                        &mut edits,
                        pos,
                        format!(r#" opf:{property}="{}""#, xml_escape(val)),
                    );
                } else if property == "belongs-to-collection" && !series_written && !val.is_empty()
                {
                    let coll_id = n.attribute("id");
                    let is_series = coll_id.is_none_or(|cid| {
                        let ref_val = format!("#{cid}");
                        metadata
                            .children()
                            .find(|m| {
                                m.attribute("refines") == Some(ref_val.as_str())
                                    && m.attribute("property") == Some("collection-type")
                            })
                            .and_then(|m| m.text())
                            .map(str::trim)
                            .is_none_or(|t| t.eq_ignore_ascii_case("series"))
                    });
                    if is_series {
                        downgraded_meta += &format!(
                            r#"<{mt} name="calibre:series" content="{}"/>"#,
                            xml_escape(val)
                        );
                        series_written = true;
                        if !series_idx_written && let Some(cid) = coll_id {
                            let ref_val = format!("#{cid}");
                            if let Some(pos_val) = metadata
                                .children()
                                .find(|m| {
                                    m.attribute("refines") == Some(ref_val.as_str())
                                        && m.attribute("property") == Some("group-position")
                                })
                                .and_then(|m| m.text())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                downgraded_meta += &format!(
                                    r#"<{mt} name="calibre:series_index" content="{}"/>"#,
                                    xml_escape(pos_val)
                                );
                                series_idx_written = true;
                            }
                        }
                    }
                } else if property == "calibre:rating" && !rating_written && !val.is_empty() {
                    downgraded_meta += &format!(
                        r#"<{mt} name="calibre:rating" content="{}"/>"#,
                        xml_escape(val)
                    );
                    rating_written = true;
                } else if property == "calibre:user_metadata"
                    && let Ok(serde_json::Value::Object(map)) =
                        serde_json::from_str::<serde_json::Value>(val)
                {
                    for (col, col_val) in map {
                        let meta_name = format!("calibre:user_metadata:{col}");
                        if !has_meta_name(&meta_name)
                            && let Ok(encoded) = serde_json::to_string(&col_val)
                        {
                            downgraded_meta += &format!(
                                r#"<{mt} name="{}" content="{}"/>"#,
                                xml_escape(&meta_name),
                                xml_escape(&encoded)
                            );
                        }
                    }
                }
                edits.push((n.range(), String::new()));
            }
            if !downgraded_meta.is_empty() {
                add_child(&mut edits, &src, metadata, downgraded_meta)?;
            }
            for n in metadata
                .children()
                .filter(|n| n.is_element() && n.tag_name().name() == "identifier")
            {
                if n.attribute((crate::metadata::OPF, "scheme")).is_some() {
                    continue;
                }
                let raw = n.text().unwrap_or_default().trim();
                if let Some((scheme, val)) = raw.split_once(':') {
                    let lower = scheme.to_ascii_lowercase();
                    if !lower.is_empty()
                        && !val.is_empty()
                        && !matches!(lower.as_str(), "urn" | "http" | "https" | "mailto")
                        && lower.bytes().all(|b| {
                            b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b)
                        })
                    {
                        let pos = src[n.range()]
                            .find([' ', '\t', '\r', '\n', '>'])
                            .ok_or("Invalid identifier element")?
                            + n.range().start;
                        let ns = if n.lookup_namespace_uri(Some("opf")).is_none() {
                            r#" xmlns:opf="http://www.idpf.org/2007/opf""#
                        } else {
                            ""
                        };
                        insert(
                            &mut edits,
                            pos,
                            format!(
                                r#"{ns} opf:scheme="{}""#,
                                xml_escape(&lower.to_ascii_uppercase())
                            ),
                        );
                        if let Some(t) = n.children().find(|c| c.is_text()) {
                            edits.push((t.range(), xml_escape(val)));
                        }
                    }
                }
            }
            let spine_refs: BTreeSet<&str> = spine
                .children()
                .filter(|n| n.tag_name().name() == "itemref")
                .filter_map(|n| n.attribute("idref"))
                .collect();
            for n in manifest
                .children()
                .chain(spine.children())
                .chain([root, spine])
            {
                if n.tag_name().name() == "item"
                    && n.attribute("properties")
                        .is_some_and(|p| p.split_whitespace().any(|w| w == "nav"))
                    && n.attribute("id").is_some_and(|id| !spine_refs.contains(id))
                {
                    if let Some(href) = n.attribute("href")
                        && let Some(path) = resolve(package, href)
                    {
                        removals.insert(path);
                    }
                    edits.push((n.range(), String::new()));
                    continue;
                }
                for a in n.attributes().filter(|a| {
                    matches!(
                        a.name(),
                        "properties" | "prefix" | "page-progression-direction" | "media-overlay"
                    )
                }) {
                    edits.push((a.range(), String::new()));
                }
            }
        }
    }
    if opts.no_svg_cover || opts.preserve_cover_aspect_ratio {
        let cover_page_path = child(root, "guide")
            .and_then(|g| g.children().find(|n| n.attribute("type") == Some("cover")))
            .and_then(|n| n.attribute("href"))
            .and_then(|h| resolve(package, h))
            .or_else(|| {
                spine
                    .children()
                    .find(|n| n.tag_name().name() == "itemref")
                    .and_then(|r| r.attribute("idref"))
                    .and_then(|id| items.iter().find(|i| i.id == id))
                    .filter(|i| {
                        let lower = i.path.to_ascii_lowercase();
                        lower.contains("cover") || lower.contains("titlepage")
                    })
                    .map(|i| i.path.clone())
            });
        if let Some(cover_path) = cover_page_path
            && let Ok(page_xml) = xml(zip, &cover_path)
            && let Ok(page_doc) = parse(&page_xml)
            && let Some(svg) = page_doc
                .descendants()
                .find(|n| n.tag_name().name() == "svg")
        {
            let mut updated = None;
            if opts.no_svg_cover {
                let href = svg
                    .descendants()
                    .find(|n| n.tag_name().name() == "image")
                    .and_then(|img| {
                        img.attribute("href")
                            .or_else(|| img.attribute(("http://www.w3.org/1999/xlink", "href")))
                    });
                if let Some(href) = href {
                    let mut next = page_xml.clone();
                    next.replace_range(
                        svg.range(),
                        &format!(
                            r#"<div style="text-align: center;"><img src="{}" alt="cover" style="max-width: 100%; max-height: 100%;"/></div>"#,
                            xml_escape(href)
                        ),
                    );
                    updated = Some(next);
                }
            } else if opts.preserve_cover_aspect_ratio
                && let Some(attr) = svg.attributes().find(|a| a.name() == "preserveAspectRatio")
                && attr.value().trim().eq_ignore_ascii_case("none")
            {
                let mut next = page_xml.clone();
                next.replace_range(attr.range_value(), "xMidYMid meet");
                updated = Some(next);
            }
            if let Some(next) = updated {
                additions.insert(cover_path, next.into_bytes());
            }
        }
    }
    if !added_items.is_empty() {
        add_child(&mut edits, &src, manifest, added_items)?;
    }
    let src = apply(src, edits);
    parse(&src)?;
    Ok(PackageChanges {
        opf: src,
        resources: additions,
        removals,
        manifest: items,
    })
}

fn transform(
    input: &Path,
    output: &mut File,
    opts: &EpubOptions,
    flow: crate::FlowOptions,
) -> Result<(), String> {
    crate::metadata::check_epub_content(input)?;
    let split = crate::flow::prepare(input, flow)?;
    let input = split.as_ref().map_or(input, |t| t.path());
    let mut zip = ZipArchive::new(File::open(input).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    if zip.index_for_name("META-INF/signatures.xml").is_some() {
        return Err("Changing this EPUB would invalidate its digital signatures.".into());
    }
    let opf = package_path(&mut zip)?;
    let (source, codec) = crate::metadata::xml_source(&mut zip, &opf)?;
    let mut names = BTreeSet::new();
    for index in 0..zip.len() {
        let file = zip.by_index(index).map_err(|e| e.to_string())?;
        if !file.is_dir() {
            names.insert(file.name().map_err(|e| e.to_string())?.into_owned());
        }
    }
    let PackageChanges {
        opf: package,
        resources: mut changes,
        removals,
        manifest: items,
    } = package(source, &opf, &mut zip, &names, opts)?;
    for removed in &removals {
        names.remove(removed);
    }
    changes.insert(opf.clone(), codec.encode(&package));
    let (container, encoding) = crate::metadata::xml_source(&mut zip, "META-INF/container.xml")?;
    let mut edits = vec![];
    crate::edit::attribute(
        &mut edits,
        &container,
        parse(&container)?.root_element(),
        "version",
        "1.0",
    );
    changes.insert(
        "META-INF/container.xml".into(),
        encoding.encode(&apply(container, edits)),
    );
    names.extend(changes.keys().cloned());
    let paths = if opts.flatten {
        flattened(&names)
    } else {
        Paths::new()
    };
    let types: BTreeMap<_, _> = items
        .iter()
        .map(|i| (i.path.as_str(), i.mime.as_str()))
        .collect();
    let mut out = ZipWriter::new(output);
    let opts_deflate =
        SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let opts_store =
        SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    out.start_file("mimetype", opts_store)
        .map_err(|e| e.to_string())?;
    out.write_all(b"application/epub+zip")
        .map_err(|e| e.to_string())?;
    for name in names.iter().filter(|n| n.as_str() != "mimetype") {
        let mime = types.get(name.as_str()).copied().unwrap_or("");
        let css = mime == "text/css" || name.ends_with(".css");
        let markup = mime.ends_with("+xml")
            || mime == "text/html"
            || [".xml", ".opf", ".ncx", ".xhtml", ".svg", ".smil"]
                .iter()
                .any(|s| name.ends_with(s));
        let raster = opts.max_image_size != ImageSize::None
            && matches!(
                mime,
                "image/jpeg" | "image/jpg" | "image/png" | "image/gif" | "image/webp"
            );
        let new_name = paths.get(name).unwrap_or(name);
        if !changes.contains_key(name) && !(opts.flatten && (css || markup)) && !raster {
            let entry = zip.by_name(name).map_err(|e| e.to_string())?;
            if new_name == name {
                out.raw_copy_file(entry)
            } else {
                out.raw_copy_file_rename(entry, new_name.as_str())
            }
            .map_err(|e| e.to_string())?;
            continue;
        }
        let mut bytes = if let Some(data) = changes.remove(name) {
            data
        } else {
            let mut file = zip.by_name(name).map_err(|e| e.to_string())?;
            let limit = if raster { 128 << 20 } else { 16 << 20 };
            if file.size() > limit {
                return Err(format!("Resource too large to transform: {name}"));
            }
            let mut data = vec![];
            (&mut file)
                .take(limit + 1)
                .read_to_end(&mut data)
                .map_err(|e| e.to_string())?;
            if data.len() as u64 > limit {
                return Err(format!("Resource too large to transform: {name}"));
            }
            data
        };
        if opts.flatten && (markup || css) {
            let (s, enc) = decode_xml(&bytes, name)?;
            bytes = enc.encode(&if css {
                css_urls(&s, name, &paths)
            } else {
                rewrite_xml(s, name, &paths)?
            });
        } else if raster && let Some(scaled) = resize(&bytes, opts.max_image_size)? {
            bytes = scaled;
        }
        out.start_file(new_name.as_str(), opts_deflate)
            .map_err(|e| e.to_string())?;
        out.write_all(&bytes).map_err(|e| e.to_string())?;
    }
    out.finish().map_err(|e| e.to_string())?;
    Ok(())
}
/// Convert and apply the selected EPUB output options before replacing the destination.
pub fn convert_epub(source: &Path, destination: &Path, opts: &EpubOptions) -> Result<(), String> {
    convert_epub_flow(source, destination, opts, crate::FlowOptions::EPUB)
}
pub fn convert_epub_flow(
    source: &Path,
    destination: &Path,
    opts: &EpubOptions,
    flow: crate::FlowOptions,
) -> Result<(), String> {
    if crate::format(destination)? != "epub" {
        return Err("EPUB options require an EPUB output filename.".into());
    }
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut output = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    if crate::format(source)? == "kepub" {
        let clean = crate::kepub_input::cleaned(source)?;
        transform(clean.path(), output.as_file_mut(), opts, flow)?;
    } else if crate::format(source)? == "epub" {
        transform(source, output.as_file_mut(), opts, flow)?;
    } else {
        let dir = tempfile::tempdir_in(parent).map_err(|e| e.to_string())?;
        let intermediate = dir.path().join("converted.epub");
        crate::convert(source, &intermediate)?;
        transform(&intermediate, output.as_file_mut(), opts, flow)?;
    }
    output.as_file_mut().flush().map_err(|e| e.to_string())?;
    output.persist(destination).map_err(|e| e.to_string())?;
    Ok(())
}
