//! Faithful Rust port of Calibre 9.20's OEB conversion transform pipeline.

pub mod dom;
pub mod flatcss;
pub mod transforms;

use dom::Element;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{Read, Write},
    path::Path,
};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

/// Conversion pipeline options matching Calibre 9.20's Look & Feel, Page Setup,
/// Structure Detection, and Search & Replace settings.
#[derive(Clone, Debug, PartialEq)]
pub struct PipelineOptions {
    pub base_font_size: f64,
    pub font_size_mapping: Vec<f64>,
    pub disable_font_rescaling: bool,
    pub line_height: f64,
    pub minimum_line_height: f64,
    pub margin_top: f64,
    pub margin_bottom: f64,
    pub margin_left: f64,
    pub margin_right: f64,
    pub change_justification: String,
    pub remove_paragraph_spacing: bool,
    pub remove_paragraph_spacing_indent_size: f64,
    pub insert_blank_line: bool,
    pub insert_blank_line_size: f64,
    pub filter_css: String,
    pub extra_css: String,
    pub linearize_tables: bool,
    pub unsmarten_punctuation: bool,
    pub smarten_punctuation: bool,
    pub remove_fake_margins: bool,
    pub remove_first_image: bool,
    pub insert_metadata: bool,
    pub search_replace: Vec<(String, String)>,
}

impl Default for PipelineOptions {
    fn default() -> Self {
        Self {
            base_font_size: 0.0,
            font_size_mapping: Vec::new(),
            disable_font_rescaling: false,
            line_height: 0.0,
            minimum_line_height: 120.0,
            margin_top: 5.0,
            margin_bottom: 5.0,
            margin_left: 5.0,
            margin_right: 5.0,
            change_justification: "original".into(),
            remove_paragraph_spacing: false,
            remove_paragraph_spacing_indent_size: 1.5,
            insert_blank_line: false,
            insert_blank_line_size: 0.5,
            filter_css: String::new(),
            extra_css: String::new(),
            linearize_tables: false,
            unsmarten_punctuation: false,
            smarten_punctuation: false,
            remove_fake_margins: true,
            remove_first_image: false,
            insert_metadata: false,
            search_replace: Vec::new(),
        }
    }
}

