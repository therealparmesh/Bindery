//! Render formatted TXT from the ebook's ordered section trees.
use ebook_rs::{DomNode, EbookDomTree};
use std::{io::Write, path::Path};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextFormatting {
    #[default]
    Plain,
    Markdown,
    Textile,
}
#[derive(Default, Debug)]
pub struct TextOptions {
    pub formatting: TextFormatting,
    pub keep_links: bool,
    pub keep_image_references: bool,
    pub use_alt_text_for_images: bool,
    pub unsmarten_punctuation: bool,
}

struct Render<'a> {
    options: &'a TextOptions,
    list: Vec<(char, usize)>,
    in_quote: bool,
    in_list_item: bool,
    pre: bool,
}
impl Render<'_> {
    fn nodes(&mut self, nodes: &[DomNode]) -> String {
        let mut text = String::new();
        for n in nodes {
            text.push_str(&self.node(n));
        }
        text
    }
    fn node(&mut self, node: &DomNode) -> String {
        let textile = self.options.formatting == TextFormatting::Textile;
        let DomNode::Element {
            tag_name,
            attributes,
            children,
        } = node
        else {
            if let DomNode::Text(text) = node {
                let decoded = ebook_rs::decode_html_entities(text);
                if self.pre {
                    return decoded;
                }
                let mut s = String::new();
                for c in decoded.chars() {
                    if c.is_whitespace() {
                        if !s.ends_with(' ') {
                            s.push(' ');
                        }
                    } else {
                        s.push(c);
                    }
                }
                return s;
            }
            return String::new();
        };
        let attr = |name: &str| attributes.get(name).map(|s| s.as_str()).unwrap_or("");
        let tag = tag_name.as_str();
        if matches!(tag, "head" | "script" | "style" | "title" | "svg" | "math")
            || attributes.contains_key("hidden")
        {
            return String::new();
        }
        match tag {
            "ul" | "ol" => {
                self.list.push((if tag == "ul" { '*' } else { '#' }, 0));
                let content = self.nodes(children);
                self.list.pop();
                if self.list.is_empty() {
                    format!("\n\n{}\n\n", content.trim_matches('\n'))
                } else {
                    format!("\n{}", content.trim_matches('\n'))
                }
            }
            "li" => {
                let nesting = self.list.len();
                let marker = if textile {
                    self.list.iter().map(|x| x.0).collect()
                } else {
                    let (kind, count) = self
                        .list
                        .last_mut()
                        .map(|(kind, i)| {
                            *i += 1;
                            (*kind, *i)
                        })
                        .unwrap_or(('*', 1));
                    let bullet = if kind == '#' {
                        format!("{count}.")
                    } else {
                        "+".into()
                    };
                    format!("{}{bullet}", "    ".repeat(nesting.saturating_sub(1)))
                };
                let old = std::mem::replace(&mut self.in_list_item, true);
                let content = self.nodes(children);
                self.in_list_item = old;
                format!("\n{marker} {}", content.trim())
            }
            "blockquote" => {
                let old = std::mem::replace(&mut self.in_quote, true);
                let content = self.nodes(children);
                self.in_quote = old;
                if textile {
                    format!("\n\nbq. {}\n\n", content.trim())
                } else {
                    format!(
                        "\n\n{}\n\n",
                        content
                            .trim()
                            .lines()
                            .map(|s| format!("> {s}"))
                            .collect::<Vec<_>>()
                            .join("\n")
                    )
                }
            }
            "pre" => {
                let old = std::mem::replace(&mut self.pre, true);
                let content = self.nodes(children);
                self.pre = old;
                if textile {
                    format!("\n\npre. {}\n\n", content.trim_matches('\n'))
                } else {
                    format!(
                        "\n\n{}\n\n",
                        content
                            .trim_matches('\n')
                            .lines()
                            .map(|s| format!("    {s}"))
                            .collect::<Vec<_>>()
                            .join("\n")
                    )
                }
            }
            "img" => {
                let alt = attr("alt");
                let src = attr("src");
                if self.options.keep_image_references && !src.is_empty() {
                    if textile {
                        if alt.is_empty() {
                            format!("!{src}!")
                        } else {
                            format!("!{src}({alt})!")
                        }
                    } else {
                        format!("![{alt}]({src})")
                    }
                } else if self.options.use_alt_text_for_images && !alt.is_empty() {
                    if textile {
                        format!("!({alt})!")
                    } else {
                        format!("![{alt}]()")
                    }
                } else {
                    String::new()
                }
            }
            "tr" => {
                let mut line = String::from("\n ");
                for c in children.iter().filter(|c|matches!(c,DomNode::Element{tag_name,..} if matches!(tag_name.as_str(),"td"|"th"))){
                    line.push_str(&self.node(c));
                }
                if textile {
                    line.push('|');
                }
                line
            }
            "br" => "\n".into(),
            "hr" => "\n\n***\n\n".into(),
            _ => {
                let content = self.nodes(children);
                let trim = content.trim();
                if trim.is_empty() {
                    return content;
                }
                let style = attr("style")
                    .split(';')
                    .filter_map(|s| s.split_once(':'))
                    .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_ascii_lowercase()))
                    .collect::<std::collections::BTreeMap<_, _>>();
                let mark = match tag {
                    "b" | "strong" => {
                        if textile {
                            "*"
                        } else {
                            "**"
                        }
                    }
                    "em" | "i" => {
                        if textile {
                            "_"
                        } else {
                            "*"
                        }
                    }
                    "code" if !self.pre => {
                        if textile {
                            "@"
                        } else {
                            "`"
                        }
                    }
                    "ins" if textile => "+",
                    "del" | "s" | "strike" if textile => "-",
                    "sup" if textile => "^",
                    "sub" if textile => "~",
                    "cite" if textile => "??",
                    _ if style.get("font-weight").is_some_and(|v| {
                        matches!(v.as_str(), "bold" | "bolder" | "700" | "800" | "900")
                    }) =>
                    {
                        if textile {
                            "*"
                        } else {
                            "**"
                        }
                    }
                    _ if style.get("font-style").is_some_and(|v| v == "italic") => {
                        if textile {
                            "_"
                        } else {
                            "*"
                        }
                    }
                    _ => "",
                };
                if !mark.is_empty() {
                    format!("{mark}{content}{mark}")
                } else {
                    match tag {
                        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                            let level = usize::from(tag.as_bytes()[1] - b'0');
                            let prefix = if textile {
                                tag.to_owned() + "."
                            } else {
                                "#".repeat(level)
                            };
                            format!("\n\n{prefix} {trim}\n\n")
                        }
                        "p" => {
                            if self.in_quote || self.in_list_item {
                                format!("{trim}\n")
                            } else {
                                format!("\n\n{}{trim}\n\n", if textile { "p. " } else { "" })
                            }
                        }
                        "a" if self.options.keep_links && !attr("href").is_empty() => {
                            if textile {
                                format!(r#""{trim}":{}"#, attr("href"))
                            } else if attr("href").contains("://") {
                                format!("[{trim}]({})", attr("href"))
                            } else {
                                content
                            }
                        }
                        "div" | "section" | "article" => format!("\n\n{trim}\n\n"),
                        "table" => format!("\n\n{trim}\n\n"),
                        "td" | "th" if textile => {
                            format!("|{}{trim} ", if tag == "th" { "_. " } else { "" })
                        }
                        "td" | "th" => format!("{trim} "),
                        _ => content,
                    }
                }
            }
        }
    }
}
fn unsmarten_common(text: String) -> String {
    text.replace(['‘', '’'], "'")
        .replace(['“', '”'], "\"")
        .replace('—', "---")
        .replace('–', "--")
        .replace('…', "...")
}
/// Render the Markdown-style plain text that FictionBook stores in its annotation.
pub(crate) fn annotation(html: &str) -> String {
    let settings = TextOptions {
        formatting: TextFormatting::Markdown,
        keep_links: true,
        keep_image_references: true,
        use_alt_text_for_images: true,
        ..Default::default()
    };
    let mut renderer = Render {
        options: &settings,
        list: Vec::new(),
        in_quote: false,
        in_list_item: false,
        pre: false,
    };
    renderer.nodes(&EbookDomTree::parse(html).root_nodes)
}
pub fn convert_text(
    source: &Path,
    destination: &Path,
    options: &TextOptions,
) -> Result<(), String> {
    let format = super::format(source)?;
    let book = super::open_book(source, &format)?;
    let mut text = if options.formatting == TextFormatting::Plain {
        super::legacy::plain_text(&book)?
    } else {
        let mut renderer = Render {
            options,
            list: vec![],
            in_quote: false,
            in_list_item: false,
            pre: false,
        };
        let mut sections = vec![];
        for (i, _) in book.spine().iter().enumerate() {
            let section = book.load_section_lazy(i).map_err(|e| e.to_string())?;
            let html = EbookDomTree::parse(&section.raw_html);
            let content = renderer.nodes(&html.root_nodes);
            let clean = content
                .lines()
                .map(str::trim_end)
                .collect::<Vec<_>>()
                .join("\n");
            let mut clean = clean.trim().to_owned();
            while clean.contains("\n\n\n") {
                clean = clean.replace("\n\n\n", "\n\n");
            }
            if !clean.is_empty() {
                sections.push(clean);
            }
        }
        sections.join("\n\n") + "\n"
    };
    if options.unsmarten_punctuation {
        text = if options.formatting == TextFormatting::Textile {
            textile_punctuation::port::unsmarten(text)?
        } else {
            unsmarten_common(text)
        };
    }
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut stage = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    stage
        .write_all(text.as_bytes())
        .and_then(|_| stage.flush())
        .map_err(|e| e.to_string())?;
    stage.persist(destination).map_err(|e| e.to_string())?;
    Ok(())
}
