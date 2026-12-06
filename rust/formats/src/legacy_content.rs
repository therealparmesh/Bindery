//! The older device formats retain paragraphs and raster illustrations.
use ebook_rs::{Book, DomNode, EbookDomTree};
use std::collections::HashMap;

pub(crate) enum Item {
    Text(String),
    Image(usize),
}
pub(crate) struct Chapter {
    pub title: String,
    pub items: Vec<Item>,
}
pub(crate) struct Content {
    pub chapters: Vec<Chapter>,
    pub images: Vec<Vec<u8>>,
    pub cover: Option<usize>,
}

struct ChapterBuilder<'a> {
    book: &'a Book,
    path: &'a str,
    items: Vec<Item>,
    text: String,
    images: &'a mut Vec<Vec<u8>>,
    paths: &'a mut HashMap<String, usize>,
}

impl ChapterBuilder<'_> {
    fn flush(&mut self) {
        let clean = self.text.split_whitespace().collect::<Vec<_>>().join(" ");
        if !clean.is_empty() {
            self.items.push(Item::Text(clean));
        }
        self.text.clear();
    }
    fn walk(&mut self, nodes: &[DomNode]) {
        for node in nodes {
            match node {
                DomNode::Text(text) => self.text.push_str(&ebook_rs::decode_html_entities(text)),
                DomNode::Comment(_) => {}
                DomNode::Element {
                    tag_name,
                    attributes,
                    children,
                } => {
                    let tag = tag_name.as_str();
                    if matches!(tag, "head" | "script" | "style") {
                        continue;
                    }
                    let block = matches!(
                        tag,
                        "div"
                            | "p"
                            | "br"
                            | "li"
                            | "tr"
                            | "section"
                            | "h1"
                            | "h2"
                            | "h3"
                            | "h4"
                            | "h5"
                            | "h6"
                            | "img"
                            | "image"
                    );
                    if block {
                        self.flush();
                    }
                    if matches!(tag, "img" | "image") {
                        if let Some(href) = attributes
                            .get("src")
                            .or_else(|| attributes.get("xlink:href"))
                            .or_else(|| attributes.get("href"))
                            && let Some(path) = crate::metadata::resolve(self.path, href)
                        {
                            let id = if let Some(i) = self.paths.get(&path) {
                                Some(*i)
                            } else if let Ok(data) = self.book.archive().read_bytes(&path)
                                && image::guess_format(&data).is_ok()
                            {
                                let i = self.images.len();
                                self.images.push(data);
                                self.paths.insert(path, i);
                                Some(i)
                            } else {
                                None
                            };
                            if let Some(id) = id {
                                self.items.push(Item::Image(id));
                            }
                        }
                    } else {
                        self.walk(children);
                    }
                    if block {
                        self.flush();
                    }
                }
            }
        }
    }
}

impl Content {
    pub(crate) fn from_book(book: &Book) -> Result<Self, String> {
        let mut result = Self {
            chapters: vec![],
            images: vec![],
            cover: None,
        };
        let mut paths = HashMap::new();
        for (index, spine) in book.spine().iter().enumerate() {
            let section = book.get_section(index).map_err(|e| e.to_string())?;
            let doc = EbookDomTree::parse(&section.raw_html);
            let mut builder = ChapterBuilder {
                book,
                path: &section.full_path,
                items: vec![],
                text: String::new(),
                images: &mut result.images,
                paths: &mut paths,
            };
            builder.walk(&doc.root_nodes);
            builder.flush();
            if builder.items.is_empty() && !section.plain_text.trim().is_empty() {
                builder.items.push(Item::Text(section.plain_text));
            }
            let title = book
                .toc()
                .iter()
                .find(|n| {
                    n.full_path.split('#').next() == Some(&section.full_path)
                        || n.href == spine.href
                })
                .map(|n| n.label.clone())
                .unwrap_or_else(|| format!("Chapter {}", index + 1));
            result.chapters.push(Chapter {
                title,
                items: builder.items,
            });
        }
        if let Some((data, _)) = book.cover_image() {
            let id = result
                .images
                .iter()
                .position(|i| *i == data)
                .unwrap_or_else(|| {
                    result.images.push(data);
                    result.images.len() - 1
                });
            result.cover = Some(id);
        }
        Ok(result)
    }
}
