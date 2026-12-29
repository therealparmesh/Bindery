//! Pure-Rust Unicode PDF 1.4 exporter using `cosmic-text` shaping, `lopdf` PDF
//! generation, subsetted TrueType CIDFont Type0 (`/Identity-H`) embedding, and
//! vector Type3 fallbacks for non-TrueType (CFF/OTF) or missing-glyph faces.

use cosmic_text::{
    Align, Attrs, Buffer, CacheKey, CacheKeyFlags, Command, Family, FontSystem, Metrics, Shaping,
    SubpixelBin, SwashCache, Weight, Wrap, fontdb,
};
use ebook_rs::book::{Book, ConversionOptions};
use ebook_rs::dom::{DomNode, EbookDomTree};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, StringFormat, dictionary};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

const MAX_IMAGE_DIM: u32 = 4096;
const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;

pub(crate) struct PdfExportOptions<'a> {
    pub conversion: &'a ConversionOptions,
    pub margin_left: Option<f32>,
    pub margin_right: Option<f32>,
    pub margin_top: Option<f32>,
    pub margin_bottom: Option<f32>,
    pub page_numbers: bool,
    pub header_template: Option<&'a str>,
    pub footer_template: Option<&'a str>,
}

struct PdfJpeg {
    bytes: Vec<u8>,
    w: u32,
    h: u32,
    is_gray: bool,
}

enum PdfBlock {
    BookTitle(String),
    Section(Option<String>),
    Heading(String),
    Paragraph(String),
    Table(Vec<Vec<String>>),
    Image(PdfJpeg),
    PageBreak,
}

#[derive(Clone)]
struct PlacedGlyph {
    font_id: fontdb::ID,
    font_weight: Weight,
    cache_flags: CacheKeyFlags,
    glyph_id: u16,
    font_size: f32,
    x: f32,
    y: f32,
    x_offset: f32,
    y_offset: f32,
    w: f32,
    start: usize,
    end: usize,
    text: String,
}

#[derive(Clone)]
struct ShapedLine {
    glyphs: Vec<PlacedGlyph>,
    line_height: f32,
    baseline_offset: f32,
}

enum PageItem {
    Line {
        x: f32,
        baseline_y: f32,
        glyphs: Vec<PlacedGlyph>,
    },
    Image {
        img_idx: usize,
        x: f32,
        y_bot: f32,
        draw_w: f32,
        draw_h: f32,
    },
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
}

#[derive(Default)]
struct PageLayout {
    items: Vec<PageItem>,
    section: String,
}

fn collect_toc_labels(items: &[ebook_rs::nav::NavPoint], map: &mut BTreeMap<String, String>) {
    for item in items {
        let label = item.label.trim();
        if !label.is_empty() {
            for raw in [&item.full_path, &item.href] {
                let clean = raw
                    .split('#')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .trim_start_matches('/');
                if !clean.is_empty() {
                    map.entry(clean.to_owned())
                        .or_insert_with(|| label.to_owned());
                }
            }
        }
        collect_toc_labels(&item.subitems, map);
    }
}

fn strip_template_html(tpl: &str) -> String {
    if tpl.contains('<') {
        let dom = EbookDomTree::parse(tpl);
        let mut text = String::new();
        collect_text(&dom.root_nodes, &mut text);
        collapse_ws(&text)
    } else {
        tpl.to_owned()
    }
}

fn render_pdf_template(
    tpl: &str,
    title: &str,
    author: &str,
    section: &str,
    page_num: usize,
    total_pages: usize,
) -> String {
    tpl.replace("_TITLE_", title)
        .replace("_AUTHOR_", author)
        .replace("_SECTION_", section)
        .replace("_PAGENUM_", &page_num.to_string())
        .replace("_TOTAL_PAGES_", &total_pages.to_string())
}

/// Export an `ebook_rs::Book` to a paginated PDF 1.4 document with full Unicode
/// glyph shaping, embedded subsetted fonts, `/ToUnicode` text extraction, and
/// cover + inline image support.
pub(crate) fn export_pdf_bytes(
    book: &Book,
    pdf_opts: &PdfExportOptions<'_>,
) -> Result<Vec<u8>, String> {
    let options = pdf_opts.conversion;
    let meta = book.metadata();
    let title = options
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let t = meta.title.trim();
            (!t.is_empty()).then_some(t)
        })
        .unwrap_or("Untitled");
    let author = options
        .author
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            meta.creators
                .first()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("");

    let mut blocks = Vec::new();
    blocks.push(PdfBlock::BookTitle(title.to_owned()));
    if !author.is_empty() && author != "Unknown Author" {
        blocks.push(PdfBlock::Paragraph(format!("By {author}")));
    }

    let cover_bytes = options
        .cover_image
        .as_ref()
        .map(|(b, _)| b.clone())
        .or_else(|| book.cover_image().map(|(b, _)| b));
    if let Some(raw) = cover_bytes
        && let Some(img) = image_to_pdf_jpeg(&raw)
    {
        blocks.push(PdfBlock::Image(img));
    }

    let mut toc_labels = BTreeMap::new();
    collect_toc_labels(book.toc(), &mut toc_labels);

    for (idx, sec) in book.sections().iter().enumerate() {
        if idx > 0 {
            blocks.push(PdfBlock::PageBreak);
        }
        let sec_path = sec.full_path.trim().trim_start_matches('/');
        let toc_label = toc_labels
            .get(sec_path)
            .or_else(|| {
                sec_path
                    .rsplit_once('/')
                    .and_then(|(_, b)| toc_labels.get(b))
            })
            .cloned();
        blocks.push(PdfBlock::Section(toc_label));
        let sec_dir = sec.full_path.rsplit_once('/').map_or("", |(d, _)| d);
        if !sec.raw_html.trim().is_empty() {
            let dom = EbookDomTree::parse(&sec.raw_html);
            extract_pdf_blocks(&dom.root_nodes, book, sec_dir, &mut blocks);
        } else if !sec.plain_text.trim().is_empty() {
            for para in sec
                .plain_text
                .split('\n')
                .map(str::trim)
                .filter(|p| !p.is_empty())
            {
                blocks.push(PdfBlock::Paragraph(para.to_owned()));
            }
        }
    }

    let page_w = options.pdf_page_width.max(200.0);
    let page_h = options.pdf_page_height.max(200.0);
    let base_margin = options.pdf_margin;
    let margin_left = pdf_opts
        .margin_left
        .unwrap_or(base_margin)
        .clamp(0.0, page_w * 0.35);
    let margin_right = pdf_opts
        .margin_right
        .unwrap_or(base_margin)
        .clamp(0.0, page_w * 0.35);
    let margin_top = pdf_opts
        .margin_top
        .unwrap_or(base_margin)
        .clamp(0.0, page_h * 0.35);
    let margin_bottom = pdf_opts
        .margin_bottom
        .unwrap_or(base_margin)
        .clamp(0.0, page_h * 0.35);
    let header_tpl = pdf_opts
        .header_template
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let footer_tpl = pdf_opts
        .footer_template
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let header_y = page_h - (margin_top * 0.55).max(16.0);
    let footer_y = (margin_bottom * 0.45).max(14.0);
    let top_y = if header_tpl.is_some() {
        (page_h - margin_top).min(header_y - 12.0)
    } else {
        page_h - margin_top
    };
    let bottom_y = if footer_tpl.is_some() || pdf_opts.page_numbers {
        margin_bottom.max(footer_y + 12.0).min(page_h * 0.4)
    } else {
        margin_bottom
    };
    let body_font_size = options.pdf_font_size.clamp(6.0, 28.0);
    let head_font_size = (body_font_size * 1.36).max(12.0);
    let body_line_h = body_font_size * 1.4;
    let head_line_h = head_font_size * 1.4;
    let usable_w = (page_w - margin_left - margin_right).max(60.0);

    let mut fonts = crate::cover::FONTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut images: Vec<PdfJpeg> = Vec::new();
    let mut pages: Vec<PageLayout> = Vec::new();
    let mut cur = PageLayout::default();
    let mut current_section = String::new();
    let mut spine_has_toc_section = false;
    let mut y = top_y;

    let flush_page = |pages: &mut Vec<PageLayout>, cur: &mut PageLayout, active_section: &str| {
        if !cur.items.is_empty() {
            pages.push(std::mem::take(cur));
            cur.section = active_section.to_owned();
        }
    };

    for block in blocks {
        match block {
            PdfBlock::PageBreak => {
                flush_page(&mut pages, &mut cur, &current_section);
                y = top_y;
            }
            PdfBlock::Section(label) => {
                if let Some(name) = label {
                    let is_synthetic_title = name == title && toc_labels.len() <= 1;
                    spine_has_toc_section = !is_synthetic_title;
                    current_section = name;
                    if cur.items.is_empty() || cur.section.is_empty() {
                        cur.section = current_section.clone();
                    }
                } else {
                    spine_has_toc_section = false;
                }
            }
            PdfBlock::Image(img) => {
                let max_h = (top_y - bottom_y).max(80.0);
                let scale = (usable_w / img.w.max(1) as f32)
                    .min(max_h / img.h.max(1) as f32)
                    .min(1.0);
                let draw_w = (img.w as f32) * scale;
                let draw_h = (img.h as f32) * scale;
                if y - draw_h < bottom_y && !cur.items.is_empty() {
                    flush_page(&mut pages, &mut cur, &current_section);
                    y = top_y;
                }
                let img_idx = images.len();
                images.push(img);
                let x_off = margin_left + ((usable_w - draw_w) * 0.5).max(0.0);
                let y_bot = y - draw_h;
                cur.items.push(PageItem::Image {
                    img_idx,
                    x: x_off,
                    y_bot,
                    draw_w,
                    draw_h,
                });
                y = y_bot - 10.0;
            }
            PdfBlock::BookTitle(ref text) | PdfBlock::Heading(ref text) => {
                let is_section_heading = matches!(block, PdfBlock::Heading(_));
                if y < top_y - 10.0 {
                    y -= 8.0;
                }
                let lines = shape_text(
                    &mut fonts,
                    text,
                    usable_w,
                    head_font_size,
                    head_line_h,
                    Weight::BOLD,
                );
                let total_h: f32 = lines.iter().map(|l| l.line_height).sum();
                if y - (total_h + body_line_h) < bottom_y && !cur.items.is_empty() {
                    flush_page(&mut pages, &mut cur, &current_section);
                    y = top_y;
                }
                if is_section_heading && !spine_has_toc_section {
                    current_section = text.clone();
                    if cur.items.is_empty() || cur.section.is_empty() || cur.section == title {
                        cur.section = current_section.clone();
                    }
                }
                for line in lines {
                    if y - line.line_height < bottom_y && !cur.items.is_empty() {
                        flush_page(&mut pages, &mut cur, &current_section);
                        y = top_y;
                    }
                    let baseline_y = y - line.baseline_offset;
                    cur.items.push(PageItem::Line {
                        x: margin_left,
                        baseline_y,
                        glyphs: line.glyphs,
                    });
                    y -= line.line_height;
                }
                y -= 6.0;
            }
            PdfBlock::Paragraph(text) => {
                let lines = shape_text(
                    &mut fonts,
                    &text,
                    usable_w,
                    body_font_size,
                    body_line_h,
                    Weight::NORMAL,
                );
                if lines.len() >= 2 && y - (body_line_h * 2.0) < bottom_y && !cur.items.is_empty() {
                    flush_page(&mut pages, &mut cur, &current_section);
                    y = top_y;
                }
                for line in lines {
                    if y - line.line_height < bottom_y && !cur.items.is_empty() {
                        flush_page(&mut pages, &mut cur, &current_section);
                        y = top_y;
                    }
                    let baseline_y = y - line.baseline_offset;
                    cur.items.push(PageItem::Line {
                        x: margin_left,
                        baseline_y,
                        glyphs: line.glyphs,
                    });
                    y -= line.line_height;
                }
                y -= 5.0;
            }
            PdfBlock::Table(rows) => {
                for (r_idx, row) in rows.iter().enumerate() {
                    let col_w = usable_w / row.len() as f32;
                    let cell_w = (col_w - 8.0).max(24.0);
                    let weight = if r_idx == 0 {
                        Weight::BOLD
                    } else {
                        Weight::NORMAL
                    };
                    let shaped_cells: Vec<Vec<ShapedLine>> = row
                        .iter()
                        .map(|cell| {
                            shape_text(
                                &mut fonts,
                                cell,
                                cell_w,
                                body_font_size,
                                body_line_h,
                                weight,
                            )
                        })
                        .collect();
                    let row_h = shaped_cells
                        .iter()
                        .map(|ls| ls.iter().map(|l| l.line_height).sum::<f32>())
                        .fold(body_line_h, f32::max)
                        + 6.0;
                    if y - row_h < bottom_y && !cur.items.is_empty() {
                        flush_page(&mut pages, &mut cur, &current_section);
                        y = top_y;
                    }
                    let row_bot = y - row_h;
                    cur.items.push(PageItem::Rect {
                        x: margin_left,
                        y: row_bot,
                        w: usable_w,
                        h: row_h,
                    });
                    for (c_idx, lines) in shaped_cells.into_iter().enumerate() {
                        let cx = margin_left + (c_idx as f32) * col_w + 4.0;
                        let mut cy = y - 3.0;
                        for line in lines {
                            let baseline_y = cy - line.baseline_offset;
                            cur.items.push(PageItem::Line {
                                x: cx,
                                baseline_y,
                                glyphs: line.glyphs,
                            });
                            cy -= line.line_height;
                        }
                    }
                    y = row_bot;
                }
                y -= 8.0;
            }
        }
    }
    flush_page(&mut pages, &mut cur, &current_section);

    // Stamp optional header/footer templates and/or page numbers using the same Unicode shaper.
    let total_pages = pages.len();
    if header_tpl.is_some() || footer_tpl.is_some() || pdf_opts.page_numbers {
        let plain_header_tpl = header_tpl.map(strip_template_html);
        let plain_footer_tpl = footer_tpl.map(strip_template_html);
        for (idx, page) in pages.iter_mut().enumerate() {
            let page_num = idx + 1;
            if let Some(tpl) = plain_header_tpl.as_deref() {
                let rendered =
                    render_pdf_template(tpl, title, author, &page.section, page_num, total_pages);
                let trimmed = rendered.trim();
                if !trimmed.is_empty() {
                    let header_lines =
                        shape_text(&mut fonts, trimmed, usable_w, 8.5, 11.0, Weight::NORMAL);
                    if let Some(hdr) = header_lines.into_iter().next() {
                        page.items.push(PageItem::Line {
                            x: margin_left,
                            baseline_y: header_y,
                            glyphs: hdr.glyphs,
                        });
                    }
                }
            }
            let footer_text = if let Some(tpl) = plain_footer_tpl.as_deref() {
                let rendered =
                    render_pdf_template(tpl, title, author, &page.section, page_num, total_pages);
                let trimmed = rendered.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            } else if pdf_opts.page_numbers {
                Some(format!("Page {page_num} of {total_pages}"))
            } else {
                None
            };
            if let Some(text) = footer_text {
                let footer_lines =
                    shape_text(&mut fonts, &text, usable_w, 8.5, 11.0, Weight::NORMAL);
                if let Some(ftr) = footer_lines.into_iter().next() {
                    let width: f32 = ftr.glyphs.iter().map(|g| g.x + g.w).fold(0.0, f32::max);
                    page.items.push(PageItem::Line {
                        x: (margin_left + (usable_w - width) * 0.5).max(margin_left),
                        baseline_y: footer_y,
                        glyphs: ftr.glyphs,
                    });
                }
            }
        }
    }

    build_pdf_document(&mut fonts, &pages, &images, page_w, page_h, title, author)
}

