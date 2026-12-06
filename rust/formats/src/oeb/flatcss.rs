//! Faithful Rust port of Calibre 9.20's `oeb/transforms/flatcss.py` and `normalize_css.py`.

use super::{
    PipelineOptions,
    dom::{Element, Node},
};
use std::collections::{BTreeMap, BTreeSet};

pub const DEFAULT_FBASE: f64 = 12.0;
pub const DEFAULT_FKEY: &[f64] = &[5.0, 7.0, 9.0, 12.0, 13.5, 17.0, 20.0, 22.0, 24.0];
const EDGES: &[&str] = &["top", "right", "bottom", "left"];
const BORDER_PROPS: &[&str] = &["color", "style", "width"];

/// Exact port of `calibre.ebooks.oeb.transforms.flatcss.KeyMapper`.
#[derive(Clone, Debug)]
pub struct KeyMapper {
    sbase: f64,
    dprop: Vec<(f64, f64)>,
}

impl KeyMapper {
    pub fn new(sbase: f64, dbase: f64, dkey: &[f64]) -> Self {
        let dprop = dkey.iter().map(|&x| (Self::relate(x, dbase), x)).collect();
        Self { sbase, dprop }
    }

    pub fn relate(size: f64, base: f64) -> f64 {
        if size == 0.0 {
            return base;
        }
        if (size - base).abs() < 0.1 {
            return 0.0;
        }
        let sign = if size < base { -1.0 } else { 1.0 };
        let endp = if size < base { 0.0 } else { 36.0 };
        let mut diff = ((base - size).abs() * 3.0) + ((36.0 - size) / 100.0);
        let mut logb = (base - endp).abs();
        if logb == 1.0 {
            logb = 1.1;
        }
        if diff <= 0.0 || logb <= 0.0 {
            if diff < 0.0 {
                return 0.0;
            }
            if logb == 0.0 {
                logb = 1e-6;
            }
            if diff == 0.0 {
                diff = 1e-6;
            }
        }
        sign * (diff.ln() / logb.ln())
    }

    pub fn map(&self, ssize: f64) -> f64 {
        let prop = Self::relate(ssize, self.sbase);
        self.dprop
            .iter()
            .copied()
            .min_by(|(p1, s1), (p2, s2)| {
                let d1 = (prop - *p1).abs();
                let d2 = (prop - *p2).abs();
                d1.total_cmp(&d2).then_with(|| s1.total_cmp(s2))
            })
            .map_or(ssize, |(_, s)| s)
    }
}

/// Exact port of `calibre.ebooks.oeb.transforms.flatcss.ScaleMapper`.
#[derive(Clone, Debug)]
pub struct ScaleMapper {
    dscale: f64,
}

impl ScaleMapper {
    pub fn new(sbase: f64, dbase: f64) -> Self {
        Self {
            dscale: dbase / sbase,
        }
    }

    pub fn map(&self, ssize: f64) -> f64 {
        ssize * self.dscale
    }
}

#[derive(Clone, Debug)]
pub enum FontMapper {
    Key(KeyMapper),
    Scale(ScaleMapper),
    Null,
}

impl FontMapper {
    pub fn new(sbase: Option<f64>, dbase: Option<f64>, dkey: Option<&[f64]>) -> Self {
        match (sbase, dbase, dkey) {
            (Some(s), Some(d), Some(k)) if s > 0.0 && d > 0.0 && !k.is_empty() => {
                Self::Key(KeyMapper::new(s, d, k))
            }
            (Some(s), Some(d), _) if s > 0.0 && d > 0.0 => Self::Scale(ScaleMapper::new(s, d)),
            _ => Self::Null,
        }
    }

    pub fn map(&self, ssize: f64) -> f64 {
        match self {
            Self::Key(k) => k.map(ssize),
            Self::Scale(s) => s.map(ssize),
            Self::Null => ssize,
        }
    }
}

/// Exact port of `calibre.ebooks.oeb.transforms.flatcss.html_attribute_color`.
pub fn html_attribute_color(raw: &str) -> Option<String> {
    let val = raw.trim();
    if val.is_empty() {
        return None;
    }
    if is_css_color(val) {
        return Some(val.to_owned());
    }
    if (val.len() == 3 || val.len() == 6) && val.bytes().all(|b| b.is_ascii_hexdigit()) {
        let with_hash = format!("#{val}");
        if is_css_color(&with_hash) {
            return Some(with_hash);
        }
    }
    None
}

