//! Cover designation and front matter for Kobo's renderer.
use crate::{
    kepub::{Edits, apply, close, qualified, relative},
    metadata::{cover_resource, resolve, xml_source},
};
use ebook_rs::dom::xml_escape;
use roxmltree::{Document, Node};
use std::{collections::BTreeMap, fs::File};
use zip::ZipArchive;

fn named<'a, 'input>(node: Node<'a, 'input>, tag: &str) -> Option<Node<'a, 'input>> {
    node.children().find(|n| n.tag_name().name() == tag)
}
fn probably_title(html: &str) -> Result<bool, String> {
    let doc = Document::parse_with_options(
        html,
        roxmltree::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        },
    )
    .map_err(|e| e.to_string())?;
    if doc
        .descendants()
        .filter(|n| n.tag_name().name() == "title")
        .any(|n| {
            n.descendants()
                .filter(|n| n.is_text())
                .filter_map(|n| n.text())
                .collect::<String>()
                .split_whitespace()
                .any(|s| s.eq_ignore_ascii_case("cover"))
        })
    {
        return Ok(true);
    }
    let Some(body) = doc.descendants().find(|n| n.tag_name().name() == "body") else {
        return Ok(false);
    };
    let images = body
        .descendants()
        .filter(|n| {
            n.tag_name().name() == "img"
                || (n.tag_name().name() == "svg"
                    && !n.ancestors().skip(1).any(|n| n.tag_name().name() == "svg"))
        })
        .count();
    let len = body
        .descendants()
        .filter(|n| {
            n.is_text()
                && !n.ancestors().any(|a| {
                    matches!(a.tag_name().name(), "script" | "style")
                        || a.tag_name().namespace() == Some("http://www.w3.org/2000/svg")
                            && matches!(a.tag_name().name(), "title" | "desc")
                })
        })
        .filter_map(|n| n.text())
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .count();
    Ok(matches!(images,0 if len<=50) || matches!(images,1 if len<=10))
}

fn unique(
    zip: &ZipArchive<File>,
    manifest: Node<'_, '_>,
    package: &str,
    name: &str,
    ext: &str,
) -> (String, String, String) {
    for i in 0usize.. {
        let id = if i == 0 {
            name.to_owned()
        } else {
            format!("{name}-{i}")
        };
        let href = format!("{id}.{ext}");
        let path = resolve(package, &href).expect("fixed relative resource");
        if zip.index_for_name(&path).is_none()
            && !manifest.children().any(|n| {
                n.attribute("id") == Some(&id)
                    || n.attribute("href")
                        .and_then(|h| resolve(package, h))
                        .as_ref()
                        == Some(&path)
            })
        {
            return (id, href, path);
        }
    }
    unreachable!()
}

