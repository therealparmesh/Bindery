use super::{css, parse};
use crate::{
    kepub::{Edits, apply, qualified},
    metadata::resolve,
};
use ebook_rs::dom::xml_escape;
use roxmltree::Node;
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

fn inner(node: Node<'_, '_>) -> Option<Range<usize>> {
    Some(node.first_child()?.range().start..node.last_child()?.range().end)
}

fn priority(n: Node<'_, '_>) -> Option<usize> {
    Some(match n.tag_name().name() {
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => 0,
        "div"
            if n.parent_element()
                .is_some_and(|p| p.tag_name().name() == "body") =>
        {
            1
        }
        "pre" => 2,
        "hr" => 3,
        "p" => 4,
        "div" => 5,
        "br" => 6,
        "li" => 7,
        _ => return None,
    })
}

// Clone the surrounding structure at nested cuts, but only the original
// opening tag owns an anchor. This keeps a link's destination unambiguous.
fn section(
    source: &str,
    body: Node<'_, '_>,
    content: &Range<usize>,
    range: Range<usize>,
) -> String {
    let mut out = source[..content.start].to_owned();
    let ends: Vec<_> = body
        .descendants()
        .skip(1)
        .filter(|n| n.is_element() && n.has_children())
        .collect();
    for n in &ends {
        let r = n.range();
        if r.start < range.start
            && range.start < r.end
            && let Some(first) = n.first_child()
        {
            let head = r.start..first.range().start;
            let edits = n
                .attributes()
                .filter(|a| matches!(a.name(), "id" | "name"))
                .map(|a| {
                    let r = a.range();
                    (r.start - head.start..r.end - head.start, String::new())
                })
                .collect();
            out.push_str(&apply(source[head].into(), edits));
        }
    }
    out.push_str(&source[range.clone()]);
    for n in ends.iter().rev() {
        let r = n.range();
        if r.start < range.end && range.end < r.end {
            out.push_str("</");
            out.push_str(&qualified(*n, n.tag_name().name()));
            out.push('>');
        }
    }
    out.push_str(&source[content.end..]);
    out
}
fn meaningful(body: Node<'_, '_>, r: &Range<usize>) -> bool {
    body.descendants().any(|n| {
        r.contains(&n.range().start)
            && ((n.is_text() && n.text().is_some_and(|s| !s.trim().is_empty()))
                || matches!(
                    n.tag_name().name(),
                    "img" | "svg" | "video" | "audio" | "math" | "object"
                ))
    })
}

fn size_segments(
    source: &str,
    body: Node<'_, '_>,
    content: &Range<usize>,
    r: Range<usize>,
    max: usize,
    out: &mut Vec<Range<usize>>,
) -> Result<(), String> {
    let size = section(source, body, content, r.clone()).len();
    if max == 0 || size <= max {
        out.push(r);
        return Ok(());
    }
    if max < 5 * 1024 {
        return Err("Requested size is too small for a split".into());
    }
    let mut candidates: [Vec<usize>; 8] = Default::default();
    for n in body.descendants().filter(|n| n.is_element()) {
        if let Some(group) = priority(n)
            && r.contains(&n.range().start)
        {
            candidates[group].push(n.range().start);
        }
    }
    for mut group in candidates {
        while !group.is_empty() {
            let at = group.remove(group.len() / 2);
            if at <= r.start || at >= r.end {
                continue;
            }
            let (left, right) = (r.start..at, at..r.end);
            if !meaningful(body, &left)
                || !meaningful(body, &right)
                || section(source, body, content, left.clone()).len() < 5120
                || section(source, body, content, right.clone()).len() < 5120
            {
                continue;
            }
            size_segments(source, body, content, left, max, out)?;
            size_segments(source, body, content, right, max, out)?;
            return Ok(());
        }
    }
    // Calibre keeps unsplit oversized sections intact rather than failing conversion.
    out.push(r);
    Ok(())
}

