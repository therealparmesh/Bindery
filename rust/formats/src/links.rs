//! ebook-rs 0.23.1 combines the spine for HTML and Markdown but leaves links
//! pointing at the original chapter files. Resolve them while paths still exist.
use crate::{metadata, parse_xml_dtd, resolve_package_href};
use ebook_rs::Book;
use percent_encoding::percent_decode_str;
use std::collections::{HashMap, HashSet};

pub(super) fn flatten(book: &mut Book, markdown: bool) {
    let sections = book.sections();
    if !sections.iter().any(|s| s.raw_html.contains("href")) {
        return;
    }
    let paths: HashMap<_, _> = sections
        .iter()
        .enumerate()
        .map(|(i, s)| (s.full_path.as_str(), i))
        .collect();
    let mut targets = HashMap::new();
    let mut links = Vec::new();
    for (i, sec) in sections.iter().enumerate() {
        let Ok(doc) = parse_xml_dtd(&sec.raw_html) else {
            continue;
        };
        let Some(body) = doc.descendants().find(|n| n.tag_name().name() == "body") else {
            continue;
        };
        let Some(start) = metadata::opening_tag_end(&sec.raw_html, body) else {
            continue;
        };
        targets.insert((i, String::new()), start);
        for node in body.descendants().filter(|n| n.is_element()) {
            let anchor = node.tag_name().name().eq_ignore_ascii_case("a");
            let id_attr = node.attribute("id");
            let name_attr = anchor.then(|| node.attribute("name")).flatten();
            if id_attr.is_some() || name_attr.is_some() {
                let pos = anchor_pos(&sec.raw_html, start, node, markdown);
                if let Some(id) = id_attr {
                    targets.insert((i, id.to_owned()), pos);
                }
                if let Some(name) = name_attr {
                    targets.insert((i, name.to_owned()), pos);
                }
            }
            if !anchor {
                continue;
            }
            let Some(attr) = node.attribute_node("href") else {
                continue;
            };
            let href = attr.value().trim();
            if href.is_empty() {
                continue;
            }
            let (path, fragment) = href.split_once('#').unwrap_or((href, ""));
            let to = if path.is_empty() {
                i
            } else {
                let Some(path) = resolve_package_href(&sec.full_path, path) else {
                    continue;
                };
                let Some(&to) = paths.get(path.as_str()) else {
                    continue;
                };
                to
            };
            let Ok(id) = percent_decode_str(fragment).decode_utf8() else {
                continue;
            };
            links.push((i, attr.range_value(), (to, id.into_owned())));
        }
    }

    // Different chapters can reuse the same ID. Give each referenced position
    // one unique anchor, keeping existing IDs intact for stylesheets.
    let existing: HashSet<_> = targets.keys().map(|(_, id)| id.as_str()).collect();
    let mut edits = vec![Vec::new(); sections.len()];
    let mut anchors = HashMap::new();
    for (i, range, target) in links {
        let Some(&pos) = targets.get(&target) else {
            continue;
        };
        let to = target.0;
        let id = anchors.entry((to, pos)).or_insert_with(|| {
            let mut id = format!("bindery-{to}-{pos}");
            while existing.contains(id.as_str()) {
                id.push('-');
            }
            let tag = format!(r#"<a id="{id}"></a>"#);
            // Markdown drops HTML elements but preserves literal text.
            let text = if markdown {
                crate::escape_xml_text(&tag)
            } else {
                tag
            };
            edits[to].push((pos..pos, text));
            id
        });
        edits[i].push((range, format!("#{id}")));
    }
    for (section, mut edits) in book.sections_mut().iter_mut().zip(edits) {
        if edits.is_empty() {
            continue;
        }
        edits.sort_unstable_by_key(|(range, _)| range.start);
        let src = &section.raw_html;
        let mut html = String::with_capacity(src.len());
        let mut cursor = 0;
        for (range, text) in edits {
            if range.start < cursor {
                continue;
            }
            html.push_str(&src[cursor..range.start]);
            html.push_str(&text);
            cursor = range.end;
        }
        html.push_str(&src[cursor..]);
        section.raw_html = html;
        section.processed_html.clone_from(&section.raw_html);
    }
}

fn anchor_pos(
    html: &str,
    body_start: usize,
    node: roxmltree::Node<'_, '_>,
    markdown: bool,
) -> usize {
    if !markdown {
        return node.range().start.max(body_start);
    }
    if let Some(outer) = node
        .ancestors()
        .filter(|n| {
            n.is_element()
                && matches!(
                    n.tag_name().name().to_ascii_lowercase().as_str(),
                    "table" | "pre" | "code"
                )
        })
        .last()
    {
        return outer.range().start.max(body_start);
    }
    if node.tag_name().name().eq_ignore_ascii_case("li") {
        if let Some(inner) = metadata::element_inner_range(html, node) {
            return inner.start.max(body_start);
        }
        if let Some(list) = node.ancestors().find(|n| {
            n.is_element()
                && matches!(
                    n.tag_name().name().to_ascii_lowercase().as_str(),
                    "ul" | "ol"
                )
        }) {
            return list.range().start.max(body_start);
        }
    }
    node.range().start.max(body_start)
}
