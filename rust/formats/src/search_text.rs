//! Extract book body text in spine order using calibre's full-text element rules.
use ebook_rs::{DomNode, EbookDomTree};
use std::path::Path;

pub fn searchable_text(path: &Path) -> Result<String, String> {
    let format = super::format(path)?;
    if matches!(format.as_str(), "cbz" | "cb7" | "cbr" | "cbc") {
        return Ok(String::new());
    }
    if format == "pdf" {
        let pdf = lopdf::Document::load(path).map_err(|e| e.to_string())?;
        return pdf
            .extract_text(&pdf.get_pages().into_keys().collect::<Vec<_>>())
            .map_err(|e| e.to_string());
    }
    let book = super::open_book(path, &format)?;
    let mut pages = Vec::new();
    for i in 0..book.spine().len() {
        let section;
        let section = if let Some(s) = book.sections().get(i) {
            s
        } else {
            section = book.load_section_lazy(i).map_err(|e| e.to_string())?;
            &section
        };
        let html = EbookDomTree::parse(&section.raw_html);
        let mut text = String::new();
        collect(&html.root_nodes, &mut text);
        while text.contains("\n\n\n") {
            text = text.replace("\n\n\n", "\n\n");
        }
        let text = text.trim();
        if !text.is_empty() {
            pages.push(text.to_owned());
        }
    }
    Ok(pages.join("\n\n\n").replace('\u{00ad}', ""))
}

fn collect(nodes: &[DomNode], out: &mut String) {
    for node in nodes {
        match node {
            DomNode::Text(t) => out.push_str(&ebook_rs::decode_html_entities(t)),
            DomNode::Element {
                tag_name, children, ..
            } => {
                match tag_name.rsplit(':').next().unwrap_or("") {
                    "style" | "title" | "script" | "head" | "img" | "svg" | "math" | "rt"
                    | "rp" | "rtc" => continue,
                    "address" | "article" | "aside" | "blockquote" | "center" | "dir"
                    | "fieldset" | "isindex" | "menu" | "noframes" | "hgroup" | "noscript"
                    | "pre" | "section" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "header"
                    | "p" | "div" | "dd" | "dl" | "ul" | "ol" | "li" | "body" | "td" | "th" => {
                        out.push_str("\n\n")
                    }
                    _ => {}
                }
                collect(children, out)
            }
            _ => {}
        }
    }
}