fn is_css_color(val: &str) -> bool {
    let trimmed = val.trim();
    if let Some(hex) = trimmed.strip_prefix('#') {
        return matches!(hex.len(), 3 | 4 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    if is_named_css_color(&trimmed.to_ascii_lowercase()) {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    for prefix in ["rgb(", "rgba(", "hsl(", "hsla("] {
        if let Some(inner) = lower.strip_prefix(prefix).and_then(|s| s.strip_suffix(')')) {
            let nums: Vec<&str> = inner
                .split(|c: char| c == ',' || c == '/' || c.is_whitespace())
                .filter(|s| !s.is_empty())
                .collect();
            return matches!(nums.len(), 3 | 4)
                && nums.iter().all(|tok| {
                    let s = tok.strip_suffix('%').unwrap_or(tok);
                    s.parse::<f64>().is_ok()
                });
        }
    }
    false
}

fn is_named_css_color(name: &str) -> bool {
    matches!(
        name,
        "transparent"
            | "currentcolor"
            | "aliceblue"
            | "antiquewhite"
            | "aqua"
            | "aquamarine"
            | "azure"
            | "beige"
            | "bisque"
            | "black"
            | "blanchedalmond"
            | "blue"
            | "blueviolet"
            | "brown"
            | "burlywood"
            | "cadetblue"
            | "chartreuse"
            | "chocolate"
            | "coral"
            | "cornflowerblue"
            | "cornsilk"
            | "crimson"
            | "cyan"
            | "darkblue"
            | "darkcyan"
            | "darkgoldenrod"
            | "darkgray"
            | "darkgreen"
            | "darkgrey"
            | "darkkhaki"
            | "darkmagenta"
            | "darkolivegreen"
            | "darkorange"
            | "darkorchid"
            | "darkred"
            | "darksalmon"
            | "darkseagreen"
            | "darkslateblue"
            | "darkslategray"
            | "darkslategrey"
            | "darkturquoise"
            | "darkviolet"
            | "deeppink"
            | "deepskyblue"
            | "dimgray"
            | "dimgrey"
            | "dodgerblue"
            | "firebrick"
            | "floralwhite"
            | "forestgreen"
            | "fuchsia"
            | "gainsboro"
            | "ghostwhite"
            | "gold"
            | "goldenrod"
            | "gray"
            | "green"
            | "greenyellow"
            | "grey"
            | "honeydew"
            | "hotpink"
            | "indianred"
            | "indigo"
            | "ivory"
            | "khaki"
            | "lavender"
            | "lavenderblush"
            | "lawngreen"
            | "lemonchiffon"
            | "lightblue"
            | "lightcoral"
            | "lightcyan"
            | "lightgoldenrodyellow"
            | "lightgray"
            | "lightgreen"
            | "lightgrey"
            | "lightpink"
            | "lightsalmon"
            | "lightseagreen"
            | "lightskyblue"
            | "lightslategray"
            | "lightslategrey"
            | "lightsteelblue"
            | "lightyellow"
            | "lime"
            | "limegreen"
            | "linen"
            | "magenta"
            | "maroon"
            | "mediumaquamarine"
            | "mediumblue"
            | "mediumorchid"
            | "mediumpurple"
            | "mediumseagreen"
            | "mediumslateblue"
            | "mediumspringgreen"
            | "mediumturquoise"
            | "mediumvioletred"
            | "midnightblue"
            | "mintcream"
            | "mistyrose"
            | "moccasin"
            | "navajowhite"
            | "navy"
            | "oldlace"
            | "olive"
            | "olivedrab"
            | "orange"
            | "orangered"
            | "orchid"
            | "palegoldenrod"
            | "palegreen"
            | "paleturquoise"
            | "palevioletred"
            | "papayawhip"
            | "peachpuff"
            | "peru"
            | "pink"
            | "plum"
            | "powderblue"
            | "purple"
            | "rebeccapurple"
            | "red"
            | "rosybrown"
            | "royalblue"
            | "saddlebrown"
            | "salmon"
            | "sandybrown"
            | "seagreen"
            | "seashell"
            | "sienna"
            | "silver"
            | "skyblue"
            | "slateblue"
            | "slategray"
            | "slategrey"
            | "snow"
            | "springgreen"
            | "steelblue"
            | "tan"
            | "teal"
            | "thistle"
            | "tomato"
            | "turquoise"
            | "violet"
            | "wheat"
            | "white"
            | "whitesmoke"
            | "yellow"
            | "yellowgreen"
    )
}

/// Exact port of `calibre.ebooks.oeb.normalize_css.normalize_filter_css`.
pub fn normalize_filter_css<'a>(props: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
    let mut ans = BTreeSet::new();
    for raw in props {
        let p = raw.trim().to_ascii_lowercase();
        if p.is_empty() {
            continue;
        }
        ans.insert(p.clone());
        expand_longhands(&p, &mut ans);
    }
    ans
}

fn expand_longhands(prop: &str, out: &mut BTreeSet<String>) {
    match prop {
        "font" => {
            for l in [
                "font-style",
                "font-variant",
                "font-weight",
                "font-stretch",
                "font-size",
                "line-height",
                "font-family",
            ] {
                out.insert(l.into());
            }
        }
        "margin" | "padding" => {
            for e in EDGES {
                out.insert(format!("{prop}-{e}"));
            }
        }
        "border" => {
            for e in EDGES {
                for b in BORDER_PROPS {
                    out.insert(format!("border-{e}-{b}"));
                }
            }
        }
        "border-top" | "border-right" | "border-bottom" | "border-left" => {
            for b in BORDER_PROPS {
                out.insert(format!("{prop}-{b}"));
            }
        }
        "border-color" | "border-style" | "border-width" => {
            let suffix = &prop["border-".len()..];
            for e in EDGES {
                out.insert(format!("border-{e}-{suffix}"));
            }
        }
        "list-style" => {
            for l in ["list-style-image", "list-style-position", "list-style-type"] {
                out.insert(l.into());
            }
        }
        "background" => {
            for l in [
                "background-color",
                "background-image",
                "background-repeat",
                "background-attachment",
                "background-position",
            ] {
                out.insert(l.into());
            }
        }
        _ => {}
    }
}

#[derive(Clone, Debug)]
struct CssDecl {
    value: String,
    important: bool,
}

#[derive(Clone, Debug)]
struct CssRule {
    selectors: Vec<SimpleSelector>,
    decls: BTreeMap<String, CssDecl>,
    order: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Combinator {
    Descendant,
    Child,
    AdjacentSibling,
    GeneralSibling,
}

#[derive(Clone, Debug)]
struct SimpleSelector {
    tag: Option<String>,
    classes: Vec<String>,
    id: Option<String>,
    prev: Option<(Combinator, Box<SimpleSelector>)>,
}

impl SimpleSelector {
    fn parse(raw: &str) -> Option<Self> {
        if raw.contains(':') {
            return None;
        }
        let mut current: Option<SimpleSelector> = None;
        let mut pending_comb: Option<Combinator> = None;
        let mut tok = String::new();
        let mut saw_space = false;

        let flush_tok = |tok: &mut String,
                         current: &mut Option<SimpleSelector>,
                         pending_comb: &mut Option<Combinator>|
         -> Option<()> {
            if tok.is_empty() {
                return Some(());
            }
            let mut sel = parse_compound(tok)?;
            tok.clear();
            if let Some(prev) = current.take() {
                let comb = pending_comb.take().unwrap_or(Combinator::Descendant);
                sel.prev = Some((comb, Box::new(prev)));
            } else if pending_comb.is_some() {
                return None;
            }
            *current = Some(sel);
            Some(())
        };

        for ch in raw.chars() {
            match ch {
                '>' | '+' | '~' => {
                    flush_tok(&mut tok, &mut current, &mut pending_comb)?;
                    if current.is_none() || pending_comb.is_some() {
                        return None;
                    }
                    pending_comb = Some(match ch {
                        '>' => Combinator::Child,
                        '+' => Combinator::AdjacentSibling,
                        '~' => Combinator::GeneralSibling,
                        _ => unreachable!(),
                    });
                    saw_space = false;
                }
                c if c.is_whitespace() => {
                    if !tok.is_empty() {
                        flush_tok(&mut tok, &mut current, &mut pending_comb)?;
                        saw_space = true;
                    } else if current.is_some() {
                        saw_space = true;
                    }
                }
                _ => {
                    if saw_space && pending_comb.is_none() && current.is_some() {
                        pending_comb = Some(Combinator::Descendant);
                    }
                    saw_space = false;
                    tok.push(ch);
                }
            }
        }
        flush_tok(&mut tok, &mut current, &mut pending_comb)?;
        if pending_comb.is_some() {
            return None;
        }
        current
    }

    fn specificity(&self) -> (u32, u32, u32) {
        let mut s = (
            u32::from(self.id.is_some()),
            self.classes.len() as u32,
            u32::from(self.tag.as_deref().is_some_and(|t| t != "*")),
        );
        if let Some((_, anc)) = &self.prev {
            let a = anc.specificity();
            s.0 += a.0;
            s.1 += a.1;
            s.2 += a.2;
        }
        s
    }

    fn matches(
        &self,
        tag: &str,
        classes: &[&str],
        id: Option<&str>,
        ancestors: &[AncFrame],
        prev_siblings: &[NodeInfo],
    ) -> bool {
        if let Some(t) = &self.tag
            && t != "*"
            && !t.eq_ignore_ascii_case(tag)
        {
            return false;
        }
        if !self
            .classes
            .iter()
            .all(|c| classes.iter().any(|ec| ec == c))
        {
            return false;
        }
        if let Some(sid) = &self.id
            && id != Some(sid.as_str())
        {
            return false;
        }
        let Some((comb, prev_sel)) = &self.prev else {
            return true;
        };
        match comb {
            Combinator::Descendant => {
                for i in (0..ancestors.len()).rev() {
                    let frame = &ancestors[i];
                    let acls: Vec<&str> = frame.node.classes.iter().map(String::as_str).collect();
                    if prev_sel.matches(
                        &frame.node.tag,
                        &acls,
                        frame.node.id.as_deref(),
                        &ancestors[..i],
                        &frame.prev_siblings,
                    ) {
                        return true;
                    }
                }
                false
            }
            Combinator::Child => {
                let Some((parent, rest)) = ancestors.split_last() else {
                    return false;
                };
                let acls: Vec<&str> = parent.node.classes.iter().map(String::as_str).collect();
                prev_sel.matches(
                    &parent.node.tag,
                    &acls,
                    parent.node.id.as_deref(),
                    rest,
                    &parent.prev_siblings,
                )
            }
            Combinator::AdjacentSibling => {
                let Some((sib, rest)) = prev_siblings.split_last() else {
                    return false;
                };
                let scls: Vec<&str> = sib.classes.iter().map(String::as_str).collect();
                prev_sel.matches(&sib.tag, &scls, sib.id.as_deref(), ancestors, rest)
            }
            Combinator::GeneralSibling => {
                for i in (0..prev_siblings.len()).rev() {
                    let sib = &prev_siblings[i];
                    let scls: Vec<&str> = sib.classes.iter().map(String::as_str).collect();
                    if prev_sel.matches(
                        &sib.tag,
                        &scls,
                        sib.id.as_deref(),
                        ancestors,
                        &prev_siblings[..i],
                    ) {
                        return true;
                    }
                }
                false
            }
        }
    }
}

fn parse_compound(s: &str) -> Option<SimpleSelector> {
    let mut tag = None;
    let mut classes = Vec::new();
    let mut id = None;
    let mut rest = s;
    if let Some((before, after)) = rest.split_once('#') {
        rest = before;
        let mut segs = after.split('.');
        if let Some(id_part) = segs.next()
            && !id_part.is_empty()
        {
            id = Some(id_part.to_owned());
        }
        for c in segs {
            if !c.is_empty() {
                classes.push(c.to_owned());
            }
        }
    }
    if let Some((before, after)) = rest.split_once('.') {
        if !before.is_empty() {
            tag = Some(before.to_ascii_lowercase());
        }
        for c in after.split('.') {
            if !c.is_empty() {
                classes.push(c.to_owned());
            }
        }
    } else if !rest.is_empty() {
        tag = Some(rest.to_ascii_lowercase());
    }
    if tag.is_none() && classes.is_empty() && id.is_none() {
        return None;
    }
    Some(SimpleSelector {
        tag,
        classes,
        id,
        prev: None,
    })
}

#[derive(Clone, Debug)]
struct NodeInfo {
    tag: String,
    classes: Vec<String>,
    id: Option<String>,
}

#[derive(Clone, Debug)]
struct AncFrame {
    node: NodeInfo,
    prev_siblings: Vec<NodeInfo>,
}

fn split_declarations_safe(block: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut paren = 0usize;
    let mut quote: Option<u8> = None;
    let bytes = block.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 1;
            } else if b == q {
                quote = None;
            }
        } else {
            match b {
                b'"' | b'\'' => quote = Some(b),
                b'(' => paren += 1,
                b')' => paren = paren.saturating_sub(1),
                b';' if paren == 0 => {
                    parts.push(&block[start..i]);
                    start = i + 1;
                }
                _ => {}
            }
        }
        i += 1;
    }
    if start < block.len() {
        parts.push(&block[start..]);
    }
    parts
}