pub(super) fn prepare(
    zip: &mut ZipArchive<File>,
    package: &str,
    source: &str,
    script: &str,
    additions: &mut BTreeMap<String, Vec<u8>>,
) -> Result<String, String> {
    let doc = Document::parse_with_options(
        source,
        roxmltree::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        },
    )
    .map_err(|e| e.to_string())?;
    let root = doc.root_element();
    let manifest = named(root, "manifest").ok_or("Missing EPUB manifest")?;
    let spine = named(root, "spine").ok_or("Missing EPUB spine")?;
    let items = manifest
        .children()
        .filter(|n| n.tag_name().name() == "item");
    let first = spine
        .children()
        .find(|n| n.tag_name().name() == "itemref" && n.attribute("linear") != Some("no"))
        .and_then(|r| {
            items
                .clone()
                .find(|n| n.attribute("id") == r.attribute("idref"))
        });
    let item_path = |n: Node<'_, '_>| n.attribute("href").and_then(|v| resolve(package, v));
    let image = cover_resource(zip, &doc, package).or_else(|| {
        first
            .filter(|n| {
                matches!(
                    n.attribute("media-type"),
                    Some("image/png" | "image/jpeg" | "image/webp")
                )
            })
            .and_then(item_path)
    });
    let mut edits = Edits::new();
    let mut markup = String::new();
    let tag = qualified(manifest, "item");
    let cover = if let Some(path) = image {
        for item in items.clone() {
            let selected = item_path(item).as_ref() == Some(&path);
            let attr = item.attributes().find(|a| a.name() == "properties");
            let mut properties = attr
                .iter()
                .flat_map(|a| a.value().split_whitespace())
                .filter(|p| *p != "cover-image")
                .collect::<Vec<_>>();
            if selected {
                properties.push("cover-image");
            }
            if let Some(attr) = attr {
                if attr.value().split_whitespace().collect::<Vec<_>>() != properties {
                    if properties.is_empty() {
                        edits.push((attr.range(), String::new()));
                    } else {
                        edits.push((attr.range_value(), xml_escape(&properties.join(" "))));
                    }
                }
            } else if selected {
                let pos = item.range().start
                    + source[item.range()]
                        .find(|c: char| c.is_whitespace() || c == '/' || c == '>')
                        .ok_or("Invalid manifest item")?;
                edits.push((pos..pos, " properties=\"cover-image\"".into()));
            }
        }
        path
    } else {
        let (id, href, path) = unique(
            zip,
            manifest,
            package,
            "kobo-cover-image-generated-by-calibre",
            "jpeg",
        );
        let title = doc
            .descendants()
            .find(|n| n.tag_name().name() == "title")
            .and_then(|n| n.text())
            .unwrap_or("Unknown");
        let authors = doc
            .descendants()
            .filter(|n| n.tag_name().name() == "creator")
            .filter_map(|n| n.text())
            .collect::<Vec<_>>()
            .join(" & ");
        let image = crate::cover::generate(title, &authors)?;
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 85)
            .encode_image(&image)
            .map_err(|e| e.to_string())?;
        additions.insert(path.clone(), bytes);
        markup.push_str(&format!(
            r#"<{tag} id="{id}" href="{href}" media-type="image/jpeg" properties="cover-image"/>"#
        ));
        path
    };
    let has_title = named(root, "guide")
        .is_some_and(|g| g.children().any(|n| n.attribute("type") == Some("cover")))
        || items.clone().any(|n| {
            n.attribute("properties")
                .is_some_and(|s| s.split_whitespace().any(|p| p == "calibre:title-page"))
        });
    let make_page = if has_title {
        false
    } else if let Some(f) = first.and_then(item_path) {
        if f.contains("cover") || f.rsplit('/').next().unwrap_or("").contains("title") {
            false
        } else if first
            .and_then(|n| n.attribute("media-type"))
            .is_some_and(|m| m.starts_with("image/"))
        {
            true
        } else {
            !probably_title(&xml_source(zip, &f)?.0)?
        }
    } else {
        true
    };
    if make_page {
        let (id, href, path) = unique(
            zip,
            manifest,
            package,
            "kobo-title-page-generated-by-calibre",
            "xhtml",
        );
        let page = format!(
            r#"<html xmlns="http://www.w3.org/1999/xhtml" lang="en"><head><title>Dummy title page created by calibre</title><style id="kobostylehacks">div#book-inner {{ margin: 0 }}</style><style id="koboSpanStyle">.koboSpan {{ -webkit-text-combine: inherit }}</style><script type="text/javascript" src="{}"></script></head><body><div id="book-columns"><div id="book-inner"><img src="{}" alt="cover" style="height: 100%"/></div></div></body></html>"#,
            xml_escape(&crate::epub_options::uri(&relative(&path, script))),
            xml_escape(&crate::epub_options::uri(&relative(&path, &cover)))
        );
        let is_epub3 = root.attribute("version").unwrap_or("").starts_with('3');
        let props = if is_epub3 {
            "calibre:title-page scripted"
        } else {
            "calibre:title-page"
        };
        if let Some(prefix_attr) = root.attributes().find(|a| a.name() == "prefix") {
            let has_calibre = prefix_attr
                .value()
                .split_whitespace()
                .any(|tok| tok == "calibre:");
            if !has_calibre {
                let updated = format!(
                    "{} calibre: https://calibre-ebook.com",
                    prefix_attr.value().trim()
                );
                edits.push((prefix_attr.range_value(), xml_escape(updated.trim())));
            }
        } else {
            let pos = root.range().start
                + source[root.range()]
                    .find(|c: char| c.is_whitespace() || c == '/' || c == '>')
                    .ok_or("Invalid package element")?;
            edits.push((
                pos..pos,
                r#" prefix="calibre: https://calibre-ebook.com""#.into(),
            ));
        }
        markup.push_str(&format!(
            r#"<{tag} id="{id}" href="{href}" media-type="application/xhtml+xml" properties="{props}"/>"#
        ));
        additions.insert(path, page.into_bytes());
        let pos = spine
            .first_child()
            .map(|n| n.range().start)
            .unwrap_or(close(source, spine)?);
        edits.push((
            pos..pos,
            format!(r#"<{} idref="{id}"/>"#, qualified(spine, "itemref")),
        ));
    }
    let pos = close(source, manifest)?;
    edits.push((pos..pos, markup));
    Ok(apply(source.to_owned(), edits))
}
