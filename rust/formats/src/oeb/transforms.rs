//! Faithful Rust ports of Calibre 9.20's OEB transforms:
//! `unsmarten.py`, `linearize_tables.py`, `page_margin.py`, `data_url.py`,
//! `jacket.py` (`RemoveFirstImage` + `Jacket`), and `search_replace.py`.

use super::{
    dom::{Element, Node},
    flatcss::{parse_declarations, scan_css_blocks},
};
use base64::Engine as _;
use regex::RegexBuilder;
use std::collections::{BTreeMap, BTreeSet};

const TABLE_TAGS: &[&str] = &[
    "table", "td", "tr", "th", "caption", "tbody", "tfoot", "thead", "colgroup", "col",
];

const TABLE_STRIP_ATTRS: &[&str] = &[
    "style",
    "font",
    "valign",
    "colspan",
    "width",
    "height",
    "rowspan",
    "summary",
    "align",
    "cellspacing",
    "cellpadding",
    "frames",
    "rules",
    "border",
];

/// Exact port of `calibre.utils.unsmarten.unsmarten_text`.
pub fn unsmarten_text(input: &str) -> String {
    const MAP: &[(&str, &str)] = &[
        ("&#8211;", "--"),
        ("&ndash;", "--"),
        ("\u{2013}", "--"),
        ("&#8212;", "---"),
        ("&mdash;", "---"),
        ("\u{2014}", "---"),
        ("&#8230;", "..."),
        ("&hellip;", "..."),
        ("\u{2026}", "..."),
        ("&#8220;", "\""),
        ("&#8221;", "\""),
        ("&#8222;", "\""),
        ("&#8243;", "\""),
        ("&ldquo;", "\""),
        ("&rdquo;", "\""),
        ("&bdquo;", "\""),
        ("&Prime;", "\""),
        ("\u{201c}", "\""),
        ("\u{201d}", "\""),
        ("\u{201e}", "\""),
        ("\u{2033}", "\""),
        ("&#8216;", "'"),
        ("&#8217;", "'"),
        ("&#8242;", "'"),
        ("&lsquo;", "'"),
        ("&rsquo;", "'"),
        ("&prime;", "'"),
        ("\u{2018}", "'"),
        ("\u{2019}", "'"),
        ("\u{2032}", "'"),
    ];
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        let rest = &input[i..];
        let mut matched = false;
        for &(pat, rep) in MAP {
            if rest.starts_with(pat) {
                out.push_str(rep);
                i += pat.len();
                matched = true;
                break;
            }
        }
        if !matched {
            let ch = rest.chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// Exact port of `calibre.ebooks.oeb.transforms.unsmarten.UnsmartenPunctuation`.
/// Preserves text inside `<pre>` elements.
pub fn unsmarten_xhtml(root: &mut Element) {
    if let Some(body) = root.find_child_mut("body") {
        unsmarten_node(body);
    }
}

fn unsmarten_node(el: &mut Element) {
    if el.local_name().eq_ignore_ascii_case("pre") {
        return;
    }
    for ch in &mut el.children {
        match ch {
            Node::Text(t) => *t = unsmarten_text(t),
            Node::Element(c) => unsmarten_node(c),
        }
    }
}

/// Smarten straight quotes, dashes, and ellipses inside body text while skipping
/// `<pre>`, `<code>`, `<script>`, and `<style>`.
pub fn smarten_xhtml(root: &mut Element) {
    if let Some(body) = root.find_child_mut("body") {
        let mut prev = None;
        smarten_node(body, &mut prev);
    }
}

fn smarten_node(el: &mut Element, prev: &mut Option<char>) {
    let local = el.local_name().to_ascii_lowercase();
    if matches!(local.as_str(), "pre" | "code" | "script" | "style") {
        return;
    }
    let is_block = matches!(
        local.as_str(),
        "body"
            | "p"
            | "div"
            | "li"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "blockquote"
            | "td"
            | "th"
            | "dd"
            | "dt"
            | "figcaption"
            | "section"
            | "article"
            | "br"
    );
    if is_block {
        *prev = None;
    }
    for ch in &mut el.children {
        match ch {
            Node::Text(t) => {
                *t = smarten_text_with_prev(t, *prev);
                if let Some(last) = t.chars().last() {
                    *prev = Some(last);
                }
            }
            Node::Element(c) => smarten_node(c, prev),
        }
    }
    if is_block {
        *prev = None;
    }
}

pub fn smarten_text(input: &str) -> String {
    smarten_text_with_prev(input, None)
}

fn smarten_text_with_prev(input: &str, initial_prev: Option<char>) -> String {
    let s = input
        .replace("---", "\u{2014}")
        .replace("--", "\u{2013}")
        .replace("...", "\u{2026}");
    let mut out = String::with_capacity(s.len());
    let chars: Vec<char> = s.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        let prev = if i == 0 {
            initial_prev
        } else {
            chars.get(i - 1).copied()
        };
        let opening = prev.is_none_or(|p| {
            p.is_whitespace() || matches!(p, '(' | '[' | '{' | '\u{2014}' | '\u{2013}')
        });
        match c {
            '"' => out.push(if opening { '\u{201c}' } else { '\u{201d}' }),
            '\'' => out.push(if opening { '\u{2018}' } else { '\u{2019}' }),
            _ => out.push(c),
        }
    }
    out
}

/// Exact port of `calibre.ebooks.oeb.transforms.linearize_tables.LinearizeTables`.
pub fn linearize_tables(root: &mut Element) {
    let local = root.local_name().to_ascii_lowercase();
    if TABLE_TAGS.contains(&local.as_str()) {
        root.tag = "div".into();
        for attr in TABLE_STRIP_ATTRS {
            root.remove_attr(attr);
        }
    }
    for ch in &mut root.children {
        if let Node::Element(c) = ch {
            linearize_tables(c);
        }
    }
}

/// Exact port of `calibre.ebooks.oeb.transforms.page_margin.RemoveAdobeMargins`.
pub fn remove_adobe_margins(root: &mut Element) {
    for attr in ["margin-left", "margin-right", "margin-top", "margin-bottom"] {
        root.remove_attr(attr);
    }
    for ch in &mut root.children {
        if let Node::Element(c) = ch {
            remove_adobe_margins(c);
        }
    }
}

/// Exact port of `calibre.ebooks.oeb.transforms.page_margin.RemoveFakeMargins`.
/// Operates on single-class CSS rules (`.class { ... }`) after CSS flattening.
pub fn remove_fake_margins(
    spine_docs: &[Element],
    class_rules: &mut BTreeMap<String, BTreeMap<String, String>>,
) {
    let mut levels: BTreeMap<String, Vec<Option<String>>> = BTreeMap::new();
    for doc in spine_docs {
        let Some(body) = doc.find_child("body") else {
            continue;
        };
        collect_levels(body, 0, &mut levels);
    }

    // Filter levels using Calibre's exact cutoffs (page_margin.py:163-184).
    levels.retain(|key, elems| {
        let mut parts = key.rsplitn(2, '_');
        let level: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        let tag = parts.next().unwrap_or("");
        if tag == "p" && elems.len() < 25 {
            return false;
        }
        if tag == "div" && level > 2 && elems.len() < 25 {
            return false;
        }
        !elems.is_empty()
    });

    for classes in levels.values() {
        let mut left_stats: BTreeMap<String, usize> = BTreeMap::new();
        let mut right_stats: BTreeMap<String, usize> = BTreeMap::new();
        let mut negative_indent = false;

        for cls_opt in classes {
            let (lm, rm) = if let Some(cls) = cls_opt
                && let Some(style) = class_rules.get(cls)
            {
                if style
                    .get("text-indent")
                    .is_some_and(|v| v.trim().starts_with('-'))
                {
                    negative_indent = true;
                    break;
                }
                (
                    style.get("margin-left").cloned().unwrap_or_default(),
                    style.get("margin-right").cloned().unwrap_or_default(),
                )
            } else {
                (String::new(), String::new())
            };
            *left_stats.entry(lm).or_insert(0) += 1;
            *right_stats.entry(rm).or_insert(0) += 1;
        }
        if negative_indent {
            continue;
        }
        let remove_left = dominant_margin(&left_stats);
        let remove_right = dominant_margin(&right_stats);
        if remove_left.is_some() || remove_right.is_some() {
            for cls_opt in classes {
                if let Some(cls) = cls_opt
                    && let Some(style) = class_rules.get_mut(cls)
                {
                    if let Some(mcl) = &remove_left
                        && style.get("margin-left") == Some(mcl)
                    {
                        style.remove("margin-left");
                    }
                    if let Some(mcr) = &remove_right
                        && style.get("margin-right") == Some(mcr)
                    {
                        style.remove("margin-right");
                    }
                }
            }
        }
    }
}

fn is_zero_or_auto_margin(val: &str) -> bool {
    let v = val.trim().to_ascii_lowercase();
    if v.is_empty() || v == "auto" {
        return true;
    }
    let num_part = v
        .trim_end_matches("rem")
        .trim_end_matches("em")
        .trim_end_matches("pt")
        .trim_end_matches("px")
        .trim_end_matches('%');
    num_part.parse::<f64>().is_ok_and(|n| n.abs() < 1e-9)
}

fn dominant_margin(stats: &BTreeMap<String, usize>) -> Option<String> {
    let total: usize = stats.values().sum();
    if total == 0 {
        return None;
    }
    let (val, count) = stats.iter().max_by_key(|&(_, c)| *c)?;
    if is_zero_or_auto_margin(val) {
        return None;
    }
    ((*count as f64) / (total as f64) > 0.95).then(|| val.clone())
}

fn count_descendant_paras(el: &Element) -> usize {
    let mut n = 0;
    for ch in &el.children {
        if let Node::Element(c) = ch {
            if matches!(c.local_name(), "p" | "div") {
                n += 1;
            }
            n += count_descendant_paras(c);
        }
    }
    n
}

fn collect_levels(el: &Element, depth: usize, levels: &mut BTreeMap<String, Vec<Option<String>>>) {
    for ch in &el.children {
        if let Node::Element(c) = ch {
            let next_depth = depth + 1;
            let local = c.local_name();
            if local == "p" {
                levels
                    .entry(format!("p_{next_depth}"))
                    .or_default()
                    .push(c.attr("class").map(str::to_owned));
            } else if local == "div" {
                // Calibre page_margin.py:173-179 keeps level < 3 divs only if they have >= 5 child paras.
                if next_depth >= 3 || count_descendant_paras(c) >= 5 {
                    levels
                        .entry(format!("div_{next_depth}"))
                        .or_default()
                        .push(c.attr("class").map(str::to_owned));
                }
            }
            collect_levels(c, next_depth, levels);
        }
    }
}

/// Apply `RemoveFakeMargins` directly on a flattened CSS stylesheet string.
pub fn remove_fake_margins_from_css(spine_docs: &[Element], css: &str) -> String {
    enum Entry {
        Raw(String),
        Rule(String, BTreeMap<String, String>),
    }
    let mut entries: Vec<Entry> = Vec::new();
    let mut class_rules: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();

    for (header, body) in scan_css_blocks(css) {
        if header.starts_with('@') || header.contains(':') {
            entries.push(Entry::Raw(format!("{header} {{{body}}}\n")));
            continue;
        }
        let decls = parse_declarations(&body);
        if let Some(cls) = header.strip_prefix('.')
            && !cls.contains([' ', ',', ':', '>', '+', '~', '#'])
        {
            class_rules.insert(cls.to_owned(), decls.clone());
        }
        entries.push(Entry::Rule(header, decls));
    }

    remove_fake_margins(spine_docs, &mut class_rules);

    let mut out = String::new();
    for entry in entries {
        match entry {
            Entry::Raw(raw) => out.push_str(&raw),
            Entry::Rule(sel, orig_decls) => {
                let decls = sel
                    .strip_prefix('.')
                    .and_then(|cls| class_rules.get(cls))
                    .unwrap_or(&orig_decls);
                out.push_str(&format!("{sel} {{\n"));
                for (k, v) in decls {
                    out.push_str(&format!("  {k}: {v};\n"));
                }
                out.push_str("}\n");
            }
        }
    }
    out
}

/// Sniff image format magic bytes like `calibre.utils.imghdr.what`.
pub fn sniff_image_format(data: &[u8]) -> Option<(&'static str, &'static str)> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(("png", "image/png"))
    } else if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(("jpeg", "image/jpeg"))
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some(("gif", "image/gif"))
    } else if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        Some(("webp", "image/webp"))
    } else {
        None
    }
}