fn parse_declarations_rich(block: &str) -> BTreeMap<String, CssDecl> {
    let mut out = BTreeMap::new();
    for part in split_declarations_safe(block) {
        let Some((k, v)) = part.split_once(':') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let lower_v = v.to_ascii_lowercase();
        let important = lower_v.contains("!important");
        let clean = if important {
            // Strip case-insensitive !important token cleanly.
            let mut stripped = String::with_capacity(v.len());
            let mut rest = v;
            while let Some(pos) = rest.to_ascii_lowercase().find("!important") {
                stripped.push_str(&rest[..pos]);
                rest = &rest[pos + "!important".len()..];
            }
            stripped.push_str(rest);
            stripped
        } else {
            v.to_owned()
        };
        let val = clean.split_whitespace().collect::<Vec<_>>().join(" ");
        if key.is_empty() || val.is_empty() {
            continue;
        }
        insert_expanded_rich(&mut out, &key, &val, important);
    }
    out
}

pub(crate) fn parse_declarations(block: &str) -> BTreeMap<String, String> {
    parse_declarations_rich(block)
        .into_iter()
        .map(|(k, d)| (k, d.value))
        .collect()
}

fn split_css_value_tokens(val: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let bytes = val.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let start = i;
        let mut paren = 0usize;
        let mut quote: Option<u8> = None;
        while i < bytes.len() {
            let b = bytes[i];
            if let Some(q) = quote {
                if b == b'\\' {
                    i += 1;
                } else if b == q {
                    quote = None;
                }
            } else {
                match b {
                    b'"' | b'\'' => quote = Some(b),
                    b'(' => paren += 1,
                    b')' => paren = paren.saturating_sub(1),
                    c if c.is_ascii_whitespace() && paren == 0 => break,
                    _ => {}
                }
            }
            i += 1;
        }
        tokens.push(&val[start..i]);
    }
    tokens
}

fn is_border_style(tok: &str) -> bool {
    matches!(
        tok.to_ascii_lowercase().as_str(),
        "none"
            | "hidden"
            | "dotted"
            | "dashed"
            | "solid"
            | "double"
            | "groove"
            | "ridge"
            | "inset"
            | "outset"
    )
}

fn is_border_width(tok: &str) -> bool {
    let lower = tok.to_ascii_lowercase();
    if matches!(lower.as_str(), "thin" | "medium" | "thick") {
        return true;
    }
    if lower == "0" {
        return true;
    }
    let num = lower.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
    !num.is_empty() && num.parse::<f64>().is_ok()
}

fn is_font_size_token(tok: &str) -> bool {
    let size_part = tok.split('/').next().unwrap_or(tok);
    parse_length_pt(size_part, DEFAULT_FBASE).is_some()
}