#[derive(Clone, Debug)]
struct ManifestEntry {
    id: String,
    href: String,
    media_type: String,
    extra_attrs: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
struct SpineEntry {
    idref: String,
    extra_attrs: Vec<(String, String)>,
}

fn resolve_zip_path(base_dir: &str, href: &str) -> String {
    let raw = href.split(['#', '?']).next().unwrap_or(href);
    let decoded = percent_encoding::percent_decode_str(raw).decode_utf8_lossy();
    let combined = if base_dir.is_empty() || decoded.starts_with('/') {
        decoded.trim_start_matches('/').to_owned()
    } else {
        format!("{base_dir}/{decoded}")
    };
    let mut parts: Vec<&str> = Vec::new();
    for seg in combined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

fn rel_to_dir(base_dir: &str, full_path: &str) -> String {
    if base_dir.is_empty() {
        return full_path.to_owned();
    }
    let base_parts: Vec<&str> = base_dir.split('/').filter(|s| !s.is_empty()).collect();
    let target_parts: Vec<&str> = full_path.split('/').filter(|s| !s.is_empty()).collect();
    let common = base_parts
        .iter()
        .zip(target_parts.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let ups = base_parts.len() - common;
    let mut out = String::new();
    for _ in 0..ups {
        out.push_str("../");
    }
    out.push_str(&target_parts[common..].join("/"));
    out
}

fn rebase_single_css_href(raw: &str, source_dir: &str, target_dir: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('#')
        || trimmed.starts_with("//")
        || trimmed.starts_with('/')
    {
        return raw.to_owned();
    }
    // Skip scheme URLs (data:, http:, https:, etc.).
    let before_delim = trimmed.split(['/', '?', '#']).next().unwrap_or("");
    if before_delim.contains(':') {
        return raw.to_owned();
    }
    let split_idx = trimmed.find(['?', '#']).unwrap_or(trimmed.len());
    let (path_part, suffix) = trimmed.split_at(split_idx);
    let resolved = resolve_zip_path(source_dir, path_part);
    let rebased = rel_to_dir(target_dir, &resolved);
    format!("{rebased}{suffix}")
}

fn rebase_css_urls(css: &str, source_dir: &str, target_dir: &str) -> String {
    if source_dir == target_dir {
        return css.to_owned();
    }
    let bytes = css.as_bytes();
    let mut out = String::with_capacity(css.len());
    let mut i = 0usize;
    while i < bytes.len() {
        // Preserve CSS comments verbatim.
        if bytes[i..].starts_with(b"/*") {
            if let Some(end) = css[i + 2..].find("*/") {
                out.push_str(&css[i..i + 2 + end + 2]);
                i += 2 + end + 2;
                continue;
            }
            out.push_str(&css[i..]);
            break;
        }
        // Handle @import "..." or @import '...'
        if bytes[i] == b'@'
            && css[i..].len() >= 7
            && css[i..i + 7].eq_ignore_ascii_case("@import")
            && !bytes
                .get(i + 7)
                .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'-')
        {
            let mut j = i + 7;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                let quote = bytes[j];
                let str_start = j + 1;
                let mut k = str_start;
                while k < bytes.len() {
                    if bytes[k] == b'\\' {
                        k += 2;
                        continue;
                    }
                    if bytes[k] == quote {
                        break;
                    }
                    k += 1;
                }
                if k < bytes.len() {
                    let href = &css[str_start..k];
                    let rebased = rebase_single_css_href(href, source_dir, target_dir);
                    out.push_str(&css[i..str_start]);
                    out.push_str(&rebased);
                    out.push(quote as char);
                    i = k + 1;
                    continue;
                }
            }
        }
        // Handle url(...)
        if (bytes[i] == b'u' || bytes[i] == b'U')
            && css[i..].len() >= 4
            && css[i..i + 4].eq_ignore_ascii_case("url(")
            && (i == 0
                || !(bytes[i - 1].is_ascii_alphanumeric()
                    || bytes[i - 1] == b'-'
                    || bytes[i - 1] == b'_'))
        {
            let inner_start = i + 4;
            let mut j = inner_start;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                let quote = bytes[j];
                let str_start = j + 1;
                let mut k = str_start;
                while k < bytes.len() {
                    if bytes[k] == b'\\' {
                        k += 2;
                        continue;
                    }
                    if bytes[k] == quote {
                        break;
                    }
                    k += 1;
                }
                if k < bytes.len()
                    && let Some(close_rel) = css[k + 1..].find(')')
                {
                    let href = &css[str_start..k];
                    let rebased = rebase_single_css_href(href, source_dir, target_dir);
                    out.push_str(&css[i..str_start]);
                    out.push_str(&rebased);
                    out.push_str(&css[k..=k + 1 + close_rel]);
                    i = k + 1 + close_rel + 1;
                    continue;
                }
            } else if let Some(close_rel) = css[j..].find(')') {
                let href = &css[j..j + close_rel];
                let rebased = rebase_single_css_href(href, source_dir, target_dir);
                out.push_str(&css[i..j]);
                out.push_str(&rebased);
                out.push(')');
                i = j + close_rel + 1;
                continue;
            }
        }
        let ch = css[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Run Calibre 9.20's OEB transform pipeline on an EPUB archive and write the transformed EPUB
/// atomically to `destination`.
pub fn transform_epub(
    source: &Path,
    destination: &Path,
    opts: &PipelineOptions,
) -> Result<(), String> {
    let file =
        File::open(source).map_err(|e| format!("Could not open {}: {e}", source.display()))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| format!("Invalid EPUB archive {}: {e}", source.display()))?;

    let mut entries: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).map_err(|e| e.to_string())?;
        if f.is_dir() {
            continue;
        }
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).map_err(|e| e.to_string())?;
        let name = f.name().map_err(|e| e.to_string())?.into_owned();
        entries.insert(name, buf);
    }

    let container_bytes = entries
        .get("META-INF/container.xml")
        .ok_or("EPUB missing META-INF/container.xml")?;
    let container_xml = crate::decode_xml_text(container_bytes, "META-INF/container.xml")?;
    let container_doc =
        roxmltree::Document::parse(&container_xml).map_err(|e| format!("container.xml: {e}"))?;
    let opf_path = container_doc
        .descendants()
        .find(|n| n.tag_name().name() == "rootfile")
        .and_then(|n| n.attribute("full-path"))
        .ok_or("container.xml missing rootfile full-path")?
        .to_owned();
    let opf_dir = opf_path.rsplit_once('/').map_or("", |(d, _)| d).to_owned();

    let opf_bytes = entries
        .get(&opf_path)
        .ok_or_else(|| format!("EPUB missing OPF at {opf_path}"))?;
    let opf_xml = crate::decode_xml_text(opf_bytes, &opf_path)?;
    let mut opf_dom = dom::parse_xml(&opf_xml)?;

    // Read metadata for optional jacket insertion.
    let meta = crate::read_metadata(source).unwrap_or_default();

    // Parse manifest & spine from OPF preserving all extra attributes.
    let mut manifest: Vec<ManifestEntry> = Vec::new();
    let mut spine_entries: Vec<SpineEntry> = Vec::new();
    if let Some(m_el) = opf_dom.find_child("manifest") {
        for ch in &m_el.children {
            if let dom::Node::Element(item) = ch
                && item.local_name() == "item"
                && let (Some(id), Some(href), Some(mt)) =
                    (item.attr("id"), item.attr("href"), item.attr("media-type"))
            {
                let extra_attrs = item
                    .attrs
                    .iter()
                    .filter(|(k, _)| !matches!(k.as_str(), "id" | "href" | "media-type"))
                    .cloned()
                    .collect();
                manifest.push(ManifestEntry {
                    id: id.to_owned(),
                    href: href.to_owned(),
                    media_type: mt.to_owned(),
                    extra_attrs,
                });
            }
        }
    }
    if let Some(s_el) = opf_dom.find_child("spine") {
        for ch in &s_el.children {
            if let dom::Node::Element(ir) = ch
                && ir.local_name() == "itemref"
                && let Some(idref) = ir.attr("idref")
            {
                let extra_attrs = ir
                    .attrs
                    .iter()
                    .filter(|(k, _)| k != "idref")
                    .cloned()
                    .collect();
                spine_entries.push(SpineEntry {
                    idref: idref.to_owned(),
                    extra_attrs,
                });
            }
        }
    }

    // Collect existing CSS stylesheets referenced by manifest.
    let mut linked_css = String::new();
    let mut old_css_paths: BTreeSet<String> = BTreeSet::new();
    for item in &manifest {
        if item.media_type == "text/css" {
            let full = resolve_zip_path(&opf_dir, &item.href);
            if let Some(bytes) = entries.get(&full) {
                let raw_css = String::from_utf8_lossy(bytes);
                let css_dir = full.rsplit_once('/').map_or("", |(d, _)| d);
                linked_css.push_str(&rebase_css_urls(&raw_css, css_dir, &opf_dir));
                linked_css.push('\n');
            }
            old_css_paths.insert(full);
        }
    }

    // Load spine XHTML documents (applying Search & Replace before parsing, as Calibre does).
    let mut spine_docs: Vec<(String, Element)> = Vec::new();
    let mut spine_map: BTreeMap<String, String> = BTreeMap::new(); // rel_href -> id
    for sp in &spine_entries {
        let Some(entry) = manifest.iter().find(|m| m.id == sp.idref) else {
            continue;
        };
        let full = resolve_zip_path(&opf_dir, &entry.href);
        let Some(bytes) = entries.get(&full) else {
            continue;
        };
        let mut text = crate::decode_xml_text(bytes, &full)?;
        if !opts.search_replace.is_empty() {
            text = transforms::apply_search_replace(&text, &opts.search_replace)?;
        }
        let parsed = dom::parse_xml(&text).or_else(|_| {
            let repaired = ebook_rs::dom::sanitize_and_repair_xml(&text);
            dom::parse_xml(&repaired)
        });
        if let Ok(doc) = parsed {
            spine_map.insert(entry.href.clone(), entry.id.clone());
            spine_docs.push((entry.href.clone(), doc));
        }
    }

    // 1. DataURL extraction (plumber.py:1335)
    let existing_hrefs: BTreeSet<String> = manifest.iter().map(|m| m.href.clone()).collect();
    let extracted_images = transforms::extract_data_urls(&mut spine_docs, &existing_hrefs);
    for (i, (href, mime, bytes)) in extracted_images.into_iter().enumerate() {
        let full = resolve_zip_path(&opf_dir, &href);
        entries.insert(full, bytes);
        manifest.push(ManifestEntry {
            id: format!("data_url_img_{i}"),
            href,
            media_type: mime,
            extra_attrs: Vec::new(),
        });
    }

    // 2. RemoveFirstImage (plumber.py:1347)
    if opts.remove_first_image {
        let hrefs_now: BTreeSet<String> = manifest.iter().map(|m| m.href.clone()).collect();
        let (removed_img, removed_spine) =
            transforms::remove_first_image(&mut spine_docs, &hrefs_now);
        if let Some(img_href) = removed_img {
            let full = resolve_zip_path(&opf_dir, &img_href);
            entries.remove(&full);
            let removed_img_ids: BTreeSet<String> = manifest
                .iter()
                .filter(|m| m.href == img_href || resolve_zip_path(&opf_dir, &m.href) == full)
                .map(|m| m.id.clone())
                .collect();
            manifest.retain(|m| !removed_img_ids.contains(&m.id));
            if let Some(meta_el) = opf_dom.find_child_mut("metadata") {
                meta_el.children.retain(|ch| {
                    !matches!(
                        ch,
                        dom::Node::Element(el)
                            if el.local_name() == "meta"
                                && el.attr("name") == Some("cover")
                                && el.attr("content").is_some_and(|c| removed_img_ids.contains(c))
                    )
                });
            }
        }
        if let Some(sp_href) = removed_spine {
            let full = resolve_zip_path(&opf_dir, &sp_href);
            entries.remove(&full);
            if let Some(id) = spine_map.get(&sp_href) {
                spine_entries.retain(|s| s.idref != *id);
            }
            manifest.retain(|m| m.href != sp_href);
            if let Some(guide) = opf_dom.find_child_mut("guide") {
                guide.children.retain(|ch| {
                    !matches!(
                        ch,
                        dom::Node::Element(el)
                            if el.local_name() == "reference"
                                && el.attr("href").is_some_and(|h| resolve_zip_path(&opf_dir, h) == full)
                    )
                });
            }
        }
    }

    // 3. Jacket insertion (plumber.py:1398)
    if opts.insert_metadata {
        let jacket_doc = transforms::build_jacket_doc_from_meta(&meta);
        let jacket_href = "jacket.xhtml".to_owned();
        let jacket_id = "calibre_jacket".to_owned();
        let old_jacket_ids: BTreeSet<String> = manifest
            .iter()
            .filter(|m| m.id == jacket_id || m.href == jacket_href)
            .map(|m| m.id.clone())
            .collect();
        manifest.retain(|m| !old_jacket_ids.contains(&m.id));
        spine_entries.retain(|s| !old_jacket_ids.contains(&s.idref));
        spine_docs.retain(|(h, _)| h != &jacket_href);

        // Insert jacket after a leading cover page if present, else at position 0.
        let guide_cover = opf_dom.find_child("guide").and_then(|g| {
            g.children.iter().find_map(|ch| {
                if let dom::Node::Element(el) = ch
                    && el.local_name() == "reference"
                    && el.attr("type") == Some("cover")
                {
                    el.attr("href").map(|h| resolve_zip_path(&opf_dir, h))
                } else {
                    None
                }
            })
        });
        let first_is_cover = spine_entries.first().is_some_and(|first| {
            manifest
                .iter()
                .find(|m| m.id == first.idref)
                .is_some_and(|m| {
                    let low_id = m.id.to_ascii_lowercase();
                    let low_href = m.href.to_ascii_lowercase();
                    low_id.contains("cover")
                        || low_href.contains("cover")
                        || guide_cover.as_deref()
                            == Some(resolve_zip_path(&opf_dir, &m.href).as_str())
                })
        });
        let spine_pos = usize::from(first_is_cover && !spine_entries.is_empty());
        let doc_pos = usize::from(first_is_cover && !spine_docs.is_empty());

        manifest.insert(
            0,
            ManifestEntry {
                id: jacket_id.clone(),
                href: jacket_href.clone(),
                media_type: "application/xhtml+xml".into(),
                extra_attrs: Vec::new(),
            },
        );
        spine_entries.insert(
            spine_pos,
            SpineEntry {
                idref: jacket_id,
                extra_attrs: Vec::new(),
            },
        );
        spine_docs.insert(doc_pos, (jacket_href, jacket_doc));
    }

    // 4. LinearizeTables (plumber.py:1430)
    if opts.linearize_tables {
        for (_, doc) in &mut spine_docs {
            transforms::linearize_tables(doc);
        }
    }

    // 5. UnsmartenPunctuation / SmartenPunctuation (plumber.py:1435)
    if opts.unsmarten_punctuation {
        for (_, doc) in &mut spine_docs {
            transforms::unsmarten_xhtml(doc);
        }
    } else if opts.smarten_punctuation {
        for (_, doc) in &mut spine_docs {
            transforms::smarten_xhtml(doc);
        }
    }

    // 6. CSSFlattener (plumber.py:1447)
    let mut flat_css = flatcss::flatten_spine(&mut spine_docs, &linked_css, opts);

    // 7. RemoveFakeMargins (plumber.py:1467)
    if opts.remove_fake_margins {
        let docs_only: Vec<Element> = spine_docs.iter().map(|(_, d)| d.clone()).collect();
        flat_css = transforms::remove_fake_margins_from_css(&docs_only, &flat_css);
    }

    // 8. RemoveAdobeMargins (plumber.py:1468)
    for item in &manifest {
        if matches!(
            item.media_type.as_str(),
            "application/vnd.adobe-page-template+xml"
                | "application/vnd.adobe.page-template+xml"
                | "application/adobe-page-template+xml"
                | "application/adobe.page-template+xml"
        ) {
            let full = resolve_zip_path(&opf_dir, &item.href);
            if let Some(bytes) = entries.get(&full)
                && let Ok(xml) = crate::decode_xml_text(bytes, &full)
                && let Ok(mut dom) = dom::parse_xml(&xml)
            {
                transforms::remove_adobe_margins(&mut dom);
                entries.insert(full, dom.to_xml().into_bytes());
            }
        }
    }

    // Replace old CSS items with consolidated stylesheet.css.
    for old in &old_css_paths {
        entries.remove(old);
    }
    manifest.retain(|m| m.media_type != "text/css");
    let css_full = resolve_zip_path(&opf_dir, "stylesheet.css");
    entries.insert(css_full.clone(), flat_css.into_bytes());
    let used_ids: BTreeSet<String> = manifest.iter().map(|m| m.id.clone()).collect();
    let css_id = if !used_ids.contains("css") {
        "css".to_owned()
    } else {
        (1..)
            .map(|i| format!("css{i}"))
            .find(|id| !used_ids.contains(id))
            .unwrap()
    };
    manifest.push(ManifestEntry {
        id: css_id,
        href: rel_to_dir(&opf_dir, &css_full),
        media_type: "text/css".into(),
        extra_attrs: Vec::new(),
    });

    // Write back transformed spine XHTML documents.
    let spine_full_paths: BTreeSet<String> = spine_docs
        .iter()
        .map(|(h, _)| resolve_zip_path(&opf_dir, h))
        .collect();
    for (href, doc) in &spine_docs {
        let full = resolve_zip_path(&opf_dir, href);
        entries.insert(full, doc.to_xml().into_bytes());
    }

    // Update CSS <link>s in non-spine XHTML items (such as nav.xhtml) so they don't point at deleted CSS.
    if !old_css_paths.is_empty() {
        for item in &manifest {
            if matches!(
                item.media_type.as_str(),
                "application/xhtml+xml" | "text/html"
            ) {
                let full = resolve_zip_path(&opf_dir, &item.href);
                if !spine_full_paths.contains(&full)
                    && let Some(bytes) = entries.get(&full)
                    && let Ok(xml) = crate::decode_xml_text(bytes, &full)
                    && let Ok(mut doc) = dom::parse_xml(&xml)
                {
                    let rel_css = crate::kepub::relative(&full, &css_full);
                    if rewrite_non_spine_css_links(&mut doc, &full, &old_css_paths, &rel_css) {
                        entries.insert(full, doc.to_xml().into_bytes());
                    }
                }
            }
        }
    }

    // Rebuild <manifest> and <spine> inside OPF DOM cleanly preserving OPF prefix & attributes.
    if let Some(m_el) = opf_dom.find_child_mut("manifest") {
        let item_tag = m_el
            .tag
            .rsplit_once(':')
            .map_or_else(|| "item".to_owned(), |(p, _)| format!("{p}:item"));
        m_el.children.clear();
        for item in &manifest {
            let mut el = Element::new(item_tag.clone());
            el.ns = None;
            el.set_attr("id", &item.id);
            el.set_attr("href", &item.href);
            el.set_attr("media-type", &item.media_type);
            for (k, v) in &item.extra_attrs {
                el.set_attr(k, v);
            }
            m_el.children.push(dom::Node::Element(el));
        }
    }
    if let Some(s_el) = opf_dom.find_child_mut("spine") {
        let itemref_tag = s_el
            .tag
            .rsplit_once(':')
            .map_or_else(|| "itemref".to_owned(), |(p, _)| format!("{p}:itemref"));
        s_el.children.clear();
        for sp in &spine_entries {
            let mut el = Element::new(itemref_tag.clone());
            el.ns = None;
            el.set_attr("idref", &sp.idref);
            for (k, v) in &sp.extra_attrs {
                el.set_attr(k, v);
            }
            s_el.children.push(dom::Node::Element(el));
        }
    }
    entries.insert(opf_path, opf_dom.to_xml().into_bytes());

    // Write staged EPUB atomically.
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    {
        let mut zip = ZipWriter::new(tmp.as_file_mut());
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let defl = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("mimetype", stored)
            .map_err(|e| e.to_string())?;
        zip.write_all(b"application/epub+zip")
            .map_err(|e| e.to_string())?;
        for (name, data) in entries {
            if name == "mimetype" {
                continue;
            }
            zip.start_file(name, defl).map_err(|e| e.to_string())?;
            zip.write_all(&data).map_err(|e| e.to_string())?;
        }
        zip.finish().map_err(|e| e.to_string())?;
    }
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist(destination)
        .map_err(|e| format!("Could not write {}: {}", destination.display(), e.error))?;
    Ok(())
}

fn rewrite_non_spine_css_links(
    el: &mut Element,
    doc_full: &str,
    old_css: &BTreeSet<String>,
    rel_css: &str,
) -> bool {
    let mut changed = false;
    let doc_dir = doc_full.rsplit_once('/').map_or("", |(d, _)| d);
    if el.local_name().eq_ignore_ascii_case("link")
        && el
            .attr("rel")
            .unwrap_or("stylesheet")
            .eq_ignore_ascii_case("stylesheet")
        && let Some(href) = el.attr("href")
        && old_css.contains(&resolve_zip_path(doc_dir, href))
    {
        el.set_attr("href", rel_css);
        changed = true;
    }
    for ch in &mut el.children {
        if let dom::Node::Element(c) = ch
            && rewrite_non_spine_css_links(c, doc_full, old_css, rel_css)
        {
            changed = true;
        }
    }
    changed
}