fn shape_text(
    fonts: &mut FontSystem,
    text: &str,
    max_width: f32,
    font_size: f32,
    line_height: f32,
    weight: Weight,
) -> Vec<ShapedLine> {
    let clean = crate::cover::sanitize_bidi_separators(text);
    if clean.trim().is_empty() {
        return Vec::new();
    }
    let mut buffer = Buffer::new(fonts, Metrics::new(font_size, line_height));
    buffer.set_size(Some(max_width), None);
    buffer.set_wrap(Wrap::WordOrGlyph);
    let attrs = Attrs::new().family(Family::Name("Inter")).weight(weight);
    buffer.set_text(clean.trim(), &attrs, Shaping::Advanced, Some(Align::Left));
    buffer.shape_until_scroll(fonts, false);

    let mut out = Vec::new();
    for run in buffer.layout_runs() {
        let mut glyphs = Vec::with_capacity(run.glyphs.len());
        for g in run.glyphs {
            let slice = run.text.get(g.start..g.end).unwrap_or("");
            glyphs.push(PlacedGlyph {
                font_id: g.font_id,
                font_weight: g.font_weight,
                cache_flags: g.cache_key_flags,
                glyph_id: g.glyph_id,
                font_size: g.font_size,
                x: g.x,
                y: g.y,
                x_offset: g.x_offset * g.font_size,
                y_offset: g.y_offset * g.font_size,
                w: g.w,
                start: g.start,
                end: g.end,
                text: slice.to_owned(),
            });
        }
        // Keep glyphs in visual left-to-right order (matching PDF's LTR text
        // matrix and TJ advance semantics so standard PDF readers and BiDi
        // extractors read continuous runs without per-glyph Tm splits).
        if run.rtl {
            glyphs.reverse();
        }
        // Every missing glyph maps to its whole source cluster. Keep one
        // placeholder with the full advance so extraction neither repeats
        // the text nor infers spaces from gaps between placeholders.
        glyphs.dedup_by(|next, first| {
            if first.glyph_id == 0
                && next.glyph_id == 0
                && (first.start, first.end) == (next.start, next.end)
            {
                first.w += next.w;
                true
            } else {
                false
            }
        });
        out.push(ShapedLine {
            glyphs,
            line_height: run.line_height,
            baseline_offset: (run.line_y - run.line_top).max(font_size * 0.85),
        });
    }
    out
}

// ============================================================================
// DOM & Image Extraction
// ============================================================================

fn extract_pdf_blocks(nodes: &[DomNode], book: &Book, sec_dir: &str, out: &mut Vec<PdfBlock>) {
    let mut inline_buf = String::new();
    let flush_inline = |buf: &mut String, out: &mut Vec<PdfBlock>| {
        let clean = collapse_ws(buf);
        buf.clear();
        if !clean.is_empty() {
            out.push(PdfBlock::Paragraph(clean));
        }
    };

    for node in nodes {
        match node {
            DomNode::Comment(_) => {}
            DomNode::Text(t) => {
                inline_buf.push_str(&ebook_rs::dom::decode_html_entities(t));
            }
            DomNode::Element {
                tag_name,
                attributes,
                children,
            } => {
                let tag = tag_name
                    .rsplit(':')
                    .next()
                    .unwrap_or(tag_name.as_str())
                    .to_ascii_lowercase();
                if matches!(
                    tag.as_str(),
                    "head" | "script" | "style" | "noscript" | "title"
                ) {
                    continue;
                }
                match tag.as_str() {
                    "br" => inline_buf.push(' '),
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        flush_inline(&mut inline_buf, out);
                        let mut t = String::new();
                        collect_text(children, &mut t);
                        let clean = collapse_ws(&t);
                        if !clean.is_empty() {
                            out.push(PdfBlock::Heading(clean));
                        }
                    }
                    "img" | "image" => {
                        flush_inline(&mut inline_buf, out);
                        if let Some(src) = find_image_attr(
                            attributes.iter().map(|(k, v)| (k.as_str(), v.as_str())),
                        ) && let Some(raw) = resolve_book_image(book, sec_dir, src)
                            && let Some(img) = image_to_pdf_jpeg(&raw)
                        {
                            out.push(PdfBlock::Image(img));
                        }
                    }
                    "table" => {
                        flush_inline(&mut inline_buf, out);
                        let mut rows = Vec::new();
                        collect_pdf_table_rows(children, &mut rows);
                        if !rows.is_empty() {
                            out.push(PdfBlock::Table(rows));
                        }
                    }
                    "li" => {
                        flush_inline(&mut inline_buf, out);
                        if has_block_or_image_child(children) {
                            let start_len = out.len();
                            extract_pdf_blocks(children, book, sec_dir, out);
                            if let Some(PdfBlock::Paragraph(first)) = out[start_len..]
                                .iter_mut()
                                .find(|b| matches!(b, PdfBlock::Paragraph(_)))
                                && !first.starts_with("• ")
                            {
                                first.insert_str(0, "• ");
                            }
                        } else {
                            let mut t = String::new();
                            collect_text(children, &mut t);
                            let clean = collapse_ws(&t);
                            if !clean.is_empty() {
                                out.push(PdfBlock::Paragraph(format!("• {clean}")));
                            }
                        }
                    }
                    t if matches!(
                        t,
                        "p" | "blockquote" | "pre" | "tr" | "dt" | "dd" | "figcaption"
                    ) || is_block_container_tag(t) =>
                    {
                        flush_inline(&mut inline_buf, out);
                        if has_block_or_image_child(children) {
                            extract_pdf_blocks(children, book, sec_dir, out);
                        } else {
                            let mut t = String::new();
                            collect_text(children, &mut t);
                            let clean = collapse_ws(&t);
                            if !clean.is_empty() {
                                out.push(PdfBlock::Paragraph(clean));
                            }
                        }
                    }
                    _ => {
                        if has_block_or_image_child(children) {
                            flush_inline(&mut inline_buf, out);
                            extract_pdf_blocks(children, book, sec_dir, out);
                        } else {
                            collect_text(children, &mut inline_buf);
                        }
                    }
                }
            }
        }
    }
    flush_inline(&mut inline_buf, out);
}

fn find_image_attr<'a>(
    attributes: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Option<&'a str> {
    let mut xlink_href = None;
    let mut href = None;
    for (k, v) in attributes {
        let trimmed = v.trim();
        if trimmed.is_empty() {
            continue;
        }
        if k.eq_ignore_ascii_case("src") {
            return Some(trimmed);
        } else if xlink_href.is_none() && k.eq_ignore_ascii_case("xlink:href") {
            xlink_href = Some(trimmed);
        } else if href.is_none() && k.eq_ignore_ascii_case("href") {
            href = Some(trimmed);
        }
    }
    xlink_href.or(href)
}

fn resolve_book_image(book: &Book, sec_dir: &str, raw_src: &str) -> Option<Vec<u8>> {
    let unescaped = ebook_rs::decode_html_entities(raw_src);
    let trimmed = unescaped.trim();
    if let Some(rest) = trimmed.strip_prefix("data:") {
        let (meta, payload) = rest.split_once(',')?;
        if meta.to_ascii_lowercase().contains(";base64") {
            use base64::Engine as _;
            let cleaned: String = payload.chars().filter(|c| !c.is_whitespace()).collect();
            return base64::engine::general_purpose::STANDARD
                .decode(&cleaned)
                .ok();
        }
        return None;
    }
    let normalized = ebook_rs::archive::resolve_relative_path(sec_dir, trimmed);
    let candidates = [
        normalized.clone(),
        ebook_rs::archive::resolve_relative_path("", trimmed),
        format!("OEBPS/{normalized}"),
    ];
    let archive = book.archive();
    for cand in &candidates {
        if let Ok(bytes) = archive.read_bytes(cand) {
            return Some(bytes);
        }
    }
    // Some packages use inconsistent case for image references.
    let target_lower = normalized.to_ascii_lowercase();
    for path in archive.list_files() {
        if path.to_ascii_lowercase() == target_lower
            && let Ok(bytes) = archive.read_bytes(&path)
        {
            return Some(bytes);
        }
    }
    None
}

fn image_to_pdf_jpeg(raw: &[u8]) -> Option<PdfJpeg> {
    if raw.is_empty() || raw.len() > MAX_IMAGE_BYTES {
        return None;
    }
    let img = crate::cover::decode_oriented(raw).ok()?;
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 || w > MAX_IMAGE_DIM || h > MAX_IMAGE_DIM {
        return None;
    }
    let is_gray = matches!(img, image::DynamicImage::ImageLuma8(_));
    let bytes = crate::cover::encode_jpeg(&img, 88).ok()?;
    Some(PdfJpeg {
        bytes,
        w,
        h,
        is_gray,
    })
}

fn collect_text(nodes: &[DomNode], out: &mut String) {
    let push_space = |out: &mut String| {
        if !out.is_empty() && !out.ends_with(char::is_whitespace) {
            out.push(' ');
        }
    };
    for node in nodes {
        match node {
            DomNode::Text(t) => out.push_str(&ebook_rs::dom::decode_html_entities(t)),
            DomNode::Element {
                tag_name, children, ..
            } => {
                let tag = tag_name
                    .rsplit(':')
                    .next()
                    .unwrap_or(tag_name.as_str())
                    .to_ascii_lowercase();
                if matches!(
                    tag.as_str(),
                    "script" | "style" | "head" | "title" | "noscript"
                ) {
                    continue;
                }
                if matches!(tag.as_str(), "br" | "hr") {
                    push_space(out);
                } else if is_block_container_tag(&tag)
                    || matches!(
                        tag.as_str(),
                        "p" | "li"
                            | "tr"
                            | "td"
                            | "th"
                            | "dt"
                            | "dd"
                            | "blockquote"
                            | "pre"
                            | "figcaption"
                            | "table"
                            | "thead"
                            | "tbody"
                            | "tfoot"
                            | "caption"
                            | "h1"
                            | "h2"
                            | "h3"
                            | "h4"
                            | "h5"
                            | "h6"
                    )
                {
                    push_space(out);
                    collect_text(children, out);
                    push_space(out);
                } else {
                    collect_text(children, out);
                }
            }
            DomNode::Comment(_) => {}
        }
    }
}