/// Extracted data-URL image: `(href, media_type, bytes)`.
pub type ExtractedImage = (String, String, Vec<u8>);

/// Exact port of `calibre.ebooks.oeb.transforms.data_url.DataURL`.
pub fn extract_data_urls(
    spine_docs: &mut [(String, Element)],
    existing_hrefs: &BTreeSet<String>,
) -> Vec<ExtractedImage> {
    let mut used = existing_hrefs.clone();
    let mut added = Vec::new();
    for (doc_href, doc) in spine_docs.iter_mut() {
        let depth = doc_href.matches('/').count();
        extract_data_urls_el(doc, depth, &mut used, &mut added);
    }
    added
}

fn next_unique_href(used: &mut BTreeSet<String>, stem: &str, ext: &str) -> String {
    let base = format!("{stem}.{ext}");
    if used.insert(base.clone()) {
        return base;
    }
    let mut n = 1usize;
    loop {
        let cand = format!("{stem}_{n}.{ext}");
        if used.insert(cand.clone()) {
            return cand;
        }
        n += 1;
    }
}

fn extract_data_urls_el(
    el: &mut Element,
    depth: usize,
    used: &mut BTreeSet<String>,
    added: &mut Vec<ExtractedImage>,
) {
    if el.local_name().eq_ignore_ascii_case("img")
        && let Some(raw) = el.attr("src").map(str::to_owned)
        && let Some((header, payload)) = raw.split_once(',')
        && header.starts_with("data:image/")
        && !payload.is_empty()
    {
        let decoded = if header.contains(";base64") {
            let compact: String = payload.chars().filter(|c| !c.is_whitespace()).collect();
            base64::engine::general_purpose::STANDARD
                .decode(compact.as_bytes())
                .ok()
        } else {
            percent_encoding::percent_decode_str(payload)
                .decode_utf8()
                .ok()
                .map(|s| s.into_owned().into_bytes())
        };
        if let Some(bytes) = decoded
            && let Some((ext, mime)) = sniff_image_format(&bytes)
        {
            let href = next_unique_href(used, "data-url-image", ext);
            let rel = format!("{}{href}", "../".repeat(depth));
            el.set_attr("src", rel);
            added.push((href, mime.into(), bytes));
        }
    }
    for ch in &mut el.children {
        if let Node::Element(c) = ch {
            extract_data_urls_el(c, depth, used, added);
        }
    }
}