fn insert_expanded_rich(
    out: &mut BTreeMap<String, CssDecl>,
    key: &str,
    val: &str,
    important: bool,
) {
    let put = |out: &mut BTreeMap<String, CssDecl>, k: String, v: String| {
        if out.get(&k).is_some_and(|cur| cur.important && !important) {
            return;
        }
        out.insert(
            k,
            CssDecl {
                value: v,
                important,
            },
        );
    };
    match key {
        "margin" | "padding" => {
            let parts: Vec<&str> = val.split_whitespace().collect();
            let edges = match parts.len() {
                1 => Some([parts[0], parts[0], parts[0], parts[0]]),
                2 => Some([parts[0], parts[1], parts[0], parts[1]]),
                3 => Some([parts[0], parts[1], parts[2], parts[1]]),
                4 => Some([parts[0], parts[1], parts[2], parts[3]]),
                _ => None,
            };
            if let Some(e) = edges {
                for (edge, v) in EDGES.iter().zip(e) {
                    put(out, format!("{key}-{edge}"), v.to_owned());
                }
            } else {
                put(out, key.to_owned(), val.to_owned());
            }
        }
        "font" => {
            let tokens = split_css_value_tokens(val);
            if let Some(size_idx) = tokens.iter().position(|t| is_font_size_token(t)) {
                let mut style = None;
                let mut variant = None;
                let mut weight = None;
                for &tok in &tokens[..size_idx] {
                    let low = tok.to_ascii_lowercase();
                    match low.as_str() {
                        "italic" | "oblique" => style = Some(low),
                        "small-caps" => variant = Some(low),
                        "bold" | "bolder" | "lighter" | "100" | "200" | "300" | "400" | "500"
                        | "600" | "700" | "800" | "900" => weight = Some(low),
                        "normal" => {}
                        _ => {}
                    }
                }
                if let Some(s) = style {
                    put(out, "font-style".into(), s);
                }
                if let Some(v) = variant {
                    put(out, "font-variant".into(), v);
                }
                if let Some(w) = weight {
                    put(out, "font-weight".into(), w);
                }
                let size_tok = tokens[size_idx];
                if let Some((sz, lh)) = size_tok.split_once('/') {
                    put(out, "font-size".into(), sz.to_owned());
                    if !lh.is_empty() {
                        put(out, "line-height".into(), lh.to_owned());
                    }
                } else {
                    put(out, "font-size".into(), size_tok.to_owned());
                }
                if size_idx + 1 < tokens.len() {
                    let family = tokens[size_idx + 1..].join(" ");
                    if !family.is_empty() {
                        put(out, "font-family".into(), family);
                    }
                }
            } else {
                put(out, key.to_owned(), val.to_owned());
            }
        }
        "border" | "border-top" | "border-right" | "border-bottom" | "border-left" => {
            let tokens = split_css_value_tokens(val);
            let mut width = None;
            let mut style = None;
            let mut color = None;
            for tok in tokens {
                if style.is_none() && is_border_style(tok) {
                    style = Some(tok.to_ascii_lowercase());
                } else if width.is_none() && is_border_width(tok) {
                    width = Some(tok.to_owned());
                } else if color.is_none() && is_css_color(tok) {
                    color = Some(tok.to_owned());
                }
            }
            if width.is_none() && style.is_none() && color.is_none() {
                put(out, key.to_owned(), val.to_owned());
            } else {
                let edges: &[&str] = if key == "border" {
                    EDGES
                } else {
                    &[&key["border-".len()..]]
                };
                for edge in edges {
                    if let Some(ref w) = width {
                        put(out, format!("border-{edge}-width"), w.clone());
                    }
                    if let Some(ref s) = style {
                        put(out, format!("border-{edge}-style"), s.clone());
                    }
                    if let Some(ref c) = color {
                        put(out, format!("border-{edge}-color"), c.clone());
                    }
                }
            }
        }
        "background" => {
            let tokens = split_css_value_tokens(val);
            let mut color = None;
            let mut image = None;
            let mut repeat = None;
            let mut attachment = None;
            let mut pos = Vec::new();
            for tok in tokens {
                let low = tok.to_ascii_lowercase();
                if image.is_none() && (low.starts_with("url(") || low == "none") {
                    image = Some(tok.to_owned());
                } else if repeat.is_none()
                    && matches!(
                        low.as_str(),
                        "repeat" | "repeat-x" | "repeat-y" | "no-repeat"
                    )
                {
                    repeat = Some(low);
                } else if attachment.is_none()
                    && matches!(low.as_str(), "scroll" | "fixed" | "local")
                {
                    attachment = Some(low);
                } else if color.is_none() && is_css_color(tok) {
                    color = Some(tok.to_owned());
                } else {
                    pos.push(tok);
                }
            }
            if color.is_none()
                && image.is_none()
                && repeat.is_none()
                && attachment.is_none()
                && pos.is_empty()
            {
                put(out, key.to_owned(), val.to_owned());
            } else {
                if let Some(c) = color {
                    put(out, "background-color".into(), c);
                }
                if let Some(img) = image {
                    put(out, "background-image".into(), img);
                }
                if let Some(r) = repeat {
                    put(out, "background-repeat".into(), r);
                }
                if let Some(a) = attachment {
                    put(out, "background-attachment".into(), a);
                }
                if !pos.is_empty() {
                    put(out, "background-position".into(), pos.join(" "));
                }
            }
        }
        "list-style" => {
            let tokens = split_css_value_tokens(val);
            let mut ltype = None;
            let mut lpos = None;
            let mut limg = None;
            for tok in tokens {
                let low = tok.to_ascii_lowercase();
                if limg.is_none() && low.starts_with("url(") {
                    limg = Some(tok.to_owned());
                } else if lpos.is_none() && matches!(low.as_str(), "inside" | "outside") {
                    lpos = Some(low);
                } else if ltype.is_none() {
                    ltype = Some(low);
                }
            }
            if ltype.is_none() && lpos.is_none() && limg.is_none() {
                put(out, key.to_owned(), val.to_owned());
            } else {
                if let Some(t) = ltype {
                    put(out, "list-style-type".into(), t);
                }
                if let Some(p) = lpos {
                    put(out, "list-style-position".into(), p);
                }
                if let Some(img) = limg {
                    put(out, "list-style-image".into(), img);
                }
            }
        }
        _ => put(out, key.to_owned(), val.to_owned()),
    }
}