fn is_block_container_tag(tag: &str) -> bool {
    matches!(
        tag,
        "html"
            | "body"
            | "div"
            | "section"
            | "article"
            | "main"
            | "header"
            | "footer"
            | "aside"
            | "nav"
            | "figure"
            | "ul"
            | "ol"
            | "dl"
            | "svg"
            | "hr"
    )
}

fn has_block_or_image_child(nodes: &[DomNode]) -> bool {
    nodes.iter().any(|n| match n {
        DomNode::Element {
            tag_name, children, ..
        } => {
            let tag = tag_name
                .rsplit(':')
                .next()
                .unwrap_or(tag_name.as_str())
                .to_ascii_lowercase();
            is_block_container_tag(&tag)
                || matches!(
                    tag.as_str(),
                    "p" | "figcaption"
                        | "blockquote"
                        | "pre"
                        | "li"
                        | "dt"
                        | "dd"
                        | "table"
                        | "tr"
                        | "h1"
                        | "h2"
                        | "h3"
                        | "h4"
                        | "h5"
                        | "h6"
                        | "img"
                        | "image"
                )
                || has_block_or_image_child(children)
        }
        _ => false,
    })
}

fn collect_pdf_table_rows(nodes: &[DomNode], rows: &mut Vec<Vec<String>>) {
    for node in nodes {
        let DomNode::Element {
            tag_name, children, ..
        } = node
        else {
            continue;
        };
        let tag = tag_name.to_ascii_lowercase();
        if tag == "tr" {
            let mut row = Vec::new();
            for cell in children {
                if let DomNode::Element {
                    tag_name: ct,
                    children: cc,
                    ..
                } = cell
                    && matches!(ct.to_ascii_lowercase().as_str(), "td" | "th")
                {
                    let mut t = String::new();
                    collect_text(cc, &mut t);
                    row.push(collapse_ws(&t));
                }
            }
            if !row.is_empty() {
                rows.push(row);
            }
        } else {
            collect_pdf_table_rows(children, rows);
        }
    }
}

fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_ws = true;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

// ============================================================================
// Font Embedding (Subsetted TrueType Type0 + Vector Type3 Fallback)
// ============================================================================

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Type3GlyphKey {
    font_id: fontdb::ID,
    glyph_id: u16,
    weight: u16,
    flags: u32,
    fallback_text: String,
}

impl Type3GlyphKey {
    fn from_glyph(g: &PlacedGlyph) -> Self {
        Self {
            font_id: g.font_id,
            glyph_id: g.glyph_id,
            weight: g.font_weight.0,
            flags: g.cache_flags.bits(),
            fallback_text: if g.glyph_id == 0 {
                g.text.clone()
            } else {
                String::new()
            },
        }
    }
}

fn next_cluster_end(glyphs: &[PlacedGlyph], start_idx: usize) -> usize {
    let cluster_start = glyphs[start_idx].start;
    let cluster_end = glyphs[start_idx].end;
    let mut end_idx = start_idx + 1;
    while end_idx < glyphs.len()
        && glyphs[end_idx].start == cluster_start
        && glyphs[end_idx].end == cluster_end
    {
        end_idx += 1;
    }
    end_idx
}

enum ResolvedGlyph {
    Type0 {
        res_name: String,
        gid: u16,
        pdf_w_1000: i32,
        needs_actual_text: bool,
    },
    Type3 {
        res_name: String,
        code: u8,
        pdf_w_1000: i32,
        needs_actual_text: bool,
    },
}

struct TrueTypeUsage {
    res_name: String,
    used_gids: BTreeSet<u16>,
    to_unicode: BTreeMap<u16, String>,
    conflicting_gids: BTreeSet<u16>,
    pdf_widths: BTreeMap<u16, i32>,
    subset_data: TrueTypeFace,
}

struct Type3Entry {
    key: Type3GlyphKey,
    text: String,
    advance_1000: i32,
}

fn build_pdf_document(
    fonts: &mut FontSystem,
    pages: &[PageLayout],
    images: &[PdfJpeg],
    page_w: f32,
    page_h: f32,
    title: &str,
    author: &str,
) -> Result<Vec<u8>, String> {
    // Pass 1: Classify every used font_id as TrueType (glyf+loca) vs Type3 fallback,
    // and collect used glyphs + Unicode mappings.
    let mut tt_faces: BTreeMap<fontdb::ID, TrueTypeUsage> = BTreeMap::new();
    let mut is_tt_cache: BTreeMap<fontdb::ID, bool> = BTreeMap::new();
    let mut type3_index: BTreeMap<Type3GlyphKey, usize> = BTreeMap::new();
    let mut type3_entries: Vec<Type3Entry> = Vec::new();

    for page in pages {
        for item in &page.items {
            let PageItem::Line { glyphs, .. } = item else {
                continue;
            };
            let mut idx = 0usize;
            while idx < glyphs.len() {
                let end_idx = next_cluster_end(glyphs, idx);
                let cluster_len = end_idx - idx;
                for g in &glyphs[idx..end_idx] {
                    let can_use_tt = if g.glyph_id == 0 {
                        false
                    } else {
                        *is_tt_cache.entry(g.font_id).or_insert_with(|| {
                            fonts
                                .db()
                                .with_face_data(g.font_id, |data, face_index| {
                                    TrueTypeFace::parse(data, face_index).ok()
                                })
                                .flatten()
                                .map(|face| {
                                    let res_name = format!("FT{}", tt_faces.len() + 1);
                                    tt_faces.insert(
                                        g.font_id,
                                        TrueTypeUsage {
                                            res_name,
                                            used_gids: BTreeSet::new(),
                                            to_unicode: BTreeMap::new(),
                                            conflicting_gids: BTreeSet::new(),
                                            pdf_widths: BTreeMap::new(),
                                            subset_data: face,
                                        },
                                    );
                                })
                                .is_some()
                        })
                    };
                    if can_use_tt {
                        let usage = tt_faces.get_mut(&g.font_id).unwrap();
                        usage.used_gids.insert(g.glyph_id);
                        if cluster_len == 1 && !g.text.is_empty() {
                            match usage.to_unicode.get(&g.glyph_id) {
                                None => {
                                    usage.to_unicode.insert(g.glyph_id, g.text.clone());
                                }
                                Some(prev) if prev != &g.text => {
                                    usage.conflicting_gids.insert(g.glyph_id);
                                }
                                _ => {}
                            }
                        }
                    } else {
                        let key = Type3GlyphKey::from_glyph(g);
                        let adv = if g.font_size > 0.0 {
                            ((g.w / g.font_size) * 1000.0).round() as i32
                        } else {
                            500
                        };
                        if let Some(&slot) = type3_index.get(&key) {
                            if cluster_len == 1
                                && !g.text.is_empty()
                                && type3_entries[slot].text.is_empty()
                            {
                                type3_entries[slot].text = g.text.clone();
                            }
                        } else {
                            let slot = type3_entries.len();
                            type3_index.insert(key.clone(), slot);
                            type3_entries.push(Type3Entry {
                                key,
                                text: if cluster_len == 1 {
                                    g.text.clone()
                                } else {
                                    String::new()
                                },
                                advance_1000: adv.clamp(0, 4000),
                            });
                        }
                    }
                }
                idx = end_idx;
            }
        }
    }

    // Pass 1b: Populate `/ToUnicode` fallback mappings for glyphs that only appear
    // inside multi-glyph clusters (Indic conjuncts/matras, Arabic harakat, Hebrew niqqud,
    // combining diacritics) so readers that ignore `/ActualText` (Apple PDFKit, ebook-rs,
    // lopdf) still extract full text cleanly while `/ActualText` stays intact.
    populate_cluster_to_unicode(
        fonts,
        pages,
        &mut tt_faces,
        &type3_index,
        &mut type3_entries,
    );

    let mut doc = Document::with_version("1.4");
    let mut font_resources: BTreeMap<String, ObjectId> = BTreeMap::new();

    // Embed TrueType CIDFont Type0 fonts.
    for (font_idx, usage) in tt_faces.values_mut().enumerate() {
        let font_id_obj = embed_truetype_font(&mut doc, usage, font_idx)?;
        font_resources.insert(usage.res_name.clone(), font_id_obj);
    }

    // Embed Type3 vector fallback fonts (chunked into groups of 255 codes).
    let mut swash_cache = SwashCache::new();
    for (chunk_idx, chunk) in type3_entries.chunks(255).enumerate() {
        let res_name = format!("FV{}", chunk_idx + 1);
        let font_obj_id = embed_type3_font(&mut doc, fonts, &mut swash_cache, chunk);
        font_resources.insert(res_name, font_obj_id);
    }

    // Embed JPEG Image XObjects.
    let mut img_resources: Vec<(String, ObjectId)> = Vec::with_capacity(images.len());
    for (i, img) in images.iter().enumerate() {
        let name = format!("Im{}", i + 1);
        let color_space = if img.is_gray {
            "DeviceGray"
        } else {
            "DeviceRGB"
        };
        let stream = Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => i64::from(img.w),
                "Height" => i64::from(img.h),
                "ColorSpace" => color_space,
                "BitsPerComponent" => 8,
                "Filter" => "DCTDecode",
            },
            img.bytes.clone(),
        );
        let obj_id = doc.add_object(stream);
        img_resources.push((name, obj_id));
    }

    // Build shared Resources dictionary.
    let mut font_dict = Dictionary::new();
    for (name, id) in &font_resources {
        font_dict.set(name.as_bytes(), Object::Reference(*id));
    }
    let mut xobj_dict = Dictionary::new();
    for (name, id) in &img_resources {
        xobj_dict.set(name.as_bytes(), Object::Reference(*id));
    }
    let mut resources = dictionary! {
        "Font" => font_dict,
    };
    if !img_resources.is_empty() {
        resources.set("XObject", xobj_dict);
    }
    let resources_id = doc.add_object(resources);

    let pages_id = doc.new_object_id();
    let mut page_ids: Vec<Object> = Vec::with_capacity(pages.len());

    let resolve_glyph = |g: &PlacedGlyph, cluster_len: usize| -> ResolvedGlyph {
        if g.glyph_id != 0
            && let Some(usage) = tt_faces.get(&g.font_id)
        {
            let needs_actual_text = cluster_len > 1 || usage.conflicting_gids.contains(&g.glyph_id);
            return ResolvedGlyph::Type0 {
                res_name: usage.res_name.clone(),
                gid: g.glyph_id,
                pdf_w_1000: usage.pdf_widths.get(&g.glyph_id).copied().unwrap_or(1000),
                needs_actual_text,
            };
        }
        let key = Type3GlyphKey::from_glyph(g);
        let slot = type3_index.get(&key).copied().unwrap_or(0);
        let chunk_idx = slot / 255;
        let code = (slot % 255) as u8 + 1;
        let pdf_w_1000 = type3_entries.get(slot).map_or(500, |e| e.advance_1000);
        let needs_actual_text = cluster_len > 1
            || type3_entries
                .get(slot)
                .is_some_and(|e| !g.text.is_empty() && e.text != g.text);
        ResolvedGlyph::Type3 {
            res_name: format!("FV{}", chunk_idx + 1),
            code,
            pdf_w_1000,
            needs_actual_text,
        }
    };

    for page in pages {
        let mut content = String::new();
        for item in &page.items {
            match item {
                PageItem::Rect { x, y, w, h } => {
                    let _ = writeln!(
                        content,
                        "0.75 w 0.75 0.75 0.75 RG {x:.2} {y:.2} {w:.2} {h:.2} re S 0 0 0 RG"
                    );
                }
                PageItem::Image {
                    img_idx,
                    x,
                    y_bot,
                    draw_w,
                    draw_h,
                } => {
                    if let Some((name, _)) = img_resources.get(*img_idx) {
                        let _ = writeln!(
                            content,
                            "q {draw_w:.2} 0 0 {draw_h:.2} {x:.2} {y_bot:.2} cm /{name} Do Q"
                        );
                    }
                }
                PageItem::Line {
                    x,
                    baseline_y,
                    glyphs,
                } => {
                    if glyphs.is_empty() {
                        continue;
                    }
                    content.push_str("BT\n");
                    let mut tj = TjWriter::default();
                    let mut idx = 0usize;
                    while idx < glyphs.len() {
                        let end_idx = next_cluster_end(glyphs, idx);
                        let cluster_len = end_idx - idx;
                        let cluster_text = &glyphs[idx].text;
                        let resolved: Vec<ResolvedGlyph> = glyphs[idx..end_idx]
                            .iter()
                            .map(|g| resolve_glyph(g, cluster_len))
                            .collect();
                        let wrap_actual_text = !cluster_text.is_empty()
                            && resolved.iter().any(|r| match r {
                                ResolvedGlyph::Type0 {
                                    needs_actual_text, ..
                                }
                                | ResolvedGlyph::Type3 {
                                    needs_actual_text, ..
                                } => *needs_actual_text,
                            });
                        if wrap_actual_text {
                            tj.flush(&mut content);
                            let hex = utf16be_bom_hex(cluster_text);
                            let _ = writeln!(content, "/Span << /ActualText <{hex}> >> BDC");
                        }
                        for (g, r) in glyphs[idx..end_idx].iter().zip(&resolved) {
                            let gx = x + g.x + g.x_offset;
                            let gy = baseline_y + g.y + g.y_offset;
                            let (res_name, hex_code, pdf_w_1000) = match r {
                                ResolvedGlyph::Type0 {
                                    res_name,
                                    gid,
                                    pdf_w_1000,
                                    ..
                                } => (res_name.as_str(), format!("{gid:04X}"), *pdf_w_1000),
                                ResolvedGlyph::Type3 {
                                    res_name,
                                    code,
                                    pdf_w_1000,
                                    ..
                                } => (res_name.as_str(), format!("{code:02X}"), *pdf_w_1000),
                            };
                            tj.push(
                                &mut content,
                                res_name,
                                g.font_size,
                                (gx, gy),
                                &hex_code,
                                pdf_w_1000,
                            );
                        }
                        if wrap_actual_text {
                            tj.flush(&mut content);
                            content.push_str("EMC\n");
                        }
                        idx = end_idx;
                    }
                    tj.flush(&mut content);
                    content.push_str("ET\n");
                }
            }
        }
        let mut content_stream = Stream::new(dictionary! {}, content.into_bytes());
        let _ = content_stream.compress();
        let content_id = doc.add_object(content_stream);
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), page_w.into(), page_h.into()],
            "Resources" => resources_id,
            "Contents" => content_id,
        });
        page_ids.push(Object::Reference(page_id));
    }

    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => page_ids,
            "Count" => pages.len() as i64,
        }),
    );

    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    let info_id = doc.add_object(dictionary! {
        "Title" => lopdf::text_string(title),
        "Author" => lopdf::text_string(author),
        "Creator" => Object::String(b"Bindery".to_vec(), StringFormat::Literal),
    });
    doc.trailer.set("Root", catalog_id);
    doc.trailer.set("Info", info_id);

    let mut out = Vec::new();
    doc.save_to(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

#[derive(Default)]
struct TjWriter {
    active_font: String,
    active_size: f32,
    run_open: bool,
    run_font: String,
    run_size: f32,
    run_y: f32,
    cursor_x: f32,
    in_hex: bool,
    buf: String,
}

impl TjWriter {
    fn push(
        &mut self,
        content: &mut String,
        res_name: &str,
        font_size: f32,
        pos: (f32, f32),
        hex_code: &str,
        pdf_w_1000: i32,
    ) {
        let (gx, gy) = pos;
        let delta_units = if self.run_open && font_size > 0.0 {
            ((self.cursor_x - gx) / font_size * 1000.0).round() as i32
        } else {
            0
        };
        let can_continue = self.run_open
            && self.run_font == res_name
            && (self.run_size - font_size).abs() <= 0.01
            && (self.run_y - gy).abs() <= 0.05
            && delta_units.abs() <= 2000;
        if !can_continue {
            self.flush(content);
            if self.active_font != res_name || (self.active_size - font_size).abs() > 0.01 {
                let _ = writeln!(content, "/{res_name} {font_size:.2} Tf");
                self.active_font.clear();
                self.active_font.push_str(res_name);
                self.active_size = font_size;
            }
            let _ = write!(content, "1 0 0 1 {gx:.2} {gy:.2} Tm [");
            self.run_open = true;
            self.run_font.clear();
            self.run_font.push_str(res_name);
            self.run_size = font_size;
            self.run_y = gy;
            self.cursor_x = gx;
            self.in_hex = false;
            self.buf.clear();
        } else if delta_units != 0 {
            if self.in_hex {
                self.buf.push('>');
                self.in_hex = false;
            }
            let _ = write!(self.buf, " {delta_units} ");
            self.cursor_x -= (delta_units as f32) * font_size / 1000.0;
        }
        if !self.in_hex {
            self.buf.push('<');
            self.in_hex = true;
        }
        self.buf.push_str(hex_code);
        self.cursor_x += (pdf_w_1000 as f32) * font_size / 1000.0;
    }

    fn flush(&mut self, content: &mut String) {
        if !self.run_open {
            return;
        }
        if self.in_hex {
            self.buf.push('>');
            self.in_hex = false;
        }
        content.push_str(&self.buf);
        content.push_str("] TJ\n");
        self.buf.clear();
        self.run_open = false;
    }
}

fn embed_truetype_font(
    doc: &mut Document,
    usage: &mut TrueTypeUsage,
    font_idx: usize,
) -> Result<ObjectId, String> {
    let face = &usage.subset_data;
    let subset = face.subset(&usage.used_gids)?;
    let font_len = subset.len() as i64;
    let mut font_stream = Stream::new(dictionary! { "Length1" => font_len }, subset);
    let _ = font_stream.compress();
    let font_file_id = doc.add_object(font_stream);

    let upm = f64::from(face.units_per_em.max(1));
    let scale = |v: i16| -> i64 { (f64::from(v) * 1000.0 / upm).round() as i64 };
    let scale_u16 = |v: u16| -> i64 { (f64::from(v) * 1000.0 / upm).round() as i64 };

    let tag = subset_tag(font_idx);
    let base_name = format!("{tag}+Font{font_idx}");

    let descriptor_id = doc.add_object(dictionary! {
        "Type" => "FontDescriptor",
        "FontName" => Object::Name(base_name.as_bytes().to_vec()),
        "Flags" => 4,
        "FontBBox" => vec![
            scale(face.x_min).into(),
            scale(face.y_min).into(),
            scale(face.x_max).into(),
            scale(face.y_max).into(),
        ],
        "ItalicAngle" => 0,
        "Ascent" => scale(face.ascent),
        "Descent" => scale(face.descent),
        "CapHeight" => scale(face.ascent),
        "StemV" => 80,
        "FontFile2" => font_file_id,
    });

    let mut widths: Vec<Object> = Vec::with_capacity(usage.used_gids.len() * 2);
    for &gid in &usage.used_gids {
        let adv = face.advance_width(gid);
        let scaled = scale_u16(adv);
        usage.pdf_widths.insert(gid, scaled as i32);
        widths.push(i64::from(gid).into());
        widths.push(Object::Array(vec![scaled.into()]));
    }

    let cid_font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "CIDFontType2",
        "BaseFont" => Object::Name(base_name.as_bytes().to_vec()),
        "CIDSystemInfo" => dictionary! {
            "Registry" => Object::String(b"Adobe".to_vec(), StringFormat::Literal),
            "Ordering" => Object::String(b"Identity".to_vec(), StringFormat::Literal),
            "Supplement" => 0,
        },
        "FontDescriptor" => descriptor_id,
        "DW" => 1000,
        "W" => widths,
        "CIDToGIDMap" => "Identity",
    });

    let cmap_entries: Vec<(String, String)> = usage
        .to_unicode
        .iter()
        .map(|(gid, text)| (format!("{gid:04X}"), utf16be_hex(text)))
        .collect();
    let mut cmap_stream = Stream::new(dictionary! {}, build_to_unicode_cmap(&cmap_entries, true));
    let _ = cmap_stream.compress();
    let cmap_id = doc.add_object(cmap_stream);

    Ok(doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type0",
        "BaseFont" => Object::Name(base_name.as_bytes().to_vec()),
        "Encoding" => "Identity-H",
        "DescendantFonts" => vec![Object::Reference(cid_font_id)],
        "ToUnicode" => cmap_id,
    }))
}