/// Exact port of `calibre.ebooks.oeb.transforms.jacket.RemoveFirstImage`.
/// Returns `(removed_image_href, removed_spine_href)`.
pub fn remove_first_image(
    spine_docs: &mut Vec<(String, Element)>,
    manifest_hrefs: &BTreeSet<String>,
) -> (Option<String>, Option<String>) {
    for idx in 0..spine_docs.len() {
        let (doc_href, doc) = &mut spine_docs[idx];
        if is_jacket_doc(doc) {
            continue;
        }
        let doc_dir = doc_href.rsplit_once('/').map_or("", |(d, _)| d);
        if let Some(removed_img) = remove_first_img_in(doc, doc_dir, manifest_hrefs) {
            let empty = doc.find_child("body").is_some_and(|b| {
                b.text_content().trim().is_empty() && !b.has_descendant_tag(&["img", "svg"])
            });
            let removed_spine = if empty {
                Some(spine_docs.remove(idx).0)
            } else {
                None
            };
            return (Some(removed_img), removed_spine);
        }
    }
    (None, None)
}

fn is_jacket_doc(doc: &Element) -> bool {
    doc.find_child("head").is_some_and(|h| {
        h.children.iter().any(|ch| {
            matches!(
                ch,
                Node::Element(el)
                if el.local_name().eq_ignore_ascii_case("meta")
                    && el.attr("name") == Some("calibre-content")
                    && el.attr("content") == Some("jacket")
            )
        })
    })
}