fn strip_css_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        if let Some(end) = rest[start + 2..].find("*/") {
            rest = &rest[start + 2 + end + 2..];
        } else {
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

/// Scan top-level `{ ... }` blocks respecting nested braces and quoted strings.
pub(crate) fn scan_css_blocks(css: &str) -> Vec<(String, String)> {
    let mut blocks = Vec::new();
    let bytes = css.as_bytes();
    let mut i = 0;
    let mut header_start = 0;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 1;
            } else if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
            i += 1;
            continue;
        }
        if b == b';' {
            // Skip top-level statements like @charset / @import / @namespace.
            let seg = css[header_start..i].trim();
            if seg.starts_with('@') {
                header_start = i + 1;
            }
            i += 1;
            continue;
        }
        if b == b'{' {
            let header = css[header_start..i].trim().to_owned();
            let body_start = i + 1;
            let mut depth = 1usize;
            i += 1;
            let mut inner_quote: Option<u8> = None;
            while i < bytes.len() && depth > 0 {
                let c = bytes[i];
                if let Some(q) = inner_quote {
                    if c == b'\\' {
                        i += 1;
                    } else if c == q {
                        inner_quote = None;
                    }
                } else {
                    match c {
                        b'"' | b'\'' => inner_quote = Some(c),
                        b'{' => depth += 1,
                        b'}' => depth -= 1,
                        _ => {}
                    }
                }
                i += 1;
            }
            if depth == 0 {
                let body = css[body_start..i - 1].to_owned();
                blocks.push((header, body));
            }
            header_start = i;
            continue;
        }
        i += 1;
    }
    blocks
}

fn parse_stylesheet_rules(
    css: &str,
    order_start: &mut usize,
    preserved: &mut Vec<String>,
) -> Vec<CssRule> {
    let cleaned = strip_css_comments(css);
    let mut rules = Vec::new();
    for (header, body) in scan_css_blocks(&cleaned) {
        if header.is_empty() {
            continue;
        }
        if header.starts_with('@') {
            let low = header.to_ascii_lowercase();
            if !low.starts_with("@page") {
                preserved.push(format!("{header} {{\n{}\n}}", body.trim()));
            }
            continue;
        }
        let decls = parse_declarations_rich(&body);
        if decls.is_empty() {
            continue;
        }
        let mut selectors = Vec::new();
        let mut pseudo_selectors = Vec::new();
        for raw_sel in header.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            if raw_sel.contains(':') {
                pseudo_selectors.push(raw_sel.to_owned());
            } else if let Some(sel) = SimpleSelector::parse(raw_sel) {
                selectors.push(sel);
            }
        }
        if !pseudo_selectors.is_empty() {
            preserved.push(format!(
                "{} {{\n{}\n}}",
                pseudo_selectors.join(", "),
                body.trim()
            ));
        }
        if !selectors.is_empty() {
            rules.push(CssRule {
                selectors,
                decls,
                order: *order_start,
            });
            *order_start += 1;
        }
    }
    rules
}

fn parse_length_pt(val: &str, base_pt: f64) -> Option<f64> {
    let v = val.trim().to_ascii_lowercase();
    let named = match v.as_str() {
        "xx-small" => Some(5.0),
        "x-small" => Some(7.0),
        "small" => Some(9.0),
        "medium" => Some(12.0),
        "large" => Some(13.5),
        "x-large" => Some(17.0),
        "xx-large" => Some(20.0),
        "smaller" => Some(base_pt * 0.8333),
        "larger" => Some(base_pt * 1.2),
        _ => None,
    };
    if named.is_some() {
        return named;
    }
    if let Some(n) = v.strip_suffix("pt") {
        n.trim().parse::<f64>().ok()
    } else if let Some(n) = v.strip_suffix("px") {
        n.trim().parse::<f64>().ok().map(|x| x * 72.0 / 96.0)
    } else if let Some(n) = v.strip_suffix("em") {
        n.trim().parse::<f64>().ok().map(|x| x * base_pt)
    } else if let Some(n) = v.strip_suffix("rem") {
        n.trim().parse::<f64>().ok().map(|x| x * DEFAULT_FBASE)
    } else if let Some(n) = v.strip_suffix('%') {
        n.trim().parse::<f64>().ok().map(|x| x * base_pt / 100.0)
    } else {
        None
    }
}

fn collect_inline_style_elements(el: &Element, out: &mut String) {
    if el.local_name().eq_ignore_ascii_case("style") {
        out.push_str(&el.text_content());
        out.push('\n');
    }
    for ch in &el.children {
        if let Node::Element(c) = ch {
            collect_inline_style_elements(c, out);
        }
    }
}

fn strip_style_and_css_links(el: &mut Element) {
    el.children.retain_mut(|ch| match ch {
        Node::Element(c) => {
            let local = c.local_name();
            if local.eq_ignore_ascii_case("style") {
                return false;
            }
            if local.eq_ignore_ascii_case("link")
                && c.attr("rel")
                    .unwrap_or("stylesheet")
                    .eq_ignore_ascii_case("stylesheet")
                && c.attr("type")
                    .unwrap_or("text/css")
                    .eq_ignore_ascii_case("text/css")
            {
                return false;
            }
            strip_style_and_css_links(c);
            true
        }
        Node::Text(_) => true,
    });
}

fn ensure_stylesheet_link(doc: &mut Element, rel_href: &str) {
    if let Some(head) = doc.find_child_mut("head") {
        let mut link = Element::new("link");
        link.set_attr("rel", "stylesheet");
        link.set_attr("type", "text/css");
        link.set_attr("href", rel_href);
        head.children.push(Node::Element(link));
    }
}

fn fmt_pt(v: f64) -> String {
    if (v - v.round()).abs() < 1e-6 {
        format!("{}pt", v.round() as i64)
    } else {
        format!("{v}pt")
    }
}

fn clean_class_base(raw: &str) -> String {
    let first = raw.split_whitespace().next().unwrap_or("calibre");
    let stripped = first.trim_end_matches(|c: char| c.is_ascii_digit() || c == '-');
    let ascii: String = stripped
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if ascii.is_empty() || ascii.starts_with(|c: char| c.is_ascii_digit()) {
        "calibre".into()
    } else {
        ascii
    }
}

const UA_DEFAULT_CSS: &str = r#"
h1 { font-size: 2em; font-weight: bold; margin-top: 0.67em; margin-bottom: 0.67em; }
h2 { font-size: 1.5em; font-weight: bold; margin-top: 0.83em; margin-bottom: 0.83em; }
h3 { font-size: 1.17em; font-weight: bold; margin-top: 1em; margin-bottom: 1em; }
h4 { font-weight: bold; margin-top: 1.33em; margin-bottom: 1.33em; }
h5 { font-size: 0.83em; font-weight: bold; margin-top: 1.67em; margin-bottom: 1.67em; }
h6 { font-size: 0.67em; font-weight: bold; margin-top: 2.33em; margin-bottom: 2.33em; }
p { margin-top: 1em; margin-bottom: 1em; }
blockquote { margin-top: 1em; margin-bottom: 1em; margin-left: 40px; margin-right: 40px; }
"#;