fn embed_type3_font(
    doc: &mut Document,
    fonts: &mut FontSystem,
    swash_cache: &mut SwashCache,
    entries: &[Type3Entry],
) -> ObjectId {
    let mut char_procs = Dictionary::new();
    let mut differences: Vec<Object> = vec![1.into()];
    let mut widths: Vec<Object> = Vec::with_capacity(entries.len());
    let mut cmap_entries: Vec<(String, String)> = Vec::new();

    for (i, entry) in entries.iter().enumerate() {
        let code = (i + 1) as u8;
        let glyph_name = format!("g{code}");
        differences.push(Object::Name(glyph_name.as_bytes().to_vec()));
        widths.push(i64::from(entry.advance_1000).into());

        let mut proc_stream = format!("{} 0 d0\n", entry.advance_1000);
        if entry.key.glyph_id != 0 {
            let ck = CacheKey {
                font_id: entry.key.font_id,
                glyph_id: entry.key.glyph_id,
                font_size_bits: 1000.0f32.to_bits(),
                x_bin: SubpixelBin::Zero,
                y_bin: SubpixelBin::Zero,
                font_weight: Weight(entry.key.weight),
                flags: CacheKeyFlags::from_bits_truncate(entry.key.flags)
                    | CacheKeyFlags::DISABLE_HINTING,
            };
            if let Some(cmds) = swash_cache.get_outline_commands(fonts, ck) {
                write_outline_pdf_ops(cmds, &mut proc_stream);
            }
        }
        let mut s = Stream::new(dictionary! {}, proc_stream.into_bytes());
        let _ = s.compress();
        let proc_id = doc.add_object(s);
        char_procs.set(glyph_name.as_bytes(), Object::Reference(proc_id));

        let text = if !entry.text.is_empty() {
            &entry.text
        } else {
            &entry.key.fallback_text
        };
        if !text.is_empty() {
            cmap_entries.push((format!("{code:02X}"), utf16be_hex(text)));
        }
    }

    let mut cmap_stream = Stream::new(dictionary! {}, build_to_unicode_cmap(&cmap_entries, false));
    let _ = cmap_stream.compress();
    let cmap_id = doc.add_object(cmap_stream);

    doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type3",
        "FontBBox" => vec![(-200).into(), (-400).into(), 1400.into(), 1200.into()],
        "FontMatrix" => vec![0.001.into(), 0.into(), 0.into(), 0.001.into(), 0.into(), 0.into()],
        "CharProcs" => char_procs,
        "Encoding" => dictionary! {
            "Type" => "Encoding",
            "Differences" => differences,
        },
        "FirstChar" => 1,
        "LastChar" => entries.len() as i64,
        "Widths" => widths,
        "ToUnicode" => cmap_id,
    })
}

fn write_outline_pdf_ops(cmds: &[Command], out: &mut String) {
    let mut cur = (0.0f32, 0.0f32);
    let mut has_ops = false;
    for cmd in cmds {
        match *cmd {
            Command::MoveTo(p) => {
                let _ = writeln!(out, "{:.1} {:.1} m", p.x, p.y);
                cur = (p.x, p.y);
                has_ops = true;
            }
            Command::LineTo(p) => {
                let _ = writeln!(out, "{:.1} {:.1} l", p.x, p.y);
                cur = (p.x, p.y);
                has_ops = true;
            }
            Command::QuadTo(q, p) => {
                let c1x = cur.0 + (2.0 / 3.0) * (q.x - cur.0);
                let c1y = cur.1 + (2.0 / 3.0) * (q.y - cur.1);
                let c2x = p.x + (2.0 / 3.0) * (q.x - p.x);
                let c2y = p.y + (2.0 / 3.0) * (q.y - p.y);
                let _ = writeln!(
                    out,
                    "{c1x:.1} {c1y:.1} {c2x:.1} {c2y:.1} {:.1} {:.1} c",
                    p.x, p.y
                );
                cur = (p.x, p.y);
                has_ops = true;
            }
            Command::CurveTo(c1, c2, p) => {
                let _ = writeln!(
                    out,
                    "{:.1} {:.1} {:.1} {:.1} {:.1} {:.1} c",
                    c1.x, c1.y, c2.x, c2.y, p.x, p.y
                );
                cur = (p.x, p.y);
                has_ops = true;
            }
            Command::Close => {
                out.push_str("h\n");
            }
        }
    }
    if has_ops {
        out.push_str("f\n");
    }
}

fn subset_tag(idx: usize) -> String {
    let mut n = idx;
    let mut chars = [b'A'; 6];
    for c in chars.iter_mut().rev() {
        *c = b'A' + (n % 26) as u8;
        n /= 26;
    }
    String::from_utf8_lossy(&chars).into_owned()
}

fn utf16be_hex(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 4);
    for unit in s.encode_utf16() {
        let _ = write!(out, "{unit:04X}");
    }
    out
}

fn utf16be_bom_hex(s: &str) -> String {
    let mut out = String::with_capacity(4 + s.len() * 4);
    out.push_str("FEFF");
    for unit in s.encode_utf16() {
        let _ = write!(out, "{unit:04X}");
    }
    out
}

fn is_pua_or_presentation(ch: char) -> bool {
    let cp = u32::from(ch);
    (0xE000..=0xF8FF).contains(&cp)
        || (0xFB50..=0xFDFF).contains(&cp)
        || (0xFE70..=0xFEFF).contains(&cp)
        || cp >= 0xF0000
}