fn resolve_rel_href(dir: &str, href: &str) -> String {
    let raw = href.split(['#', '?']).next().unwrap_or(href);
    let decoded = percent_encoding::percent_decode_str(raw).decode_utf8_lossy();
    let combined = if dir.is_empty() || decoded.starts_with('/') {
        decoded.trim_start_matches('/').to_owned()
    } else {
        format!("{dir}/{decoded}")
    };
    let mut parts: Vec<&str> = Vec::new();
    for p in combined.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            seg => parts.push(seg),
        }
    }
    parts.join("/")
}

fn svg_image_href(svg: &Element) -> Option<&str> {
    for ch in &svg.children {
        if let Node::Element(c) = ch {
            if c.local_name().eq_ignore_ascii_case("image")
                && let Some(href) = c.attr("xlink:href").or_else(|| c.attr("href")).or_else(|| {
                    c.attrs
                        .iter()
                        .find(|(k, _)| k.ends_with(":href"))
                        .map(|(_, v)| v.as_str())
                })
            {
                return Some(href);
            }
            if let Some(href) = svg_image_href(c) {
                return Some(href);
            }
        }
    }
    None
}

fn remove_first_img_in(
    el: &mut Element,
    doc_dir: &str,
    manifest_hrefs: &BTreeSet<String>,
) -> Option<String> {
    let mut remove_idx = None;
    let mut removed_href = None;
    for (i, ch) in el.children.iter().enumerate() {
        if let Node::Element(c) = ch {
            let candidate = if c.local_name().eq_ignore_ascii_case("img") {
                c.attr("src")
            } else if c.local_name().eq_ignore_ascii_case("svg") {
                svg_image_href(c)
            } else {
                None
            };
            if let Some(src) = candidate {
                let full = resolve_rel_href(doc_dir, src);
                if manifest_hrefs.contains(&full) {
                    remove_idx = Some(i);
                    removed_href = Some(full);
                    break;
                }
            }
        }
    }
    if let Some(i) = remove_idx {
        el.children.remove(i);
        return removed_href;
    }
    for ch in &mut el.children {
        if let Node::Element(c) = ch
            && let Some(found) = remove_first_img_in(c, doc_dir, manifest_hrefs)
        {
            return Some(found);
        }
    }
    None
}

