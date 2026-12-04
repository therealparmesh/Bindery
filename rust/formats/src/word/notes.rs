//! Conservative recognition and cleanup based on calibre's DOCX NotesManager.
use super::{HtmlNode, Model, tag};
use std::collections::{HashMap, HashSet};

fn tokens(node: HtmlNode<'_>, attr: &str, values: &[&str]) -> bool {
    node.attributes()
        .filter(|a| match attr {
            "type" => {
                (a.namespace() == Some("http://www.idpf.org/2007/ops") && a.name() == "type")
                    || a.name() == "epub_type"
            }
            _ => a.name() == attr,
        })
        .any(|a| {
            a.value()
                .split_ascii_whitespace()
                .any(|v| values.iter().any(|s| v.eq_ignore_ascii_case(s)))
        })
}
fn section(n: HtmlNode<'_>) -> bool {
    tokens(n, "type", &["footnotes", "endnotes", "rearnotes"])
        || tokens(n, "role", &["doc-endnotes"])
}
pub(super) fn heading(n: HtmlNode<'_>) -> bool {
    matches!(tag(n), "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
}
fn inline(n: HtmlNode<'_>) -> bool {
    matches!(
        tag(n),
        "a" | "sup"
            | "sub"
            | "span"
            | "small"
            | "b"
            | "strong"
            | "i"
            | "em"
            | "u"
            | "s"
            | "code"
            | "abbr"
            | "font"
            | "mark"
            | "img"
            | "time"
    )
}
fn container(target: HtmlNode<'_>) -> Option<(HtmlNode<'_>, bool)> {
    let ancestors = || {
        target
            .ancestors()
            .take_while(|n| !matches!(tag(*n), "body" | "html" | ""))
    };
    if let Some(n) = ancestors().find(|&n| {
        tokens(n, "type", &["note", "endnote", "footnote", "rearnote"])
            || tokens(
                n,
                "role",
                &["doc-note", "doc-footnote", "doc-endnote", "doc-rearnote"],
            )
            || tag(n) == "li" && n.ancestors().any(section)
    }) {
        return Some((n, true));
    }
    ancestors().find(|&n| !inline(n)).map(|n| (n, false))
}
fn text(n: HtmlNode<'_>) -> String {
    n.descendants()
        .filter(|n| n.is_text())
        .filter_map(|n| n.text())
        .collect()
}
#[derive(Default)]
pub(super) struct Notes<'a> {
    pub items: Vec<HtmlNode<'a>>,
    pub refs: HashMap<HtmlNode<'a>, (usize, bool)>,
    pub skip: HashSet<HtmlNode<'a>>,
    pub words: HashMap<HtmlNode<'a>, String>,
}
impl<'a> Model<'a> {
    fn backlink(&self, link: HtmlNode<'a>, refs: &[HtmlNode<'a>]) -> bool {
        if tokens(link, "role", &["doc-backlink"]) || tokens(link, "type", &["backlink"]) {
            return true;
        }
        self.destination(link).is_some_and(|target| {
            refs.iter().any(|r| {
                r.ancestors()
                    .take_while(|n| !matches!(tag(*n), "body" | "html"))
                    .any(|n| {
                        n == target
                            && (n == *r || inline(n) || text(link).trim().chars().count() <= 10)
                    })
            })
        })
    }
    pub(super) fn detect(&self) -> Notes<'a> {
        let mut groups: HashMap<_, Vec<_>> = HashMap::new();
        let mut order = Vec::new();
        for &a in &self.links {
            if tokens(a, "role", &["doc-link"]) {
                continue;
            }
            let Some(target) = self.destination(a) else {
                continue;
            };
            let semantic = tokens(a, "type", &["noteref"]) || tokens(a, "role", &["doc-noteref"]);
            if !semantic {
                let superscript = |n| {
                    self.has_style(n, "vertical-align", &["super", "text-top", "top"])
                        || tag(n) == "sup"
                };
                let child_sup = a.children().filter(|n| n.is_element()).count() == 1
                    && a.children()
                        .filter(|n| n.is_text())
                        .all(|n| n.text().unwrap_or("").trim().is_empty())
                    && a.children().filter(|n| n.is_element()).any(superscript);
                let label = text(a);
                if label.trim().is_empty()
                    || label.trim().chars().count() > 10
                    || !(child_sup
                        || a.ancestors()
                            .take(4)
                            .take_while(|&n| inline(n))
                            .any(superscript))
                {
                    continue;
                }
            }
            let Some((c, marked)) = container(target) else {
                continue;
            };
            if a.ancestors().any(|n| n == target || self.hidden(n))
                || c.ancestors().any(|n| self.hidden(n))
                || c.descendants().any(heading)
                || (!marked
                    && c.ancestors()
                        .any(|n| matches!(tag(n), "td" | "th" | "tr" | "table")))
            {
                continue;
            }
            groups
                .entry(c)
                .or_default()
                .push((a, target, semantic, marked));
            order.push((a, c));
        }
        groups.retain(|c, cs| {
            let refs: Vec<_> = cs.iter().map(|v| v.0).collect();
            (cs[0].3 || cs.iter().all(|v| v.1 == cs[0].1))
                && (cs.iter().any(|v| v.2)
                    || c.descendants()
                        .filter(|&n| tag(n) == "a")
                        .any(|n| self.backlink(n, &refs)))
        });
        let containers: HashSet<_> = groups.keys().copied().collect();
        let nested: HashSet<_> = containers
            .iter()
            .copied()
            .filter(|&c| {
                c.ancestors().skip(1).any(|n| containers.contains(&n))
                    || c.descendants().skip(1).any(|n| containers.contains(&n))
            })
            .collect();
        let mut result = Notes::default();
        let mut numbers = HashMap::new();
        for (a, c) in order {
            if !containers.contains(&c)
                || nested.contains(&c)
                || a.ancestors()
                    .any(|n| containers.contains(&n) && !nested.contains(&n))
            {
                continue;
            }
            let first = !numbers.contains_key(&c);
            let id = *numbers.entry(c).or_insert_with(|| {
                result.items.push(c);
                result.items.len()
            });
            result.refs.insert(a, (id, first));
            result.brackets(a);
        }
        for &c in &result.items.clone() {
            let refs: Vec<_> = groups[&c].iter().map(|v| v.0).collect();
            let backlinks: Vec<_> = c
                .descendants()
                .filter(|&n| tag(n) == "a" && self.backlink(n, &refs))
                .collect();
            let mut strip = false;
            for link in backlinks {
                strip |= !c.descendants().take_while(|&n| n != link).any(|n| {
                    n.is_text()
                        && n.text()
                            .is_some_and(|t| t.chars().any(char::is_alphanumeric))
                        || matches!(tag(n), "img" | "svg")
                });
                result.brackets(link);
                result.skip.insert(link);
            }
            if strip {
                for n in c
                    .descendants()
                    .filter(|n| n.is_text() && !n.ancestors().any(|a| result.skip.contains(&a)))
                {
                    let s = result
                        .words
                        .entry(n)
                        .or_insert_with(|| n.text().unwrap_or("").into());
                    *s = s
                        .trim_start_matches(|v: char| {
                            v.is_whitespace() || ".,:;)]}–—|\u{200b}".contains(v)
                        })
                        .to_owned();
                    if !s.is_empty() {
                        break;
                    }
                }
            }
            result.skip.insert(c);
        }
        for &doc in &self.roots {
            for h in doc.descendants().filter(|&n| heading(n)) {
                let in_section = h.ancestors().find(|&n| section(n));
                let following: Vec<_> = h
                    .next_siblings()
                    .skip(1)
                    .take_while(|n| !heading(*n))
                    .collect();
                let follows = following
                    .iter()
                    .any(|n| n.descendants().any(|e| numbers.contains_key(&e)))
                    && following.iter().all(|n| residual(*n, &result.skip, false));
                if follows
                    || in_section.is_some_and(|n| {
                        n.descendants().any(|e| numbers.contains_key(&e))
                            && residual(n, &result.skip, true)
                    })
                {
                    result.skip.insert(h);
                }
            }
        }
        result
    }
}
fn residual(n: HtmlNode<'_>, skipped: &HashSet<HtmlNode<'_>>, headings: bool) -> bool {
    if skipped.contains(&n) || headings && heading(n) {
        return true;
    }
    if n.is_text() {
        return n.text().unwrap_or("").trim().is_empty();
    }
    !matches!(
        tag(n),
        "img" | "svg" | "object" | "math" | "audio" | "video" | "canvas"
    ) && !heading(n)
        && n.children().all(|c| residual(c, skipped, headings))
}
impl<'a> Notes<'a> {
    fn brackets(&mut self, mut n: HtmlNode<'a>) {
        while let Some(p) = n.parent_element() {
            if !inline(p)
                || p.children()
                    .filter(|c| {
                        c.is_element() || c.is_text() && !c.text().unwrap_or("").trim().is_empty()
                    })
                    .count()
                    != 1
            {
                break;
            }
            n = p;
        }
        let (Some(prev), Some(next)) = (
            n.prev_sibling().filter(|n| n.is_text()),
            n.next_sibling().filter(|n| n.is_text()),
        ) else {
            return;
        };
        let before = self
            .words
            .get(&prev)
            .map(String::as_str)
            .unwrap_or(prev.text().unwrap_or(""));
        let after = self
            .words
            .get(&next)
            .map(String::as_str)
            .unwrap_or(next.text().unwrap_or(""));
        let b = before.trim_end();
        let a = after.trim_start();
        if matches!(
            (b.chars().next_back(), a.chars().next()),
            (Some('['), Some(']')) | (Some('('), Some(')')) | (Some('{'), Some('}'))
        ) {
            let b = format!("{}{}", &b[..b.len() - 1], &before[b.len()..]);
            let a = format!("{}{}", &after[..after.len() - a.len()], &a[1..]);
            self.words.insert(prev, b);
            self.words.insert(next, a);
        }
    }
}