fn collect_pseudo_classes(preserved: &[String]) -> BTreeSet<String> {
    let mut classes = BTreeSet::new();
    for block in preserved {
        let Some((header, _)) = block.split_once('{') else {
            continue;
        };
        let header = header.trim();
        if header.starts_with('@') {
            continue;
        }
        let bytes = header.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'.' {
                i += 1;
                let start = i;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b'_')
                {
                    i += 1;
                }
                if i > start {
                    classes.insert(header[start..i].to_owned());
                }
            } else {
                i += 1;
            }
        }
    }
    classes
}

/// Flatten CSS across all spine XHTML documents into a single consolidated `stylesheet.css`,
/// applying Calibre 9.20's Look & Feel, Page Setup, and font-mapping rules.
pub fn flatten_spine(
    spine_docs: &mut [(String, Element)],
    linked_css: &str,
    opts: &PipelineOptions,
) -> String {
    let fbase = if opts.base_font_size < 1e-4 {
        DEFAULT_FBASE
    } else {
        opts.base_font_size
    };
    let fkey: &[f64] = if opts.font_size_mapping.is_empty() {
        DEFAULT_FKEY
    } else {
        &opts.font_size_mapping
    };
    let filter_set = normalize_filter_css(opts.filter_css.split(','));

    let mut order = 0usize;
    let mut preserved_css = Vec::new();
    let mut ua_scratch = Vec::new();
    let mut base_rules = parse_stylesheet_rules(UA_DEFAULT_CSS, &mut order, &mut ua_scratch);
    base_rules.extend(parse_stylesheet_rules(
        linked_css,
        &mut order,
        &mut preserved_css,
    ));
    if !opts.extra_css.trim().is_empty() {
        let extra = parse_stylesheet_rules(&opts.extra_css, &mut order, &mut preserved_css);
        base_rules.extend(extra);
    }

    // Compute source baseline font size (sbase) across spine text (Calibre's baseline_spine).
    let mut size_counts: BTreeMap<i64, usize> = BTreeMap::new();
    for (_, doc) in spine_docs.iter() {
        let mut doc_rules = base_rules.clone();
        let mut inline_css = String::new();
        collect_inline_style_elements(doc, &mut inline_css);
        if !inline_css.is_empty() {
            let mut local_order = order;
            let mut scratch_preserved = Vec::new();
            doc_rules.extend(parse_stylesheet_rules(
                &inline_css,
                &mut local_order,
                &mut scratch_preserved,
            ));
        }
        if let Some(body) = doc.find_child("body") {
            let mut anc = Vec::new();
            count_font_sizes(
                body,
                &doc_rules,
                &mut anc,
                &[],
                DEFAULT_FBASE,
                &mut size_counts,
            );
        }
    }
    let sbase = size_counts
        .into_iter()
        .max_by_key(|&(_, count)| count)
        .map_or(DEFAULT_FBASE, |(tenths, _)| tenths as f64 / 10.0);

    let fmap = if opts.disable_font_rescaling {
        FontMapper::Null
    } else {
        FontMapper::new(Some(sbase), Some(fbase), Some(fkey))
    };

    let mut names: BTreeMap<String, usize> = BTreeMap::new();
    let mut styles: BTreeMap<String, String> = BTreeMap::new();
    let mut class_order: Vec<(String, String)> = Vec::new();

    for (href, doc) in spine_docs.iter_mut() {
        let mut doc_rules = base_rules.clone();
        let mut inline_css = String::new();
        collect_inline_style_elements(doc, &mut inline_css);
        if !inline_css.is_empty() {
            let mut local_order = order;
            doc_rules.extend(parse_stylesheet_rules(
                &inline_css,
                &mut local_order,
                &mut preserved_css,
            ));
        }
        let pseudo_classes = collect_pseudo_classes(&preserved_css);
        let html_style = doc.remove_attr("style").unwrap_or_default();
        let is_jacket = doc.find_child("head").is_some_and(has_jacket_meta);
        let ctx = FlattenCtx {
            rules: &doc_rules,
            fmap: &fmap,
            filter_css: &filter_set,
            pseudo_classes: &pseudo_classes,
            opts,
            is_jacket,
        };
        if let Some(body) = doc.find_child_mut("body") {
            let mut bs = Vec::new();
            if !html_style.is_empty() {
                bs.push(html_style);
            }
            if let Some(existing) = body.attr("style")
                && !existing.is_empty()
            {
                bs.push(existing.to_owned());
            }
            bs.push("margin-top: 0pt".into());
            bs.push("margin-bottom: 0pt".into());
            if opts.margin_left >= 0.0 {
                bs.push(format!("margin-left: {}", fmt_pt(opts.margin_left)));
            }
            if opts.margin_right >= 0.0 {
                bs.push(format!("margin-right: {}", fmt_pt(opts.margin_right)));
            }
            bs.push("padding-left: 0pt".into());
            bs.push("padding-right: 0pt".into());
            if opts.change_justification != "original" && !opts.change_justification.is_empty() {
                bs.push(format!("text-align: {}", opts.change_justification));
            }
            body.set_attr("style", bs.join("; "));
            let mut anc = Vec::new();
            let mut out = FlattenOut {
                names: &mut names,
                styles: &mut styles,
                class_order: &mut class_order,
            };
            flatten_node(body, &ctx, &mut anc, &[], DEFAULT_FBASE, fbase, &mut out);
        }
        strip_style_and_css_links(doc);
        let depth = href.matches('/').count();
        let rel = format!("{}stylesheet.css", "../".repeat(depth));
        ensure_stylesheet_link(doc, &rel);
    }

    let mut sheet = String::new();
    if opts.margin_top >= 0.0 || opts.margin_bottom >= 0.0 {
        sheet.push_str("@page {\n");
        if opts.margin_bottom >= 0.0 {
            sheet.push_str(&format!(
                "  margin-bottom: {};\n",
                fmt_pt(opts.margin_bottom)
            ));
        }
        if opts.margin_top >= 0.0 {
            sheet.push_str(&format!("  margin-top: {};\n", fmt_pt(opts.margin_top)));
        }
        sheet.push_str("}\n");
    }
    for block in preserved_css {
        sheet.push_str(&block);
        sheet.push('\n');
    }
    for (cls, css_body) in class_order {
        sheet.push_str(&format!(".{cls} {{\n"));
        for line in css_body.lines() {
            sheet.push_str("  ");
            sheet.push_str(line);
            sheet.push('\n');
        }
        sheet.push_str("}\n");
    }
    sheet
}

fn has_jacket_meta(head: &Element) -> bool {
    for ch in &head.children {
        if let Node::Element(el) = ch
            && el.local_name().eq_ignore_ascii_case("meta")
            && el.attr("name") == Some("calibre-content")
            && el.attr("content") == Some("jacket")
        {
            return true;
        }
    }
    false
}

type RuleHit<'a> = ((u32, u32, u32), usize, &'a BTreeMap<String, CssDecl>);