fn parse_reverse_cmap(
    data: &[u8],
    face_index: u32,
    wanted_gids: &BTreeSet<u16>,
) -> BTreeMap<u16, Vec<char>> {
    let mut rev: BTreeMap<u16, Vec<char>> = BTreeMap::new();
    if wanted_gids.is_empty() {
        return rev;
    }
    let sfnt_off = if data.get(..4) == Some(b"ttcf") {
        let Some(num_fonts) = be_u32(data, 8) else {
            return rev;
        };
        if face_index >= num_fonts {
            return rev;
        }
        let Some(off) = be_u32(data, 12 + (face_index as usize) * 4) else {
            return rev;
        };
        off as usize
    } else {
        0
    };
    let Some(sfnt_tag) = data.get(sfnt_off..sfnt_off + 4) else {
        return rev;
    };
    if sfnt_tag != [0, 1, 0, 0] && sfnt_tag != b"true" && sfnt_tag != b"OTTO" {
        return rev;
    }
    let Some(num_tables) = be_u16(data, sfnt_off + 4).map(usize::from) else {
        return rev;
    };
    let mut cmap_slice: Option<&[u8]> = None;
    for i in 0..num_tables {
        let rec = sfnt_off + 12 + i * 16;
        if data.get(rec..rec + 4) == Some(b"cmap") {
            let (Some(off), Some(len)) = (be_u32(data, rec + 8), be_u32(data, rec + 12)) else {
                return rev;
            };
            let off = off as usize;
            let Some(end) = off.checked_add(len as usize) else {
                return rev;
            };
            cmap_slice = data.get(off..end);
            break;
        }
    }
    let Some(cmap) = cmap_slice else {
        return rev;
    };
    let Some(num_subtables) = be_u16(cmap, 2).map(usize::from) else {
        return rev;
    };
    let mut best_f12: Option<&[u8]> = None;
    let mut best_f4: Option<&[u8]> = None;
    let mut best_f6: Option<&[u8]> = None;
    let mut best_f0: Option<&[u8]> = None;
    for i in 0..num_subtables {
        let rec = 4 + i * 8;
        let (Some(platform), Some(encoding), Some(sub_off)) = (
            be_u16(cmap, rec),
            be_u16(cmap, rec + 2),
            be_u32(cmap, rec + 4),
        ) else {
            break;
        };
        let is_unicode = platform == 0 || (platform == 3 && matches!(encoding, 1 | 10));
        if !is_unicode {
            continue;
        }
        let Some(sub) = cmap.get(sub_off as usize..) else {
            continue;
        };
        let Some(fmt) = be_u16(sub, 0) else {
            continue;
        };
        match fmt {
            12 if best_f12.is_none() => best_f12 = Some(sub),
            4 if best_f4.is_none() => best_f4 = Some(sub),
            6 if best_f6.is_none() => best_f6 = Some(sub),
            0 if best_f0.is_none() => best_f0 = Some(sub),
            _ => {}
        }
    }
    if let Some(sub) = best_f12 {
        let Some(num_groups) = be_u32(sub, 12).map(|n| n as usize) else {
            return rev;
        };
        let max_groups = sub.len().saturating_sub(16) / 12;
        for g in 0..num_groups.min(max_groups) {
            let off = 16 + g * 12;
            let (Some(start_cp), Some(end_cp), Some(start_gid)) =
                (be_u32(sub, off), be_u32(sub, off + 4), be_u32(sub, off + 8))
            else {
                break;
            };
            if start_cp > end_cp || start_gid > u32::from(u16::MAX) {
                continue;
            }
            let span = end_cp - start_cp;
            let hi_gid = start_gid.saturating_add(span).min(u32::from(u16::MAX)) as u16;
            let lo_gid = start_gid as u16;
            for &gid in wanted_gids.range(lo_gid..=hi_gid) {
                let cp = start_cp + (u32::from(gid) - start_gid);
                if let Some(ch) = char::from_u32(cp) {
                    rev.entry(gid).or_default().push(ch);
                }
            }
        }
    } else if let Some(sub) = best_f4 {
        let Some(seg_count_x2) = be_u16(sub, 6).map(usize::from) else {
            return rev;
        };
        let seg_count = seg_count_x2 / 2;
        let end_off = 14usize;
        let start_off = end_off + seg_count_x2 + 2;
        let delta_off = start_off + seg_count_x2;
        let range_off = delta_off + seg_count_x2;
        for s in 0..seg_count {
            let (Some(end_c), Some(start_c), Some(delta), Some(ro)) = (
                be_u16(sub, end_off + s * 2),
                be_u16(sub, start_off + s * 2),
                be_u16(sub, delta_off + s * 2),
                be_u16(sub, range_off + s * 2),
            ) else {
                break;
            };
            if start_c == 0xFFFF && end_c == 0xFFFF {
                break;
            }
            if start_c > end_c {
                continue;
            }
            if ro == 0 {
                for &gid in wanted_gids {
                    let c = gid.wrapping_sub(delta);
                    if (start_c..=end_c).contains(&c)
                        && let Some(ch) = char::from_u32(u32::from(c))
                    {
                        rev.entry(gid).or_default().push(ch);
                    }
                }
            } else {
                let ro_pos = range_off + s * 2;
                for c in start_c..=end_c {
                    let glyph_idx_pos = ro_pos + usize::from(ro) + usize::from(c - start_c) * 2;
                    let Some(raw_gid) = be_u16(sub, glyph_idx_pos) else {
                        break;
                    };
                    if raw_gid != 0 {
                        let gid = raw_gid.wrapping_add(delta);
                        if wanted_gids.contains(&gid)
                            && let Some(ch) = char::from_u32(u32::from(c))
                        {
                            rev.entry(gid).or_default().push(ch);
                        }
                    }
                }
            }
        }
    } else if let Some(sub) = best_f6 {
        if let (Some(first_code), Some(entry_count)) = (be_u16(sub, 6), be_u16(sub, 8)) {
            for idx in 0..usize::from(entry_count) {
                let Some(gid) = be_u16(sub, 10 + idx * 2) else {
                    break;
                };
                if wanted_gids.contains(&gid)
                    && let Some(ch) = char::from_u32(u32::from(first_code) + idx as u32)
                {
                    rev.entry(gid).or_default().push(ch);
                }
            }
        }
    } else if let Some(sub) = best_f0
        && let Some(map) = sub.get(6..262)
    {
        for (cp, &gid_byte) in map.iter().enumerate() {
            let gid = u16::from(gid_byte);
            if wanted_gids.contains(&gid)
                && let Some(ch) = char::from_u32(cp as u32)
            {
                rev.entry(gid).or_default().push(ch);
            }
        }
    }
    for chars in rev.values_mut() {
        chars.sort_by_key(|&ch| (is_pua_or_presentation(ch), ch));
        chars.dedup();
    }
    rev
}

fn glyph_to_unicode<'a>(
    g: &PlacedGlyph,
    tt_faces: &'a BTreeMap<fontdb::ID, TrueTypeUsage>,
    type3_index: &BTreeMap<Type3GlyphKey, usize>,
    type3_entries: &'a [Type3Entry],
) -> Option<&'a str> {
    if g.glyph_id != 0
        && let Some(usage) = tt_faces.get(&g.font_id)
    {
        return usage.to_unicode.get(&g.glyph_id).map(String::as_str);
    }
    let key = Type3GlyphKey::from_glyph(g);
    type3_index
        .get(&key)
        .and_then(|&slot| type3_entries.get(slot))
        .filter(|e| !e.text.is_empty())
        .map(|e| e.text.as_str())
}

fn set_glyph_to_unicode(
    g: &PlacedGlyph,
    text: String,
    tt_faces: &mut BTreeMap<fontdb::ID, TrueTypeUsage>,
    type3_index: &BTreeMap<Type3GlyphKey, usize>,
    type3_entries: &mut [Type3Entry],
) -> bool {
    if text.is_empty() {
        return false;
    }
    if g.glyph_id != 0
        && let Some(usage) = tt_faces.get_mut(&g.font_id)
    {
        if let std::collections::btree_map::Entry::Vacant(slot) = usage.to_unicode.entry(g.glyph_id)
        {
            slot.insert(text);
            return true;
        }
        return false;
    }
    let key = Type3GlyphKey::from_glyph(g);
    if let Some(&slot) = type3_index.get(&key)
        && let Some(entry) = type3_entries.get_mut(slot)
        && entry.text.is_empty()
    {
        entry.text = text;
        return true;
    }
    false
}

fn remove_chars_from_remaining(remaining: &mut Vec<char>, mapped: &str) {
    let needle: Vec<char> = mapped.chars().collect();
    if needle.is_empty() {
        return;
    }
    if needle.len() > 1
        && let Some(pos) = remaining.windows(needle.len()).position(|w| w == needle)
    {
        remaining.drain(pos..pos + needle.len());
        return;
    }
    for ch in needle {
        if let Some(pos) = remaining.iter().position(|&c| c == ch) {
            remaining.remove(pos);
        }
    }
}

fn is_combining_mark(ch: char) -> bool {
    let cp = u32::from(ch);
    matches!(
        cp,
        0x0300..=0x036F // Combining Diacritical Marks
            | 0x0483..=0x0489 // Cyrillic combining marks
            | 0x0591..=0x05BD | 0x05BF | 0x05C1..=0x05C2 | 0x05C4..=0x05C5 | 0x05C7 // Hebrew niqqud/cantillation
            | 0x0610..=0x061A | 0x064B..=0x065F | 0x0670 | 0x06D6..=0x06ED // Arabic harakat/marks
            | 0x0900..=0x0903 | 0x093A..=0x094F | 0x0951..=0x0957 | 0x0962..=0x0963 // Devanagari signs/matras
            | 0x0981..=0x0983 | 0x09BC | 0x09BE..=0x09CD | 0x09D7 | 0x09E2..=0x09E3 // Bengali
            | 0x0A01..=0x0A03 | 0x0A3C | 0x0A3E..=0x0A51 // Gurmukhi
            | 0x0A81..=0x0A83 | 0x0ABC | 0x0ABE..=0x0ACD // Gujarati
            | 0x0B01..=0x0B03 | 0x0B3C | 0x0B3E..=0x0B57 // Oriya
            | 0x0B82 | 0x0BBE..=0x0BCD | 0x0BD7 // Tamil
            | 0x0C00..=0x0C04 | 0x0C3E..=0x0C56 // Telugu
            | 0x0C81..=0x0C83 | 0x0CBC | 0x0CBE..=0x0CD6 // Kannada
            | 0x0D00..=0x0D03 | 0x0D3B..=0x0D4D | 0x0D57 // Malayalam
            | 0x0E31 | 0x0E34..=0x0E3A | 0x0E47..=0x0E4E // Thai
            | 0x0EB1 | 0x0EB4..=0x0EBC | 0x0EC8..=0x0ECD // Lao
            | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F
    )
}

fn collect_cluster_unmapped<'a>(
    cluster: &'a [PlacedGlyph],
    tt_faces: &BTreeMap<fontdb::ID, TrueTypeUsage>,
    type3_index: &BTreeMap<Type3GlyphKey, usize>,
    type3_entries: &[Type3Entry],
) -> (Vec<char>, Vec<&'a PlacedGlyph>) {
    let mut remaining: Vec<char> = cluster[0].text.chars().collect();
    let mut unmapped: Vec<&PlacedGlyph> = Vec::new();
    for g in cluster {
        if let Some(mapped) = glyph_to_unicode(g, tt_faces, type3_index, type3_entries) {
            remove_chars_from_remaining(&mut remaining, mapped);
        } else if !unmapped
            .iter()
            .any(|u| u.font_id == g.font_id && u.glyph_id == g.glyph_id)
        {
            unmapped.push(g);
        }
    }
    (remaining, unmapped)
}

