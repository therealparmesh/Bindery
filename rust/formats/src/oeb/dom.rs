//! Lightweight mutable XML/XHTML DOM built on `roxmltree` for OEB transforms.

use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    Element(Element),
    Text(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Element {
    pub tag: String,
    pub ns: Option<String>,
    /// Ordered attributes as `(name, value)` preserving insertion order.
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
}

impl Element {
    pub fn new(tag: impl Into<String>) -> Self {
        Self {
            tag: tag.into(),
            ns: Some("http://www.w3.org/1999/xhtml".into()),
            attrs: Vec::new(),
            children: Vec::new(),
        }
    }

    pub fn local_name(&self) -> &str {
        self.tag
            .rsplit_once(':')
            .map_or(self.tag.as_str(), |(_, n)| n)
    }

    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn set_attr(&mut self, name: impl Into<String>, value: impl Into<String>) {
        let name = name.into();
        let value = value.into();
        if let Some((_, v)) = self.attrs.iter_mut().find(|(k, _)| *k == name) {
            *v = value;
        } else {
            self.attrs.push((name, value));
        }
    }

    pub fn remove_attr(&mut self, name: &str) -> Option<String> {
        self.attrs
            .iter()
            .position(|(k, _)| k == name)
            .map(|i| self.attrs.remove(i).1)
    }

    pub fn text_content(&self) -> String {
        let mut out = String::new();
        self.collect_text(&mut out);
        out
    }

    fn collect_text(&self, out: &mut String) {
        for child in &self.children {
            match child {
                Node::Text(t) => out.push_str(t),
                Node::Element(el) => el.collect_text(out),
            }
        }
    }

    pub fn has_descendant_tag(&self, names: &[&str]) -> bool {
        for child in &self.children {
            if let Node::Element(el) = child
                && (names.contains(&el.local_name()) || el.has_descendant_tag(names))
            {
                return true;
            }
        }
        false
    }

    pub fn find_child_mut(&mut self, local: &str) -> Option<&mut Element> {
        for child in &mut self.children {
            if let Node::Element(el) = child
                && el.local_name().eq_ignore_ascii_case(local)
            {
                return Some(el);
            }
        }
        None
    }

    pub fn find_child(&self, local: &str) -> Option<&Element> {
        for child in &self.children {
            if let Node::Element(el) = child
                && el.local_name().eq_ignore_ascii_case(local)
            {
                return Some(el);
            }
        }
        None
    }

    pub fn to_xml(&self) -> String {
        let mut out = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n");
        let mut ns_declared = BTreeMap::new();
        self.write_xml(&mut out, &mut ns_declared, true);
        out
    }

    fn write_xml(&self, out: &mut String, ns_declared: &mut BTreeMap<String, String>, root: bool) {
        out.push('<');
        out.push_str(&self.tag);
        if root
            && let Some(ns) = &self.ns
            && !self.attrs.iter().any(|(k, _)| k == "xmlns")
        {
            out.push_str(" xmlns=\"");
            push_escaped_attr(out, ns);
            out.push('"');
            ns_declared.insert(String::new(), ns.clone());
        }
        for (k, v) in &self.attrs {
            out.push(' ');
            out.push_str(k);
            out.push_str("=\"");
            push_escaped_attr(out, v);
            out.push('"');
        }
        let void_html = matches!(
            self.local_name(),
            "area"
                | "base"
                | "br"
                | "col"
                | "embed"
                | "hr"
                | "img"
                | "input"
                | "link"
                | "meta"
                | "param"
                | "source"
                | "track"
                | "wbr"
        );
        if self.children.is_empty() && void_html {
            out.push_str("/>");
            return;
        }
        out.push('>');
        for child in &self.children {
            match child {
                Node::Text(t) => push_escaped_text(out, t),
                Node::Element(el) => el.write_xml(out, ns_declared, false),
            }
        }
        out.push_str("</");
        out.push_str(&self.tag);
        out.push('>');
    }
}

fn push_escaped_text(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

fn push_escaped_attr(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
}

pub fn parse_xml(xml: &str) -> Result<Element, String> {
    let opt = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let doc = roxmltree::Document::parse_with_options(xml, opt)
        .map_err(|e| format!("XML parse error: {e}"))?;
    let empty_ns = BTreeMap::new();
    Ok(convert_element(doc.root_element(), &empty_ns))
}

fn convert_element(
    node: roxmltree::Node<'_, '_>,
    parent_ns: &BTreeMap<Option<String>, String>,
) -> Element {
    let name = node.tag_name().name();
    let ns = node.tag_name().namespace().map(str::to_owned);
    let mut attrs = Vec::new();
    let mut current_ns = parent_ns.clone();
    for nsd in node.namespaces() {
        let key = nsd.name().map(str::to_owned);
        if parent_ns.get(&key).map(String::as_str) != Some(nsd.uri()) {
            match nsd.name() {
                None => attrs.push(("xmlns".into(), nsd.uri().into())),
                Some(p) => attrs.push((format!("xmlns:{p}"), nsd.uri().into())),
            }
            current_ns.insert(key, nsd.uri().into());
        }
    }
    let default_ns = current_ns.get(&None).map(String::as_str);
    let tag = if ns.is_none() || ns.as_deref() == default_ns {
        name.to_owned()
    } else {
        match node.lookup_prefix(ns.as_deref().unwrap_or("")) {
            Some(p) if !p.is_empty() => format!("{p}:{name}"),
            _ => name.to_owned(),
        }
    };
    for a in node.attributes() {
        let aname = match a.namespace() {
            Some("http://www.w3.org/XML/1998/namespace") => format!("xml:{}", a.name()),
            Some(uri) => match node.lookup_prefix(uri) {
                Some(p) if !p.is_empty() => format!("{p}:{}", a.name()),
                _ => a.name().to_owned(),
            },
            None => a.name().to_owned(),
        };
        attrs.push((aname, a.value().to_owned()));
    }
    let mut children = Vec::new();
    for ch in node.children() {
        if ch.is_element() {
            children.push(Node::Element(convert_element(ch, &current_ns)));
        } else if ch.is_text()
            && let Some(t) = ch.text()
        {
            children.push(Node::Text(t.to_owned()));
        }
    }
    Element {
        tag,
        ns,
        attrs,
        children,
    }
}