pub(super) fn pieces(
    source: &str,
    path: &str,
    sheets: &BTreeMap<String, Vec<css::Rule>>,
    opts: super::FlowOptions,
    used_sheets: &mut BTreeSet<String>,
) -> Result<Vec<String>, String> {
    let lower = source.to_ascii_lowercase();
    if (opts.size_kb == 0 || source.len() <= opts.size_kb.saturating_mul(1024))
        && (opts.dont_split_on_page_breaks
            || (sheets.is_empty()
                && !lower.contains("page-break-")
                && !lower.contains("break-before")
                && !lower.contains("break-after")))
    {
        return Ok(vec![source.into()]);
    }
    let repaired;
    let (source, doc) = match parse(source) {
        Ok(doc) => (source, doc),
        Err(original) => {
            repaired = ebook_rs::dom::sanitize_and_repair_xml(source);
            let doc = parse(&repaired).map_err(|_| original)?;
            (repaired.as_str(), doc)
        }
    };
    let Some(body) = doc.descendants().find(|n| n.tag_name().name() == "body") else {
        return Ok(vec![source.into()]);
    };
    let Some(content) = inner(body) else {
        return Ok(vec![source.into()]);
    };
    let mut styles = Vec::new();
    let mut inline = Vec::new();
    let mut edits = Edits::new();
    let mut breaks = BTreeMap::new();
    if !opts.dont_split_on_page_breaks {
        for n in doc.descendants().filter(|n| n.is_element()) {
            match n.tag_name().name() {
                "link"
                    if n.attribute("rel")
                        .unwrap_or("")
                        .split_whitespace()
                        .any(|v| v.eq_ignore_ascii_case("stylesheet")) =>
                {
                    if let Some((path, s)) = n
                        .attribute("href")
                        .and_then(|h| resolve(path, h))
                        .and_then(|p| sheets.get_key_value(&p))
                    {
                        styles.push((path.as_str(), s.as_slice()));
                    }
                }
                "style" => {
                    for t in n.children().filter(|n| n.is_text()) {
                        let (new, rules) = css::stylesheet(t.text().unwrap_or(""));
                        if !rules.is_empty() {
                            edits.push((t.range(), xml_escape(&new)));
                            inline.push(rules);
                        }
                    }
                }
                _ => (),
            }
        }
        styles.extend(inline.iter().map(|v| ("", v.as_slice())));
        if styles.iter().any(|(_, s)| !s.is_empty()) {
            let mut attr = String::from("data-calibre-flow-index");
            while source.contains(&attr) {
                attr.push('x');
            }
            let mut marked = String::with_capacity(source.len());
            let mut cursor = 0;
            for n in body.descendants().skip(1).filter(|n| n.is_element()) {
                let at = n.range().start
                    + 1
                    + source[n.range().start + 1..]
                        .find(|c: char| c.is_whitespace() || c == '/' || c == '>')
                        .unwrap_or(0);
                marked.push_str(&source[cursor..at]);
                marked.push_str(&format!(" {attr}=\"{}\"", n.range().start));
                cursor = at;
            }
            marked.push_str(&source[cursor..]);
            breaks.extend(css::matches(&marked, &attr, styles.into_iter()));
        }
        for n in body.descendants().skip(1).filter(|n| n.is_element()) {
            if let Some(a) = n.attribute_node("style") {
                let (new, b) = css::inline(a.value());
                if let Some(before) = b {
                    breaks.insert(n.range().start, (before, ""));
                    edits.push((a.range_value(), xml_escape(&new)));
                }
            }
        }
    }
    let mut cuts = BTreeMap::new();
    for n in body.descendants().skip(1).filter(|n| n.is_element()) {
        if let Some((before, sheet)) = breaks.get(&n.range().start) {
            cuts.insert(
                if *before {
                    n.range().start
                } else {
                    n.range().end
                },
                *sheet,
            );
        }
    }
    let mut segments = Vec::new();
    let mut start = content.start;
    for end in cuts.keys().copied().chain([content.end]) {
        if end > start && meaningful(body, &(start..end)) {
            segments.push(start..end);
            start = end;
        }
    }
    if let Some(last) = segments.last_mut() {
        last.end = content.end;
    } else {
        segments.push(content.clone());
    }
    for segment in segments.iter().take(segments.len() - 1) {
        if let Some(sheet) = cuts.get(&segment.end)
            && !sheet.is_empty()
        {
            used_sheets.insert((*sheet).to_owned());
        }
    }
    let mut ranges = Vec::new();
    for r in segments {
        size_segments(
            source,
            body,
            &content,
            r,
            opts.size_kb.saturating_mul(1024),
            &mut ranges,
        )?;
    }
    if ranges.len() == 1 {
        return Ok(vec![source.to_owned()]);
    }
    ranges
        .into_iter()
        .map(|r| {
            let section = section(source, body, &content, r);
            // Edits in a partial document now have different byte offsets. Read
            // its declarations again without collecting any more split points.
            if edits.is_empty() {
                return Ok(section);
            }
            let doc = parse(&section)?;
            let mut clean = Edits::new();
            for n in doc.descendants().filter(|n| n.is_element()) {
                if let Some(a) = n.attribute_node("style") {
                    let (v, b) = css::inline(a.value());
                    if b.is_some() {
                        clean.push((a.range_value(), xml_escape(&v)));
                    }
                }
                if n.tag_name().name() == "style" {
                    for t in n.children().filter(|t| t.is_text()) {
                        let (val, rules) = css::stylesheet(t.text().unwrap_or(""));
                        if !rules.is_empty() {
                            clean.push((t.range(), xml_escape(&val)));
                        }
                    }
                }
            }
            Ok(apply(section, clean))
        })
        .collect()
}