fn matched_decls(
    el: &Element,
    rules: &[CssRule],
    ancestors: &[AncFrame],
    prev_siblings: &[NodeInfo],
) -> BTreeMap<String, String> {
    let tag = el.local_name();
    let cls_raw = el.attr("class").unwrap_or("");
    let classes: Vec<&str> = cls_raw.split_whitespace().collect();
    let id = el.attr("id");
    let mut hits: Vec<RuleHit<'_>> = Vec::new();
    for rule in rules {
        for sel in &rule.selectors {
            if sel.matches(tag, &classes, id, ancestors, prev_siblings) {
                hits.push((sel.specificity(), rule.order, &rule.decls));
            }
        }
    }
    hits.sort_by_key(|(spec, ord, _)| (*spec, *ord));
    let mut decls: BTreeMap<String, CssDecl> = BTreeMap::new();
    for (_, _, map) in hits {
        for (k, d) in map {
            if decls
                .get(k)
                .is_some_and(|cur| cur.important && !d.important)
            {
                continue;
            }
            decls.insert(k.clone(), d.clone());
        }
    }
    if let Some(inline) = el.attr("style") {
        for (k, d) in parse_declarations_rich(inline) {
            if decls
                .get(&k)
                .is_some_and(|cur| cur.important && !d.important)
            {
                continue;
            }
            decls.insert(k, d);
        }
    }
    decls.into_iter().map(|(k, d)| (k, d.value)).collect()
}

fn count_font_sizes(
    el: &Element,
    rules: &[CssRule],
    ancestors: &mut Vec<AncFrame>,
    prev_siblings: &[NodeInfo],
    parent_size: f64,
    counts: &mut BTreeMap<i64, usize>,
) {
    let decls = matched_decls(el, rules, ancestors, prev_siblings);
    let cur_size = decls
        .get("font-size")
        .and_then(|v| parse_length_pt(v, parent_size))
        .unwrap_or(parent_size);
    let key = (cur_size * 10.0).round() as i64;
    let node_info = NodeInfo {
        tag: el.local_name().to_ascii_lowercase(),
        classes: el
            .attr("class")
            .unwrap_or("")
            .split_whitespace()
            .map(str::to_owned)
            .collect(),
        id: el.attr("id").map(str::to_owned),
    };
    ancestors.push(AncFrame {
        node: node_info,
        prev_siblings: prev_siblings.to_vec(),
    });
    let mut child_sibs = Vec::new();
    for ch in &el.children {
        match ch {
            Node::Text(t) => {
                let n = t.split_whitespace().map(str::len).sum::<usize>();
                if n > 0 {
                    *counts.entry(key).or_insert(0) += n;
                }
            }
            Node::Element(c) => {
                count_font_sizes(c, rules, ancestors, &child_sibs, cur_size, counts);
                child_sibs.push(NodeInfo {
                    tag: c.local_name().to_ascii_lowercase(),
                    classes: c
                        .attr("class")
                        .unwrap_or("")
                        .split_whitespace()
                        .map(str::to_owned)
                        .collect(),
                    id: c.attr("id").map(str::to_owned),
                });
            }
        }
    }
    ancestors.pop();
}

struct FlattenCtx<'a> {
    rules: &'a [CssRule],
    fmap: &'a FontMapper,
    filter_css: &'a BTreeSet<String>,
    pseudo_classes: &'a BTreeSet<String>,
    opts: &'a PipelineOptions,
    is_jacket: bool,
}

struct FlattenOut<'a> {
    names: &'a mut BTreeMap<String, usize>,
    styles: &'a mut BTreeMap<String, String>,
    class_order: &'a mut Vec<(String, String)>,
}

