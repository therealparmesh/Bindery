use super::{
    Book, DocxNotes, HtmlNode, Model, Parts, R, Result, err,
    notes::{Notes, heading},
    resolve, tag, xml_escape,
};
use base64::Engine;
use roxmltree::Document;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Default)]
struct Style {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    vertical: &'static str,
}
#[derive(Clone, PartialEq)]
enum Destination {
    Bookmark(String),
    External(String),
}
#[derive(Clone, PartialEq)]
struct Link {
    destination: Destination,
    tooltip: Option<String>,
}
impl Link {
    fn element(&self) -> String {
        let tooltip = self
            .tooltip
            .as_deref()
            .map(|s| format!(r#" w:tooltip="{}""#, xml_escape(s)))
            .unwrap_or_default();
        match &self.destination {
            Destination::Bookmark(id) => format!(r#"<w:hyperlink w:anchor="{id}"{tooltip}>"#),
            Destination::External(id) => format!(r#"<w:hyperlink r:id="{id}"{tooltip}>"#),
        }
    }
}
struct Picture<'a> {
    data: &'a [u8],
    drawing: String,
    rid: String,
    target: String,
}
pub(super) struct Renderer<'m, 'a> {
    model: &'m Model<'a>,
    notes: &'m Notes<'a>,
    mode: DocxNotes,
    book: &'m Book,
    pictures: Vec<Picture<'m>>,
    pub blocks: String,
    runs: String,
    pstyle: String,
    pub relationships: String,
    rel_ids: HashMap<String, String>,
    linked_images: HashSet<String>,
    link: Option<Link>,
    open_link: Option<Link>,
    current_note: Option<HtmlNode<'a>>,
    content: bool,
    space: bool,
    style: Style,
}
impl<'m, 'a> Renderer<'m, 'a> {
    pub(super) fn new(
        model: &'m Model<'a>,
        notes: &'m Notes<'a>,
        mode: DocxNotes,
        book: &'m Book,
        parts: &'m Parts,
        old: &str,
    ) -> Result<Self> {
        let d = Document::parse(old).map_err(err)?;
        let rel = std::str::from_utf8(&parts["word/_rels/document.xml.rels"]).map_err(err)?;
        let rels = Document::parse(rel).map_err(err)?;
        let mut pictures = Vec::new();
        for n in d.descendants().filter(|&n| tag(n) == "drawing") {
            let Some(rid) = n
                .descendants()
                .find(|&n| tag(n) == "blip")
                .and_then(|n| n.attribute((R, "embed")))
            else {
                continue;
            };
            let Some(target) = rels
                .descendants()
                .find(|n| n.attribute("Id") == Some(rid))
                .and_then(|n| n.attribute("Target"))
            else {
                continue;
            };
            if let Some(data) = parts.get(&format!("word/{target}")) {
                pictures.push(Picture {
                    data,
                    drawing: old[n.range()].into(),
                    rid: rid.into(),
                    target: target.into(),
                })
            }
        }
        Ok(Self {
            model,
            notes,
            mode,
            book,
            pictures,
            blocks: String::new(),
            runs: String::new(),
            pstyle: String::new(),
            relationships: String::new(),
            rel_ids: HashMap::new(),
            linked_images: HashSet::new(),
            link: None,
            open_link: None,
            current_note: None,
            content: false,
            space: false,
            style: Style::default(),
        })
    }
    pub(super) fn flush(&mut self) {
        self.close_link();
        if !self.content && !self.runs.is_empty() && !self.runs.contains("<w:r>") {
            self.pstyle.clear();
            return;
        }
        if !self.runs.is_empty() {
            self.blocks.push_str("<w:p>");
            self.blocks.push_str(&self.pstyle);
            self.blocks.push_str(&self.runs);
            self.blocks.push_str("</w:p>");
        }
        self.runs.clear();
        self.pstyle.clear();
        self.space = false;
        self.content = false;
    }
    fn close_link(&mut self) {
        if self.open_link.take().is_some() {
            self.runs.push_str("</w:hyperlink>");
        }
    }
    fn run(&mut self, xml: &str) {
        if self.link != self.open_link {
            self.close_link();
            if let Some(link) = &self.link {
                self.runs.push_str(&link.element());
                self.open_link = Some(link.clone());
            }
        }
        self.runs.push_str(xml);
    }
    fn text(&mut self, raw: &str) {
        let mut buf = String::new();
        for c in raw.chars() {
            if matches!(c, ' ' | '\n' | '\t' | '\r') {
                if self.content && !self.space {
                    buf.push(' ');
                    self.space = true;
                }
            } else {
                buf.push(c);
                self.content = true;
                self.space = false;
            }
        }
        if buf.is_empty() {
            return;
        }
        let mut properties = String::new();
        for (enabled, xml) in [
            (self.style.bold, "<w:b/>"),
            (self.style.italic, "<w:i/>"),
            (self.style.underline, r#"<w:u w:val="single"/>"#),
            (self.style.strike, "<w:strike/>"),
        ] {
            if enabled {
                properties.push_str(xml)
            }
        }
        if !self.style.vertical.is_empty() {
            properties.push_str(&format!("<w:vertAlign w:val=\"{}\"/>", self.style.vertical));
        }
        if self.link.is_some() {
            properties.push_str(r#"<w:color w:val="0563C1"/><w:u w:val="single"/>"#);
        }
        if !properties.is_empty() {
            properties = format!("<w:rPr>{properties}</w:rPr>")
        }
        self.run(&format!(
            r#"<w:r>{properties}<w:t xml:space="preserve">{}</w:t></w:r>"#,
            xml_escape(&buf)
        ));
    }
    fn hyperlink_id(&mut self, url: &str) -> String {
        if let Some(id) = self.rel_ids.get(url) {
            return id.clone();
        }
        let id = format!("rCalibreLink{}", self.rel_ids.len() + 1);
        self.relationships.push_str(&format!(
            r#"<Relationship Id="{id}" Type="{R}/hyperlink" Target="{}" TargetMode="External"/>"#,
            xml_escape(url)
        ));
        self.rel_ids.insert(url.into(), id.clone());
        id
    }
    fn link_for(&mut self, n: HtmlNode<'a>) -> Option<Link> {
        let destination = if let Some(target) = self.model.destination(n) {
            if self.notes.skip.contains(&target) && !self.notes.items.contains(&target) {
                return None;
            }
            Destination::Bookmark(format!("_Calibre{}", self.model.marks[&target]))
        } else {
            let url = n.attribute("href")?;
            if !url.contains(':') && !url.starts_with("//") {
                return None;
            }
            Destination::External(self.hyperlink_id(url))
        };
        Some(Link {
            destination,
            tooltip: n.attribute("title").map(str::to_owned),
        })
    }
    fn reference(&mut self, id: usize, first: bool) {
        self.close_link();
        let style = self.mode.style();
        let kind = self.mode.kind();
        let mark = self.model.marks.len() + id;
        if first {
            self.runs.push_str(&format!(r#"<w:bookmarkStart w:id="{mark}" w:name="_RefNote{id}"/><w:r><w:rPr><w:rStyle w:val="{style}"/></w:rPr><w:{kind}Reference w:id="{id}"/></w:r><w:bookmarkEnd w:id="{mark}"/>"#));
        } else {
            self.runs.push_str(&format!(r#"<w:fldSimple w:instr=" NOTEREF _RefNote{id} \f \h "><w:r><w:rPr><w:rStyle w:val="{style}"/></w:rPr><w:t>{id}</w:t></w:r></w:fldSimple>"#));
        }
        self.content = true;
        self.space = false;
    }
    fn picture(&mut self, n: HtmlNode<'a>) {
        let path = &self.model.paths[self.model.index(n)];
        let href = n
            .attribute("src")
            .or(n.attribute("href"))
            .or(n.attribute(("http://www.w3.org/1999/xlink", "href")));
        let embedded = href
            .and_then(|v| v.strip_prefix("data:"))
            .and_then(|v| v.split_once(','))
            .filter(|(meta, _)| meta.split(';').any(|p| p.eq_ignore_ascii_case("base64")))
            .and_then(|(_, bytes)| {
                let encoded: Vec<_> = bytes.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
                base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .ok()
            });
        let data = href
            .and_then(|h| resolve(path, h))
            .and_then(|p| self.book.archive().read_bytes_ref(&p).ok())
            .or(embedded.as_deref());
        if let Some(position) = self.pictures.iter().position(|p| Some(p.data) == data) {
            // Each original drawing has its own Word drawing ID even when images share bytes.
            let picture = self.pictures.remove(position);
            if self.current_note.is_some() && self.linked_images.insert(picture.rid.clone()) {
                self.relationships.push_str(&format!(
                    r#"<Relationship Id="{}" Type="{R}/image" Target="{}"/>"#,
                    xml_escape(&picture.rid),
                    xml_escape(&picture.target)
                ));
            }
            // These generated drawings are inline; Word wraps the image run in the
            // same hyperlink as its neighboring text. Floating drawings instead
            // store links on the drawing properties when importing Word input.
            self.run(&format!("<w:r>{}</w:r>", picture.drawing));
            self.content = true;
        } else if let Some(alt) = n.attribute("alt") {
            self.text(alt);
        }
    }
    pub(super) fn note(&mut self, n: HtmlNode<'a>) {
        if self.current_note.is_none() {
            self.rel_ids.clear();
        }
        self.current_note = Some(n);
        self.render(n);
        self.flush();
        if self.blocks.is_empty() {
            self.blocks.push_str("<w:p></w:p>");
        }
        if !self.blocks.starts_with("<w:p>") {
            self.blocks.insert_str(0, "<w:p></w:p>");
        }
        let p = 0;
        let mut pos = p + 5;
        if self
            .blocks
            .get(pos..)
            .is_some_and(|s| s.starts_with("<w:pPr>"))
            && let Some(end) = self.blocks[pos..].find("</w:pPr>")
        {
            pos += end + 8;
        }
        self.blocks.insert_str(pos,&format!(r#"<w:r><w:rPr><w:rStyle w:val="{}"/></w:rPr><w:{}Ref/></w:r><w:r><w:t xml:space="preserve"> </w:t></w:r>"#,self.mode.style(),self.mode.kind()));
    }
    pub(super) fn render(&mut self, n: HtmlNode<'a>) {
        if self.notes.skip.contains(&n) && self.current_note != Some(n) {
            return;
        }
        if n.is_text() {
            self.text(
                self.notes
                    .words
                    .get(&n)
                    .map(String::as_str)
                    .or(n.text())
                    .unwrap_or(""),
            );
            return;
        }
        let t = tag(n);
        if !n.is_element()
            || matches!(t, "head" | "style" | "script" | "title" | "noscript")
            || self.model.hidden(n)
        {
            return;
        }
        let block = heading(n)
            || matches!(
                t,
                "p" | "div"
                    | "section"
                    | "aside"
                    | "article"
                    | "li"
                    | "ul"
                    | "ol"
                    | "dt"
                    | "dd"
                    | "figure"
                    | "figcaption"
                    | "blockquote"
                    | "body"
                    | "table"
                    | "tr"
                    | "td"
                    | "th"
            );
        if block {
            self.flush();
        }
        let start = self.blocks.len();
        match t {
            "table" => {
                let cols = table_column_count(n);
                let col_w = (9360 / cols).max(720);
                self.blocks.push_str(
                    "<w:tbl><w:tblPr><w:tblW w:w=\"0\" w:type=\"auto\"/></w:tblPr><w:tblGrid>",
                );
                for _ in 0..cols {
                    self.blocks
                        .push_str(&format!(r#"<w:gridCol w:w="{col_w}"/>"#));
                }
                self.blocks.push_str("</w:tblGrid>");
            }
            "tr" => self.blocks.push_str("<w:tr>"),
            "td" | "th" => self.blocks.push_str("<w:tc>"),
            _ => {}
        }
        if heading(n) {
            self.pstyle = format!(r#"<w:pPr><w:pStyle w:val="Heading{}"/></w:pPr>"#, &t[1..]);
        }
        if let Some(mark) = self.model.marks.get(&n) {
            self.close_link();
            self.runs.push_str(&format!(r#"<w:bookmarkStart w:id="{mark}" w:name="_Calibre{mark}"/><w:bookmarkEnd w:id="{mark}"/>"#));
        }
        if let Some(&(id, first)) = self.notes.refs.get(&n) {
            self.reference(id, first);
            return;
        }
        let old_style = self.style.clone();
        let old_link = self.link.clone();
        self.style.bold |= matches!(t, "b" | "strong" | "th")
            || heading(n)
            || self
                .model
                .has_style(n, "font-weight", &["bold", "700", "800", "900"]);
        self.style.italic |= matches!(t, "i" | "em")
            || self
                .model
                .has_style(n, "font-style", &["italic", "oblique"]);
        self.style.underline |= t == "u";
        self.style.strike |= matches!(t, "s" | "del" | "strike");
        match t {
            "sup" => self.style.vertical = "superscript",
            "sub" => self.style.vertical = "subscript",
            "a" => self.link = self.link_for(n),
            _ => {}
        }
        match t {
            "img" | "image" => self.picture(n),
            "br" => {
                self.run("<w:r><w:br/></w:r>");
                self.space = false;
            }
            _ => {
                if t == "li" && self.current_note != Some(n) {
                    self.text("• ");
                }
                for child in n.children() {
                    self.render(child);
                }
            }
        }
        self.style = old_style;
        self.link = old_link;
        if block {
            self.flush();
        }
        match t {
            "table" => self.blocks.push_str("</w:tbl>"),
            "tr" => self.blocks.push_str("</w:tr>"),
            "td" | "th" => {
                if &self.blocks[start..] == "<w:tc>" || self.blocks.ends_with("</w:tbl>") {
                    self.blocks.push_str("<w:p/>");
                }
                self.blocks.push_str("</w:tc>");
            }
            _ => {}
        }
    }
}

fn table_column_count(table: HtmlNode<'_>) -> usize {
    fn walk_rows(node: HtmlNode<'_>, max_cols: &mut usize) {
        for child in node.children().filter(|c| c.is_element()) {
            match tag(child) {
                "table" => {}
                "tr" => {
                    let mut cols = 0usize;
                    for cell in child.children().filter(|c| c.is_element()) {
                        if matches!(tag(cell), "td" | "th") {
                            let span = cell
                                .attribute("colspan")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                                .filter(|&n| n > 0)
                                .unwrap_or(1);
                            cols += span;
                        }
                    }
                    *max_cols = (*max_cols).max(cols);
                }
                _ => walk_rows(child, max_cols),
            }
        }
    }
    let mut max_cols = 0usize;
    walk_rows(table, &mut max_cols);
    max_cols.max(1)
}