/// Build Calibre's metadata jacket page (`jacket.xhtml`) matching `oeb/transforms/jacket.py`.
pub fn build_jacket_doc(
    title: &str,
    authors: &[String],
    publisher: Option<&str>,
    tags: &[String],
    comments: Option<&str>,
) -> Element {
    let meta = crate::BookMetadata {
        title: title.to_owned(),
        authors: authors.to_vec(),
        publisher: publisher.map(str::to_owned),
        tags: tags.to_vec(),
        comments: comments.map(str::to_owned),
        ..Default::default()
    };
    build_jacket_doc_from_meta(&meta)
}

pub(crate) fn build_jacket_doc_from_meta(meta: &crate::BookMetadata) -> Element {
    let title = meta.title.as_str();
    let authors = &meta.authors;
    let publisher = meta.publisher.as_deref();
    let tags = &meta.tags;
    let comments = meta.comments.as_deref();
    let series = meta.series.as_deref();
    let series_index = meta.series_index;
    let rating = meta.rating;
    let pubdate = meta.pubdate.as_deref();
    let mut html = Element::new("html");
    let mut head = Element::new("head");
    let mut title_el = Element::new("title");
    title_el.children.push(Node::Text(title.to_owned()));
    let mut meta = Element::new("meta");
    meta.set_attr("name", "calibre-content");
    meta.set_attr("content", "jacket");
    let mut style = Element::new("style");
    style.set_attr("type", "text/css");
    style.children.push(Node::Text(
        "\n.cbj_banner { background: #eeeeee; color: black; border: thin solid black; margin: 1em; padding: 1em; border-radius: 8px; }\n\
         .cbj_title { font-size: 1.5em; font-weight: bold; text-align: center; margin: 0.2em 0; }\n\
         .cbj_header { font-weight: bold; }\n\
         .cbj_author, .cbj_series, .cbj_rating, .cbj_pubdata, .cbj_tags { text-align: center; margin: 0.2em 0; }\n\
         .cbj_comments { margin: 1em; }\n"
            .into(),
    ));
    head.children.push(Node::Element(title_el));
    head.children.push(Node::Element(meta));
    head.children.push(Node::Element(style));

    let mut body = Element::new("body");
    let mut banner = Element::new("div");
    banner.set_attr("class", "cbj_banner");
    let mut h1 = Element::new("h1");
    h1.set_attr("class", "cbj_title");
    h1.children.push(Node::Text(title.to_owned()));
    banner.children.push(Node::Element(h1));

    if !authors.is_empty() {
        let mut p = Element::new("p");
        p.set_attr("class", "cbj_author");
        p.children.push(Node::Text(authors.join(" & ")));
        banner.children.push(Node::Element(p));
    }
    if let Some(ser) = series.filter(|s| !s.trim().is_empty()) {
        let mut p = Element::new("p");
        p.set_attr("class", "cbj_series");
        let text = match series_index.filter(|n| n.is_finite()) {
            Some(idx) if (idx - idx.round()).abs() < 1e-6 => {
                format!("Book {} of {ser}", idx.round() as i64)
            }
            Some(idx) => format!("Book {idx} of {ser}"),
            None => ser.to_owned(),
        };
        p.children.push(Node::Text(text));
        banner.children.push(Node::Element(p));
    }
    if let Some(r) = rating.filter(|r| r.is_finite() && *r > 0.0) {
        let stars = (r / 2.0).round().clamp(0.0, 5.0) as usize;
        if stars > 0 {
            let mut p = Element::new("p");
            p.set_attr("class", "cbj_rating");
            p.children.push(Node::Text("★".repeat(stars)));
            banner.children.push(Node::Element(p));
        }
    }
    let pub_text = match (
        publisher.map(str::trim).filter(|s| !s.is_empty()),
        pubdate
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with("0101-")),
    ) {
        (Some(p), Some(d)) => Some(format!("{p} ({})", d.get(..10).unwrap_or(d))),
        (Some(p), None) => Some(p.to_owned()),
        (None, Some(d)) => Some(d.get(..10).unwrap_or(d).to_owned()),
        (None, None) => None,
    };
    if let Some(pub_line) = pub_text {
        let mut p = Element::new("p");
        p.set_attr("class", "cbj_pubdata");
        p.children.push(Node::Text(pub_line));
        banner.children.push(Node::Element(p));
    }
    if !tags.is_empty() {
        let mut p = Element::new("p");
        p.set_attr("class", "cbj_tags");
        p.children.push(Node::Text(tags.join(", ")));
        banner.children.push(Node::Element(p));
    }
    body.children.push(Node::Element(banner));

    if let Some(desc) = comments.filter(|s| !s.trim().is_empty()) {
        let mut div = Element::new("div");
        div.set_attr("class", "cbj_comments");
        if desc.contains('<') && desc.contains('>') {
            let wrapped = format!(
                "<div xmlns=\"http://www.w3.org/1999/xhtml\">{}</div>",
                ebook_rs::dom::sanitize_and_repair_xml(desc)
            );
            if let Ok(parsed) = super::dom::parse_xml(&wrapped) {
                div.children = parsed.children;
            } else {
                div.children.push(Node::Text(desc.to_owned()));
            }
        } else {
            div.children.push(Node::Text(desc.to_owned()));
        }
        body.children.push(Node::Element(div));
    }

    html.children.push(Node::Element(head));
    html.children.push(Node::Element(body));
    html
}