fn flatten_node(
    el: &mut Element,
    ctx: &FlattenCtx<'_>,
    ancestors: &mut Vec<AncFrame>,
    prev_siblings: &[NodeInfo],
    parent_src_size: f64,
    parent_dst_size: f64,
    out: &mut FlattenOut<'_>,
) {
    let rules = ctx.rules;
    let fmap = ctx.fmap;
    let filter_css = ctx.filter_css;
    let opts = ctx.opts;
    let is_jacket = ctx.is_jacket;
    let mut cssdict = matched_decls(el, rules, ancestors, prev_siblings);
    let orig_classes: Vec<String> = el
        .attr("class")
        .unwrap_or("")
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let orig_id = el.attr("id").map(str::to_owned);

    // Convert legacy <font> elements (Calibre flatcss.py:484-515).
    let mut tag = el.local_name().to_ascii_lowercase();
    if tag == "font" {
        let block = el.has_descendant_tag(&[
            "p",
            "div",
            "table",
            "h1",
            "h2",
            "h3",
            "h4",
            "h5",
            "h6",
            "ol",
            "ul",
            "dl",
            "blockquote",
        ]);
        tag = if block { "div".into() } else { "span".into() };
        el.tag = tag.clone();
        if let Some(raw_size) = el.remove_attr("size") {
            let trimmed = raw_size.trim();
            if !trimmed.is_empty() {
                let fnums = [5.0, 9.0, 12.0, 13.5, 17.0, 20.0, 22.0];
                let parsed: i32 = trimmed.parse().unwrap_or(0);
                let idx = if trimmed.starts_with(['+', '-']) {
                    (3 + parsed).clamp(1, 7) as usize - 1
                } else {
                    parsed.clamp(1, 7) as usize - 1
                };
                cssdict.insert("font-size".into(), format!("{:.1}pt", fnums[idx]));
            }
        }
        if let Some(face) = el.remove_attr("face") {
            cssdict.insert("font-family".into(), face);
        }
    }

    // Legacy align / valign / color / bgcolor attributes (Calibre flatcss.py:456-525).
    if let Some(align) = el.remove_attr("align") {
        let al = align.trim().to_ascii_lowercase();
        if tag == "img" {
            match al.as_str() {
                "middle" | "bottom" | "top" => {
                    cssdict.insert("vertical-align".into(), al);
                }
                "left" | "right" => {
                    cssdict.insert("float".into(), al);
                }
                _ => {}
            }
        } else {
            cssdict.insert("text-align".into(), al.clone());
            if al == "center"
                && tag == "table"
                && !cssdict.contains_key("margin-left")
                && !cssdict.contains_key("margin-right")
            {
                cssdict.insert("margin-left".into(), "auto".into());
                cssdict.insert("margin-right".into(), "auto".into());
            }
        }
    }
    if tag == "td"
        && let Some(valign) = el.remove_attr("valign")
    {
        cssdict
            .entry("vertical-align".into())
            .or_insert_with(|| valign.trim().to_ascii_lowercase());
    }
    if let Some(raw_color) = el.remove_attr("color")
        && let Some(c) = html_attribute_color(&raw_color)
    {
        cssdict.insert("color".into(), c);
    }
    if let Some(raw_bg) = el.remove_attr("bgcolor")
        && let Some(c) = html_attribute_color(&raw_bg)
    {
        cssdict.insert("background-color".into(), c);
    }
    if tag == "ol" {
        el.remove_attr("type");
    }
    if cssdict
        .get("font-weight")
        .is_some_and(|w| w.eq_ignore_ascii_case("medium"))
    {
        cssdict.insert("font-weight".into(), "normal".into());
    }

    // Font size rescaling (Calibre flatcss.py:557-580).
    let src_size = cssdict
        .get("font-size")
        .and_then(|v| parse_length_pt(v, parent_src_size))
        .unwrap_or(parent_src_size);
    let dst_size =
        if !opts.disable_font_rescaling && (cssdict.contains_key("font-size") || tag == "body") {
            let mapped = fmap.map(src_size);
            if parent_dst_size > 0.0 {
                cssdict.insert(
                    "font-size".into(),
                    format!("{:.5}em", mapped / parent_dst_size),
                );
            } else {
                cssdict.insert("font-size".into(), format!("{mapped:.1}pt"));
            }
            mapped
        } else {
            parent_dst_size
        };

    // Line-height enforcement (Calibre flatcss.py:581-616).
    if opts.line_height >= 1e-4 && !cssdict.contains_key("line-height") && tag != "html" {
        cssdict.insert(
            "line-height".into(),
            format!("{:.5}em", opts.line_height / dst_size.max(1.0)),
        );
    } else if opts.minimum_line_height > 0.0
        && let Some(lh_raw) = cssdict.get("line-height")
    {
        let ratio = parse_line_height_ratio(lh_raw, dst_size.max(1.0));
        let minlh = opts.minimum_line_height / 100.0;
        if let Some(num) = ratio
            && num < minlh - 1e-6
        {
            cssdict.insert("line-height".into(), format!("{minlh}"));
        }
    }

    // Justification override (Calibre flatcss.py): override non-centered/right text-align on blocks.
    if matches!(opts.change_justification.as_str(), "left" | "justify")
        && matches!(tag.as_str(), "p" | "div")
        && !is_jacket
        && !matches!(
            cssdict
                .get("text-align")
                .map(|s| s.to_ascii_lowercase())
                .as_deref(),
            Some("center" | "right")
        )
    {
        cssdict.insert("text-align".into(), opts.change_justification.clone());
    }

    // Filter CSS properties (Calibre flatcss.py:592-596).
    if !filter_css.is_empty() {
        cssdict.retain(|k, _| !filter_css.contains(k));
    }

    // Clean display & vertical-align quirks (Calibre flatcss.py:601-612).
    if cssdict.get("display").map(String::as_str) == Some("in-line") {
        cssdict.insert("display".into(), "inline".into());
    }
    if cssdict.get("vertical-align").map(String::as_str) == Some("sup") {
        cssdict.insert("vertical-align".into(), "super".into());
    }

    // Remove paragraph spacing / insert blank line (Calibre flatcss.py:617-628).
    if (opts.remove_paragraph_spacing || opts.insert_blank_line)
        && matches!(tag.as_str(), "p" | "div")
    {
        if !is_jacket {
            for prop in ["margin", "padding", "border"] {
                for edge in ["top", "bottom"] {
                    cssdict.insert(format!("{prop}-{edge}"), "0pt".into());
                }
            }
        }
        if opts.insert_blank_line {
            let em = format!("{}em", opts.insert_blank_line_size);
            cssdict.insert("margin-top".into(), em.clone());
            cssdict.insert("margin-bottom".into(), em);
        }
        let indent = opts.remove_paragraph_spacing_indent_size;
        if !is_jacket
            && opts.remove_paragraph_spacing
            && indent >= 0.0
            && !matches!(
                cssdict.get("text-align").map(String::as_str),
                Some("center" | "right")
            )
        {
            cssdict.insert("text-indent".into(), format!("{indent:.1}em"));
        }
    }

    el.remove_attr("style");
    let kept_pseudo: Vec<String> = orig_classes
        .iter()
        .filter(|c| ctx.pseudo_classes.contains(*c))
        .cloned()
        .collect();
    if !cssdict.is_empty() {
        let body = cssdict
            .iter()
            .map(|(k, v)| format!("{k}: {v};"))
            .collect::<Vec<_>>()
            .join("\n");
        let cls = if let Some(existing) = out.styles.get(&body) {
            existing.clone()
        } else {
            let base = clean_class_base(el.attr("class").unwrap_or("calibre"));
            let count = out.names.entry(base.clone()).or_insert(0);
            let name = loop {
                let candidate = if *count == 0 {
                    base.clone()
                } else {
                    format!("{base}{count}")
                };
                *count += 1;
                if !ctx.pseudo_classes.contains(&candidate) || orig_classes.contains(&candidate) {
                    break candidate;
                }
            };
            out.styles.insert(body.clone(), name.clone());
            out.class_order.push((name.clone(), body));
            name
        };
        if kept_pseudo.is_empty() {
            el.set_attr("class", cls);
        } else {
            let mut combined = vec![cls];
            for pc in kept_pseudo {
                if !combined.contains(&pc) {
                    combined.push(pc);
                }
            }
            el.set_attr("class", combined.join(" "));
        }
    } else if !kept_pseudo.is_empty() {
        el.set_attr("class", kept_pseudo.join(" "));
    } else {
        el.remove_attr("class");
    }

    ancestors.push(AncFrame {
        node: NodeInfo {
            tag,
            classes: orig_classes,
            id: orig_id,
        },
        prev_siblings: prev_siblings.to_vec(),
    });
    let mut child_sibs = Vec::new();
    for ch in &mut el.children {
        if let Node::Element(c) = ch {
            let child_orig = NodeInfo {
                tag: c.local_name().to_ascii_lowercase(),
                classes: c
                    .attr("class")
                    .unwrap_or("")
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect(),
                id: c.attr("id").map(str::to_owned),
            };
            flatten_node(c, ctx, ancestors, &child_sibs, src_size, dst_size, out);
            child_sibs.push(child_orig);
        }
    }
    ancestors.pop();
}

fn parse_line_height_ratio(raw: &str, font_pt: f64) -> Option<f64> {
    let v = raw.trim().to_ascii_lowercase();
    if let Ok(n) = v.parse::<f64>() {
        return Some(n);
    }
    if let Some(n) = v.strip_suffix('%') {
        return n.trim().parse::<f64>().ok().map(|p| p / 100.0);
    }
    if let Some(n) = v.strip_suffix("em") {
        return n.trim().parse::<f64>().ok();
    }
    if let Some(n) = v.strip_suffix("pt") {
        return n.trim().parse::<f64>().ok().map(|pt| pt / font_pt);
    }
    if let Some(n) = v.strip_suffix("px") {
        return n
            .trim()
            .parse::<f64>()
            .ok()
            .map(|px| (px * 72.0 / 96.0) / font_pt);
    }
    None
}