fn populate_cluster_to_unicode(
    fonts: &FontSystem,
    pages: &[PageLayout],
    tt_faces: &mut BTreeMap<fontdb::ID, TrueTypeUsage>,
    type3_index: &BTreeMap<Type3GlyphKey, usize>,
    type3_entries: &mut [Type3Entry],
) {
    // Gather all GIDs that do not yet have a `/ToUnicode` entry, grouped by font_id.
    let mut needed_by_font: BTreeMap<fontdb::ID, BTreeSet<u16>> = BTreeMap::new();
    for (&font_id, usage) in tt_faces.iter() {
        for &gid in &usage.used_gids {
            if !usage.to_unicode.contains_key(&gid) {
                needed_by_font.entry(font_id).or_default().insert(gid);
            }
        }
    }
    for entry in type3_entries.iter() {
        if entry.key.glyph_id != 0 && entry.text.is_empty() {
            needed_by_font
                .entry(entry.key.font_id)
                .or_default()
                .insert(entry.key.glyph_id);
        }
    }
    if needed_by_font.is_empty() {
        return;
    }

    let mut reverse_cmaps: BTreeMap<fontdb::ID, BTreeMap<u16, Vec<char>>> = BTreeMap::new();
    for (font_id, wanted) in &needed_by_font {
        let map = fonts
            .db()
            .with_face_data(*font_id, |data, face_index| {
                parse_reverse_cmap(data, face_index, wanted)
            })
            .unwrap_or_default();
        if !map.is_empty() {
            reverse_cmaps.insert(*font_id, map);
        }
    }

    // Collect every multi-glyph cluster slice across all pages.
    let mut clusters: Vec<&[PlacedGlyph]> = Vec::new();
    for page in pages {
        for item in &page.items {
            let PageItem::Line { glyphs, .. } = item else {
                continue;
            };
            let mut idx = 0usize;
            while idx < glyphs.len() {
                let end_idx = next_cluster_end(glyphs, idx);
                if end_idx - idx > 1 && !glyphs[idx].text.is_empty() {
                    clusters.push(&glyphs[idx..end_idx]);
                }
                idx = end_idx;
            }
        }
    }

    // Phase A: Map unmapped glyphs whose reverse cmap matches a codepoint in the cluster text.
    for cluster in &clusters {
        let cluster_text = &cluster[0].text;
        for g in *cluster {
            if g.glyph_id == 0
                || glyph_to_unicode(g, tt_faces, type3_index, type3_entries).is_some()
            {
                continue;
            }
            if let Some(ch) = reverse_cmaps
                .get(&g.font_id)
                .and_then(|m| m.get(&g.glyph_id))
                .and_then(|chars| chars.iter().copied().find(|&c| cluster_text.contains(c)))
            {
                set_glyph_to_unicode(g, ch.to_string(), tt_faces, type3_index, type3_entries);
            }
        }
    }

    // Phase B: Iteratively resolve clusters with a single unmapped glyph (GSUB conjuncts,
    // half-forms, Arabic contextual forms, width-variant matras) to the remaining cluster text.
    for _ in 0..8 {
        let mut changed = false;
        for cluster in &clusters {
            let (remaining, unmapped) =
                collect_cluster_unmapped(cluster, tt_faces, type3_index, type3_entries);
            if unmapped.len() == 1 && !remaining.is_empty() {
                let text: String = remaining.into_iter().collect();
                if set_glyph_to_unicode(unmapped[0], text, tt_faces, type3_index, type3_entries) {
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    // Phase C: For any cluster that still has multiple unmapped glyphs:
    // - If there is 1 spacing base glyph (`w > 0.01`) and `m` zero-width mark glyphs,
    //   and `remaining` ends with `m` trailing combining marks after a non-empty base prefix,
    //   map the base glyph to the base prefix and each mark glyph to its mark.
    // - Otherwise assign the remaining cluster text to the first positive-advance (base)
    //   unmapped glyph (or the first unmapped glyph if all have zero advance) and track
    //   secondary unmapped glyphs so Phase D does not double-emit text for them.
    let mut covered_secondary: BTreeSet<(fontdb::ID, u16)> = BTreeSet::new();
    for cluster in &clusters {
        let (remaining, unmapped) =
            collect_cluster_unmapped(cluster, tt_faces, type3_index, type3_entries);
        if !unmapped.is_empty() && !remaining.is_empty() {
            let bases: Vec<&PlacedGlyph> =
                unmapped.iter().copied().filter(|g| g.w > 0.01).collect();
            let marks: Vec<&PlacedGlyph> =
                unmapped.iter().copied().filter(|g| g.w <= 0.01).collect();
            let trailing_marks = remaining
                .iter()
                .rev()
                .take_while(|&&ch| is_combining_mark(ch))
                .count();
            if bases.len() == 1
                && !marks.is_empty()
                && trailing_marks >= marks.len()
                && remaining.len() > marks.len()
            {
                let split_at = remaining.len() - marks.len();
                let base_text: String = remaining[..split_at].iter().collect();
                set_glyph_to_unicode(bases[0], base_text, tt_faces, type3_index, type3_entries);
                for (mark_glyph, &mark_ch) in marks.iter().zip(&remaining[split_at..]) {
                    set_glyph_to_unicode(
                        mark_glyph,
                        mark_ch.to_string(),
                        tt_faces,
                        type3_index,
                        type3_entries,
                    );
                }
            } else {
                let primary_idx = unmapped.iter().position(|g| g.w > 0.01).unwrap_or(0);
                let primary = unmapped[primary_idx];
                let text: String = remaining.into_iter().collect();
                set_glyph_to_unicode(primary, text, tt_faces, type3_index, type3_entries);
                for (idx, g) in unmapped.iter().enumerate() {
                    if idx != primary_idx {
                        covered_secondary.insert((g.font_id, g.glyph_id));
                    }
                }
            }
        }
    }

    // Phase D: Fallback to the best non-PUA reverse cmap character for any remaining unmapped
    // glyph that was not already covered as a secondary glyph in Phase C.
    for (&font_id, usage) in tt_faces.iter_mut() {
        let Some(cmap) = reverse_cmaps.get(&font_id) else {
            continue;
        };
        for &gid in &usage.used_gids {
            if !usage.to_unicode.contains_key(&gid)
                && !covered_secondary.contains(&(font_id, gid))
                && let Some(&ch) = cmap.get(&gid).and_then(|v| v.first())
                && !is_pua_or_presentation(ch)
            {
                usage.to_unicode.insert(gid, ch.to_string());
            }
        }
    }
    for entry in type3_entries.iter_mut() {
        if entry.key.glyph_id != 0
            && entry.text.is_empty()
            && !covered_secondary.contains(&(entry.key.font_id, entry.key.glyph_id))
            && let Some(&ch) = reverse_cmaps
                .get(&entry.key.font_id)
                .and_then(|m| m.get(&entry.key.glyph_id))
                .and_then(|v| v.first())
            && !is_pua_or_presentation(ch)
        {
            entry.text = ch.to_string();
        }
    }
}

fn build_to_unicode_cmap(entries: &[(String, String)], two_byte: bool) -> Vec<u8> {
    let mut out = String::from(
        "/CIDInit /ProcSet findresource begin\n\
         12 dict begin\n\
         begincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n\
         /CMapType 2 def\n\
         1 begincodespacerange\n",
    );
    if two_byte {
        out.push_str("<0000> <FFFF>\n");
    } else {
        out.push_str("<00> <FF>\n");
    }
    out.push_str("endcodespacerange\n");
    for chunk in entries.chunks(100) {
        let _ = writeln!(out, "{} beginbfchar", chunk.len());
        for (src, dst) in chunk {
            let _ = writeln!(out, "<{src}> <{dst}>");
        }
        out.push_str("endbfchar\n");
    }
    out.push_str(
        "endcmap\n\
         CMapName currentdict /CMap defineresource pop\n\
         end\n\
         end\n",
    );
    out.into_bytes()
}

// ============================================================================
// Pure-Rust TrueType / TTC Table Parser & GID-Preserving Subsetter
// ============================================================================

struct TrueTypeFace {
    tables: BTreeMap<[u8; 4], Vec<u8>>,
    units_per_em: u16,
    x_min: i16,
    y_min: i16,
    x_max: i16,
    y_max: i16,
    index_to_loc_format: i16,
    ascent: i16,
    descent: i16,
    num_h_metrics: u16,
    num_glyphs: u16,
    widths: Vec<u16>,
}

use crate::{be_u16, be_u32};

fn be_i16(b: &[u8], off: usize) -> Option<i16> {
    be_u16(b, off).map(|v| v as i16)
}

impl TrueTypeFace {
    fn parse(data: &[u8], face_index: u32) -> Result<Self, String> {
        let sfnt_off = if data.get(..4) == Some(b"ttcf") {
            let num_fonts = be_u32(data, 8).ok_or("Truncated TTC header")?;
            if face_index >= num_fonts {
                return Err("TTC face index out of range".into());
            }
            be_u32(data, 12 + (face_index as usize) * 4).ok_or("Truncated TTC table")? as usize
        } else {
            0
        };
        let sfnt_tag = data.get(sfnt_off..sfnt_off + 4).ok_or("Truncated SFNT")?;
        if sfnt_tag != [0, 1, 0, 0] && sfnt_tag != b"true" {
            return Err("Not a TrueType glyf font".into());
        }
        let num_tables = be_u16(data, sfnt_off + 4).ok_or("Truncated SFNT")? as usize;
        let mut tables: BTreeMap<[u8; 4], Vec<u8>> = BTreeMap::new();
        for i in 0..num_tables {
            let rec = sfnt_off + 12 + i * 16;
            let tag: [u8; 4] = data
                .get(rec..rec + 4)
                .ok_or("Truncated table record")?
                .try_into()
                .map_err(|_| "Bad tag")?;
            if matches!(&tag, b"fvar" | b"sbix" | b"CBDT" | b"COLR") {
                return Err(
                    "Variable, color, or bitmap TrueType font requires Type3 fallback".into(),
                );
            }
            let off = be_u32(data, rec + 8).ok_or("Truncated table record")? as usize;
            let len = be_u32(data, rec + 12).ok_or("Truncated table record")? as usize;
            if matches!(
                &tag,
                b"head"
                    | b"hhea"
                    | b"hmtx"
                    | b"maxp"
                    | b"loca"
                    | b"glyf"
                    | b"cvt "
                    | b"fpgm"
                    | b"prep"
                    | b"OS/2"
                    | b"name"
            ) {
                let slice = data
                    .get(off..off.checked_add(len).ok_or("Table overflow")?)
                    .ok_or("Truncated table data")?;
                tables.insert(tag, slice.to_vec());
            }
        }
        for required in [b"head", b"hhea", b"hmtx", b"maxp", b"loca", b"glyf"] {
            if !tables.contains_key(required) {
                return Err("Missing required TrueType table".into());
            }
        }
        let head = &tables[b"head"];
        if head.len() < 54 {
            return Err("Truncated head table".into());
        }
        let units_per_em = be_u16(head, 18).ok_or("head")?;
        let x_min = be_i16(head, 36).ok_or("head")?;
        let y_min = be_i16(head, 38).ok_or("head")?;
        let x_max = be_i16(head, 40).ok_or("head")?;
        let y_max = be_i16(head, 42).ok_or("head")?;
        let index_to_loc_format = be_i16(head, 50).ok_or("head")?;
        if !matches!(index_to_loc_format, 0 | 1) {
            return Err("Unsupported loca format".into());
        }

        let hhea = &tables[b"hhea"];
        if hhea.len() < 36 {
            return Err("Truncated hhea table".into());
        }
        let ascent = be_i16(hhea, 4).ok_or("hhea")?;
        let descent = be_i16(hhea, 6).ok_or("hhea")?;
        let num_h_metrics = be_u16(hhea, 34).ok_or("hhea")?;

        let maxp = &tables[b"maxp"];
        let num_glyphs = be_u16(maxp, 4).ok_or("maxp")?;
        if num_glyphs == 0 || num_h_metrics == 0 {
            return Err("Empty TrueType font".into());
        }

        let hmtx = &tables[b"hmtx"];
        let mut widths = Vec::with_capacity(usize::from(num_glyphs));
        let mut last_w = 0u16;
        for g in 0..usize::from(num_glyphs) {
            if g < usize::from(num_h_metrics) {
                let w = be_u16(hmtx, g * 4).unwrap_or(last_w);
                last_w = w;
                widths.push(w);
            } else {
                widths.push(last_w);
            }
        }

        Ok(Self {
            tables,
            units_per_em,
            x_min,
            y_min,
            x_max,
            y_max,
            index_to_loc_format,
            ascent,
            descent,
            num_h_metrics,
            num_glyphs,
            widths,
        })
    }

    fn advance_width(&self, gid: u16) -> u16 {
        self.widths
            .get(usize::from(gid))
            .copied()
            .or_else(|| self.widths.last().copied())
            .unwrap_or(self.units_per_em)
    }

    fn glyph_range(&self, gid: u16) -> Option<(usize, usize)> {
        let loca = self.tables.get(b"loca")?;
        let glyf_len = self.tables.get(b"glyf")?.len();
        let g = usize::from(gid);
        let (start, end) = if self.index_to_loc_format == 0 {
            let s = usize::from(be_u16(loca, g * 2)?) * 2;
            let e = usize::from(be_u16(loca, (g + 1) * 2)?) * 2;
            (s, e)
        } else {
            let s = be_u32(loca, g * 4)? as usize;
            let e = be_u32(loca, (g + 1) * 4)? as usize;
            (s, e)
        };
        (start <= end && end <= glyf_len).then_some((start, end))
    }

    /// Build a standalone GID-preserving TrueType font containing only `.notdef`,
    /// `used_gids`, and any composite component glyphs they reference.
    fn subset(&self, used_gids: &BTreeSet<u16>) -> Result<Vec<u8>, String> {
        let glyf = &self.tables[b"glyf"];
        let mut keep = BTreeSet::new();
        keep.insert(0u16);
        let mut queue: Vec<u16> = vec![0];
        for &g in used_gids {
            if g < self.num_glyphs && keep.insert(g) {
                queue.push(g);
            }
        }
        while let Some(gid) = queue.pop() {
            let Some((start, end)) = self.glyph_range(gid) else {
                continue;
            };
            if end - start < 10 {
                continue;
            }
            let glyph_bytes = &glyf[start..end];
            if be_i16(glyph_bytes, 0).unwrap_or(0) < 0 {
                for comp in composite_components(glyph_bytes) {
                    if comp < self.num_glyphs && keep.insert(comp) {
                        queue.push(comp);
                    }
                }
            }
        }

        let mut new_glyf = Vec::new();
        let mut new_loca = Vec::with_capacity((usize::from(self.num_glyphs) + 1) * 4);
        for g in 0..self.num_glyphs {
            new_loca.extend_from_slice(&(new_glyf.len() as u32).to_be_bytes());
            if keep.contains(&g)
                && let Some((start, end)) = self.glyph_range(g)
                && end > start
            {
                new_glyf.extend_from_slice(&glyf[start..end]);
                while !new_glyf.len().is_multiple_of(4) {
                    new_glyf.push(0);
                }
            }
        }
        new_loca.extend_from_slice(&(new_glyf.len() as u32).to_be_bytes());
        if new_glyf.is_empty() {
            new_glyf.extend_from_slice(&[0u8; 4]);
        }

        let mut out_tables: BTreeMap<[u8; 4], Vec<u8>> = BTreeMap::new();
        let mut head = self.tables[b"head"].clone();
        head[8..12].copy_from_slice(&[0, 0, 0, 0]);
        head[50..52].copy_from_slice(&1i16.to_be_bytes()); // format 1 (32-bit loca)
        out_tables.insert(*b"head", head);
        out_tables.insert(*b"hhea", self.tables[b"hhea"].clone());
        out_tables.insert(*b"maxp", self.tables[b"maxp"].clone());
        out_tables.insert(*b"loca", new_loca);
        out_tables.insert(*b"glyf", new_glyf);

        // Zero unused hmtx entries so Flate compresses large CJK hmtx tables to a few bytes.
        let mut hmtx = self.tables[b"hmtx"].clone();
        let metrics_n = usize::from(self.num_h_metrics);
        let num_glyphs = usize::from(self.num_glyphs);
        for g in 0..num_glyphs {
            if !keep.contains(&(g as u16)) {
                if g < metrics_n {
                    // Never zero hmtx[num_h_metrics - 1]'s advanceWidth when subsequent glyphs inherit it.
                    if g + 1 == metrics_n && metrics_n < num_glyphs {
                        continue;
                    }
                    if let Some(slot) = hmtx.get_mut(g * 4..g * 4 + 4) {
                        slot.fill(0);
                    }
                } else {
                    let off = metrics_n * 4 + (g - metrics_n) * 2;
                    if let Some(slot) = hmtx.get_mut(off..off + 2) {
                        slot.fill(0);
                    }
                }
            }
        }
        out_tables.insert(*b"hmtx", hmtx);

        // Minimal `post` format 3.0 table (32 bytes, no glyph names).
        let mut post = vec![0u8; 32];
        post[0..4].copy_from_slice(&0x0003_0000u32.to_be_bytes());
        out_tables.insert(*b"post", post);

        for opt in [b"cvt ", b"fpgm", b"prep", b"OS/2", b"name"] {
            if let Some(data) = self.tables.get(opt) {
                out_tables.insert(*opt, data.clone());
            }
        }

        assemble_sfnt(out_tables)
    }
}

fn composite_components(glyph: &[u8]) -> Vec<u16> {
    const ARG_1_AND_2_ARE_WORDS: u16 = 0x0001;
    const WE_HAVE_A_SCALE: u16 = 0x0008;
    const MORE_COMPONENTS: u16 = 0x0020;
    const WE_HAVE_AN_X_AND_Y_SCALE: u16 = 0x0040;
    const WE_HAVE_A_TWO_BY_TWO: u16 = 0x0080;

    let mut out = Vec::new();
    let mut pos = 10usize;
    while pos + 4 <= glyph.len() {
        let Some(flags) = be_u16(glyph, pos) else {
            break;
        };
        let Some(gid) = be_u16(glyph, pos + 2) else {
            break;
        };
        out.push(gid);
        pos += 4;
        pos += if flags & ARG_1_AND_2_ARE_WORDS != 0 {
            4
        } else {
            2
        };
        if flags & WE_HAVE_A_SCALE != 0 {
            pos += 2;
        } else if flags & WE_HAVE_AN_X_AND_Y_SCALE != 0 {
            pos += 4;
        } else if flags & WE_HAVE_A_TWO_BY_TWO != 0 {
            pos += 8;
        }
        if flags & MORE_COMPONENTS == 0 {
            break;
        }
    }
    out
}

fn sfnt_checksum(data: &[u8]) -> u32 {
    let mut sum = 0u32;
    for chunk in data.chunks(4) {
        let mut buf = [0u8; 4];
        buf[..chunk.len()].copy_from_slice(chunk);
        sum = sum.wrapping_add(u32::from_be_bytes(buf));
    }
    sum
}

fn assemble_sfnt(tables: BTreeMap<[u8; 4], Vec<u8>>) -> Result<Vec<u8>, String> {
    let num_tables = u16::try_from(tables.len()).map_err(|_| "Too many SFNT tables")?;
    let mut entry_selector = 0u16;
    let mut max_pow2 = 1u16;
    while max_pow2.saturating_mul(2) <= num_tables {
        max_pow2 *= 2;
        entry_selector += 1;
    }
    let search_range = max_pow2 * 16;
    let range_shift = num_tables * 16 - search_range;

    let header_len = 12 + usize::from(num_tables) * 16;
    let mut out = Vec::with_capacity(header_len);
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    out.extend_from_slice(&num_tables.to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&range_shift.to_be_bytes());

    let mut offset = header_len;
    let mut head_offset = None;
    for (tag, data) in &tables {
        if tag == b"head" {
            head_offset = Some(offset);
        }
        let csum = sfnt_checksum(data);
        out.extend_from_slice(tag);
        out.extend_from_slice(&csum.to_be_bytes());
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        offset += (data.len() + 3) & !3;
    }
    for data in tables.values() {
        out.extend_from_slice(data);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
    }
    if let Some(hoff) = head_offset
        && hoff + 12 <= out.len()
    {
        let whole = sfnt_checksum(&out);
        let adj = 0xB1B0_AFBAu32.wrapping_sub(whole);
        out[hoff + 8..hoff + 12].copy_from_slice(&adj.to_be_bytes());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_ttf(num_h_metrics: u16, num_glyphs: u16, extra_table: Option<[u8; 4]>) -> Vec<u8> {
        let mut tables: BTreeMap<[u8; 4], Vec<u8>> = BTreeMap::new();
        let mut head = vec![0u8; 54];
        head[18..20].copy_from_slice(&1000u16.to_be_bytes());
        head[50..52].copy_from_slice(&1i16.to_be_bytes()); // 32-bit loca
        tables.insert(*b"head", head);

        let mut hhea = vec![0u8; 36];
        hhea[4..6].copy_from_slice(&800i16.to_be_bytes());
        hhea[6..8].copy_from_slice(&(-200i16).to_be_bytes());
        hhea[34..36].copy_from_slice(&num_h_metrics.to_be_bytes());
        tables.insert(*b"hhea", hhea);

        let mut maxp = vec![0u8; 6];
        maxp[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        maxp[4..6].copy_from_slice(&num_glyphs.to_be_bytes());
        tables.insert(*b"maxp", maxp);

        let mut hmtx = Vec::new();
        for g in 0..num_h_metrics {
            let adv = if g + 1 == num_h_metrics {
                1000u16
            } else {
                500u16 + g * 10
            };
            hmtx.extend_from_slice(&adv.to_be_bytes());
            hmtx.extend_from_slice(&0i16.to_be_bytes());
        }
        for _ in num_h_metrics..num_glyphs {
            hmtx.extend_from_slice(&0i16.to_be_bytes());
        }
        tables.insert(*b"hmtx", hmtx);

        // Simple minimal glyf/loca (all empty glyphs).
        let glyf = vec![0u8; 4];
        let loca = vec![0u8; (usize::from(num_glyphs) + 1) * 4];
        tables.insert(*b"glyf", glyf);
        tables.insert(*b"loca", loca);

        if let Some(tag) = extra_table {
            tables.insert(tag, vec![0u8; 8]);
        }
        assemble_sfnt(tables).unwrap()
    }

    #[test]
    fn truetype_subset_preserves_last_hmetric_advance_width_for_tail_glyphs() {
        let ttf = synthetic_ttf(3, 6, None);
        let face = TrueTypeFace::parse(&ttf, 0).unwrap();
        assert_eq!(face.advance_width(5), 1000);

        // Use ONLY gid 5 (>= num_h_metrics = 3); gid 2 is NOT in used_gids, yet hmtx[2] MUST keep 1000.
        let subset = face.subset(&BTreeSet::from([5u16])).unwrap();
        let reparsed = TrueTypeFace::parse(&subset, 0).unwrap();
        assert_eq!(reparsed.advance_width(2), 1000);
        assert_eq!(reparsed.advance_width(5), 1000);
        // Unused gid 1 (< num_h_metrics - 1) was zeroed for compression.
        assert_eq!(reparsed.advance_width(1), 0);
    }

    #[test]
    fn truetype_parse_rejects_variable_color_and_bitmap_fonts() {
        for tag in [*b"fvar", *b"sbix", *b"CBDT", *b"COLR"] {
            let ttf = synthetic_ttf(2, 2, Some(tag));
            assert!(
                TrueTypeFace::parse(&ttf, 0).is_err(),
                "expected rejection for table {:?}",
                std::str::from_utf8(&tag)
            );
        }
    }

    #[test]
    fn shape_text_reverses_pure_rtl_runs_into_visual_ltr_order() {
        let mut fonts = crate::cover::FONTS
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let lines = shape_text(
            &mut fonts,
            "مرحبا بالعالم",
            400.0,
            12.0,
            16.0,
            Weight::NORMAL,
        );
        assert!(!lines.is_empty());
        let glyphs = &lines[0].glyphs;
        assert!(glyphs.len() >= 2);
        // Visual LTR ordering: glyph x coordinates must be non-decreasing.
        for pair in glyphs.windows(2) {
            assert!(
                pair[0].x <= pair[1].x + 0.01,
                "RTL glyphs not in visual LTR order: {} then {}",
                pair[0].x,
                pair[1].x
            );
        }
    }

    #[test]
    fn extract_pdf_blocks_preserves_mixed_inline_and_nested_block_text() {
        let html = r#"<html><body>
            <div>Intro <em>inline</em><p>Body</p></div>
            <div>Before <img src="missing.png"/> After</div>
            <blockquote><p>Quote one</p><p>Quote two</p></blockquote>
            <ul><li><p>Item one</p><p>Item detail</p></li></ul>
        </body></html>"#;
        let dom = EbookDomTree::parse(html);
        let book = ebook_rs::formats::parse_html(html.as_bytes(), "Test").unwrap();
        let mut blocks = Vec::new();
        extract_pdf_blocks(&dom.root_nodes, &book, "", &mut blocks);
        let paras: Vec<&str> = blocks
            .iter()
            .filter_map(|b| match b {
                PdfBlock::Paragraph(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            paras,
            vec![
                "Intro inline",
                "Body",
                "Before",
                "After",
                "Quote one",
                "Quote two",
                "• Item one",
                "Item detail",
            ]
        );
    }

    #[test]
    fn missing_font_does_not_repeat_cluster_text() {
        let mut db = fontdb::Database::new();
        db.load_font_data(include_bytes!("../assets/Inter-Regular.ttf").to_vec());
        let mut fonts = FontSystem::new_with_locale_and_db("en-US".into(), db);
        let text = "नमस्ते दुनिया";
        let mut page = PageLayout::default();
        for line in shape_text(&mut fonts, text, 400.0, 12.0, 16.0, Weight::NORMAL) {
            page.items.push(PageItem::Line {
                x: 10.0,
                baseline_y: 60.0,
                glyphs: line.glyphs,
            });
        }
        let pdf = build_pdf_document(&mut fonts, &[page], &[], 420.0, 80.0, "", "").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fallback.pdf");
        std::fs::write(&path, pdf).unwrap();
        assert_eq!(crate::searchable_text(&path).unwrap().trim(), text);
    }

    #[test]
    fn multi_glyph_clusters_populate_tounicode_for_all_used_gids_and_keep_actual_text() {
        let html = "<html><body>\
            <p>Arabic harakat: مَرْحَبًا</p>\
            <p>Devanagari: नमस्ते दुनिया</p>\
            <p>Hebrew niqqud: שָׁלוֹם</p>\
        </body></html>";
        let book = ebook_rs::formats::parse_html(html.as_bytes(), "Complex").unwrap();
        let conv = ConversionOptions::default();
        let pdf_opts = PdfExportOptions {
            conversion: &conv,
            margin_left: None,
            margin_right: None,
            margin_top: None,
            margin_bottom: None,
            page_numbers: false,
            header_template: None,
            footer_template: None,
        };
        let bytes = export_pdf_bytes(&book, &pdf_opts).unwrap();
        let doc = lopdf::Document::load_mem(&bytes).unwrap();

        // Every TrueType Type0 font's /ToUnicode CMap must map every GID declared in its /W array,
        // and /ActualText must remain present in the page content stream.
        let mut saw_actual_text = false;
        let mut type0_fonts = 0usize;
        for obj in doc.objects.values() {
            if let Ok(dict) = obj.as_dict()
                && dict.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Type0")
            {
                type0_fonts += 1;
                let desc_ref = dict
                    .get(b"DescendantFonts")
                    .and_then(Object::as_array)
                    .unwrap()[0]
                    .as_reference()
                    .unwrap();
                let desc = doc.get_dictionary(desc_ref).unwrap();
                let w_arr = desc.get(b"W").and_then(Object::as_array).unwrap();
                let mut used_gids = BTreeSet::new();
                for chunk in w_arr.chunks(2) {
                    if let Ok(gid) = chunk[0].as_i64() {
                        used_gids.insert(gid as u16);
                    }
                }
                let cmap_ref = dict.get(b"ToUnicode").unwrap().as_reference().unwrap();
                let cmap_bytes = doc
                    .get_object(cmap_ref)
                    .unwrap()
                    .as_stream()
                    .unwrap()
                    .decompressed_content()
                    .unwrap();
                let cmap_str = std::str::from_utf8(&cmap_bytes).unwrap();
                for gid in used_gids {
                    let needle = format!("<{gid:04X}> <");
                    assert!(
                        cmap_str.contains(&needle),
                        "missing /ToUnicode mapping for GID {gid:04X} in:\n{cmap_str}"
                    );
                }
            }
            if let Ok(stream) = obj.as_stream()
                && let Ok(plain) = stream.decompressed_content()
                && let Ok(txt) = std::str::from_utf8(&plain)
                && txt.contains("/ActualText <")
            {
                saw_actual_text = true;
            }
        }
        assert!(type0_fonts >= 2, "expected embedded TrueType fonts");
        assert!(saw_actual_text, "expected /ActualText spans to remain");

        let dir = tempfile::tempdir().unwrap();
        let pdf_path = dir.path().join("complex.pdf");
        std::fs::write(&pdf_path, &bytes).unwrap();
        let extracted = crate::searchable_text(&pdf_path).unwrap();
        assert!(
            extracted.contains("नमस्ते"),
            "lost Devanagari conjunct: {extracted}"
        );
        for ch in ['द', 'ु', 'न', 'ि', 'य', 'ा'] {
            assert!(
                extracted.contains(ch),
                "lost Devanagari char {ch:?} in {extracted:?}"
            );
        }
        assert!(
            extracted.contains("مرحبا"),
            "lost Arabic letters: {extracted}"
        );
        for ch in ['\u{064E}', '\u{0652}', '\u{064B}'] {
            assert!(
                extracted.contains(ch),
                "lost Arabic haraka {ch:?} in {extracted:?}"
            );
        }
        for ch in ['ש', '\u{05C1}', '\u{05B8}', 'ל', 'ו', '\u{05B9}', 'ם'] {
            assert!(
                extracted.contains(ch),
                "lost Hebrew char {ch:?} in {extracted:?}"
            );
        }
    }

    #[test]
    fn collect_text_separates_adjacent_block_elements_and_keeps_inline_intact() {
        assert_eq!(
            strip_template_html("<div>_TITLE_</div><div>_SECTION_</div>"),
            "_TITLE_ _SECTION_"
        );
        assert_eq!(
            strip_template_html("<div>_AUTHOR_</div><div>Page _PAGENUM_ of _TOTAL_PAGES_</div>"),
            "_AUTHOR_ Page _PAGENUM_ of _TOTAL_PAGES_"
        );

        let html = r#"<html><body>
            <h1><div>Part One</div><div>Beginning</div></h1>
            <table><tr><td><p>Cell line 1</p><p>Cell line 2</p></td><td><span>In</span><em>line</em></td></tr></table>
        </body></html>"#;
        let dom = EbookDomTree::parse(html);
        let book = ebook_rs::formats::parse_html(html.as_bytes(), "Blocks").unwrap();
        let mut blocks = Vec::new();
        extract_pdf_blocks(&dom.root_nodes, &book, "", &mut blocks);
        let heading = blocks.iter().find_map(|b| match b {
            PdfBlock::Heading(s) => Some(s.as_str()),
            _ => None,
        });
        assert_eq!(heading, Some("Part One Beginning"));
        let table = blocks.iter().find_map(|b| match b {
            PdfBlock::Table(rows) => Some(rows),
            _ => None,
        });
        assert_eq!(
            table,
            Some(&vec![vec![
                "Cell line 1 Cell line 2".to_owned(),
                "Inline".to_owned(),
            ]])
        );
    }

    #[test]
    fn parse_reverse_cmap_supports_format4_and_format12() {
        // Synthetic SFNT with a Format 4 cmap mapping U+092F -> GID 10 and U+093E -> GID 11.
        let mut sub4 = Vec::new();
        sub4.extend_from_slice(&4u16.to_be_bytes()); // format 4
        sub4.extend_from_slice(&44u16.to_be_bytes()); // length
        sub4.extend_from_slice(&0u16.to_be_bytes()); // language
        sub4.extend_from_slice(&6u16.to_be_bytes()); // segCountX2 = 3 * 2
        sub4.extend_from_slice(&4u16.to_be_bytes()); // searchRange
        sub4.extend_from_slice(&1u16.to_be_bytes()); // entrySelector
        sub4.extend_from_slice(&2u16.to_be_bytes()); // rangeShift
        // endCode: 0x092F, 0x093E, 0xFFFF
        for c in [0x092Fu16, 0x093E, 0xFFFF] {
            sub4.extend_from_slice(&c.to_be_bytes());
        }
        sub4.extend_from_slice(&0u16.to_be_bytes()); // reservedPad
        // startCode
        for c in [0x092Fu16, 0x093E, 0xFFFF] {
            sub4.extend_from_slice(&c.to_be_bytes());
        }
        // idDelta
        for d in [10u16.wrapping_sub(0x092F), 11u16.wrapping_sub(0x093E), 1u16] {
            sub4.extend_from_slice(&d.to_be_bytes());
        }
        // idRangeOffset
        for r in [0u16, 0, 0] {
            sub4.extend_from_slice(&r.to_be_bytes());
        }
        let mut cmap4 = Vec::new();
        cmap4.extend_from_slice(&0u16.to_be_bytes()); // version
        cmap4.extend_from_slice(&1u16.to_be_bytes()); // numTables
        cmap4.extend_from_slice(&3u16.to_be_bytes()); // platform Windows
        cmap4.extend_from_slice(&1u16.to_be_bytes()); // encoding Unicode BMP
        cmap4.extend_from_slice(&12u32.to_be_bytes()); // offset
        cmap4.extend_from_slice(&sub4);
        let sfnt4 = assemble_sfnt(BTreeMap::from([(*b"cmap", cmap4)])).unwrap();
        let rev4 = parse_reverse_cmap(&sfnt4, 0, &BTreeSet::from([10u16, 11]));
        assert_eq!(rev4.get(&10), Some(&vec!['य']));
        assert_eq!(rev4.get(&11), Some(&vec!['ा']));

        // Synthetic SFNT with Format 12 cmap mapping U+1F600 -> GID 42.
        let mut sub12 = Vec::new();
        sub12.extend_from_slice(&12u16.to_be_bytes()); // format 12
        sub12.extend_from_slice(&0u16.to_be_bytes()); // reserved
        sub12.extend_from_slice(&28u32.to_be_bytes()); // length
        sub12.extend_from_slice(&0u32.to_be_bytes()); // language
        sub12.extend_from_slice(&1u32.to_be_bytes()); // numGroups
        sub12.extend_from_slice(&0x1F600u32.to_be_bytes()); // startCharCode
        sub12.extend_from_slice(&0x1F601u32.to_be_bytes()); // endCharCode
        sub12.extend_from_slice(&42u32.to_be_bytes()); // startGlyphID
        let mut cmap12 = Vec::new();
        cmap12.extend_from_slice(&0u16.to_be_bytes());
        cmap12.extend_from_slice(&1u16.to_be_bytes());
        cmap12.extend_from_slice(&3u16.to_be_bytes());
        cmap12.extend_from_slice(&10u16.to_be_bytes());
        cmap12.extend_from_slice(&12u32.to_be_bytes());
        cmap12.extend_from_slice(&sub12);
        let sfnt12 = assemble_sfnt(BTreeMap::from([(*b"cmap", cmap12)])).unwrap();
        let rev12 = parse_reverse_cmap(&sfnt12, 0, &BTreeSet::from([42u16, 43]));
        assert_eq!(rev12.get(&42), Some(&vec!['😀']));
        assert_eq!(rev12.get(&43), Some(&vec!['😁']));
    }

    #[test]
    fn resolve_book_image_decodes_html_entities_in_src() {
        use std::io::Write as _;
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(4, 4, image::Rgb([10, 20, 30])))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();

        let mut cbz_buf = std::io::Cursor::new(Vec::new());
        {
            let mut z = zip::ZipWriter::new(&mut cbz_buf);
            z.start_file("01 & cover.png", zip::write::SimpleFileOptions::default())
                .unwrap();
            z.write_all(&png).unwrap();
            z.finish().unwrap();
        }
        let book = ebook_rs::CbzBook::parse(&cbz_buf.into_inner(), "Entity Comic").unwrap();
        assert_eq!(
            resolve_book_image(&book, "", "01 &amp; cover.png").as_deref(),
            Some(png.as_slice())
        );

        let conv = ConversionOptions::default();
        let pdf_opts = PdfExportOptions {
            conversion: &conv,
            margin_left: None,
            margin_right: None,
            margin_top: None,
            margin_bottom: None,
            page_numbers: false,
            header_template: None,
            footer_template: None,
        };
        let pdf_bytes = export_pdf_bytes(&book, &pdf_opts).unwrap();
        let doc = lopdf::Document::load_mem(&pdf_bytes).unwrap();
        let has_image = doc.objects.values().any(|obj| {
            obj.as_stream().is_ok_and(|s| {
                s.dict.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Image")
            })
        });
        assert!(has_image, "expected embedded Image XObject for &amp; src");
    }

    #[test]
    fn grayscale_and_rgb_jpegs_emit_matching_pdf_colorspaces() {
        use std::io::Write as _;
        let mut gray_png = Vec::new();
        image::DynamicImage::ImageLuma8(image::GrayImage::from_pixel(4, 4, image::Luma([128])))
            .write_to(
                &mut std::io::Cursor::new(&mut gray_png),
                image::ImageFormat::Png,
            )
            .unwrap();
        let mut rgb_png = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(6, 4, image::Rgb([10, 20, 30])))
            .write_to(
                &mut std::io::Cursor::new(&mut rgb_png),
                image::ImageFormat::Png,
            )
            .unwrap();

        let mut cbz_buf = std::io::Cursor::new(Vec::new());
        {
            let mut z = zip::ZipWriter::new(&mut cbz_buf);
            let opts = zip::write::SimpleFileOptions::default();
            z.start_file("01_gray.png", opts).unwrap();
            z.write_all(&gray_png).unwrap();
            z.start_file("02_rgb.png", opts).unwrap();
            z.write_all(&rgb_png).unwrap();
            z.finish().unwrap();
        }
        let book = ebook_rs::CbzBook::parse(&cbz_buf.into_inner(), "ColorSpace Comic").unwrap();
        let conv = ConversionOptions::default();
        let pdf_opts = PdfExportOptions {
            conversion: &conv,
            margin_left: None,
            margin_right: None,
            margin_top: None,
            margin_bottom: None,
            page_numbers: false,
            header_template: None,
            footer_template: None,
        };
        let pdf_bytes = export_pdf_bytes(&book, &pdf_opts).unwrap();
        let doc = lopdf::Document::load_mem(&pdf_bytes).unwrap();
        let mut spaces_by_width = BTreeMap::new();
        for obj in doc.objects.values() {
            if let Ok(s) = obj.as_stream()
                && s.dict.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Image")
            {
                let w = s.dict.get(b"Width").and_then(Object::as_i64).unwrap();
                let cs = s.dict.get(b"ColorSpace").and_then(Object::as_name).unwrap();
                spaces_by_width.insert(w, cs.to_vec());
            }
        }
        assert_eq!(
            spaces_by_width.get(&4).map(Vec::as_slice),
            Some(b"DeviceGray".as_slice())
        );
        assert_eq!(
            spaces_by_width.get(&6).map(Vec::as_slice),
            Some(b"DeviceRGB".as_slice())
        );
    }
}