fn translate_python_replacement(replacement: &str) -> String {
    let mut out = String::with_capacity(replacement.len());
    let chars: Vec<char> = replacement.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '$' {
            out.push_str("$$");
            i += 1;
            continue;
        }
        if chars[i] == '\\' && i + 1 < chars.len() {
            match chars[i + 1] {
                '\\' => {
                    out.push('\\');
                    i += 2;
                    continue;
                }
                'n' => {
                    out.push('\n');
                    i += 2;
                    continue;
                }
                't' => {
                    out.push('\t');
                    i += 2;
                    continue;
                }
                'r' => {
                    out.push('\r');
                    i += 2;
                    continue;
                }
                'g' if i + 2 < chars.len() && chars[i + 2] == '<' => {
                    if let Some(end) = chars[i + 3..].iter().position(|&c| c == '>') {
                        let name: String = chars[i + 3..i + 3 + end].iter().collect();
                        if !name.is_empty() {
                            out.push_str("${");
                            out.push_str(&name);
                            out.push('}');
                            i = i + 3 + end + 1;
                            continue;
                        }
                    }
                }
                d if d.is_ascii_digit() && d != '0' => {
                    out.push_str("${");
                    out.push(d);
                    if i + 2 < chars.len() && chars[i + 2].is_ascii_digit() {
                        out.push(chars[i + 2]);
                        i += 3;
                    } else {
                        i += 2;
                    }
                    out.push('}');
                    continue;
                }
                _ => {}
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Apply Calibre-style multiline Unicode regex search-and-replace pairs.
pub fn apply_search_replace(input: &str, rules: &[(String, String)]) -> Result<String, String> {
    let mut text = input.to_owned();
    for (pattern, replacement) in rules {
        if pattern.is_empty() {
            continue;
        }
        let re = RegexBuilder::new(pattern)
            .multi_line(true)
            .unicode(true)
            .build()
            .map_err(|e| format!("Invalid search-and-replace regex {pattern:?}: {e}"))?;
        let rep = translate_python_replacement(replacement);
        text = re.replace_all(&text, rep.as_str()).into_owned();
    }
    Ok(text)
}
