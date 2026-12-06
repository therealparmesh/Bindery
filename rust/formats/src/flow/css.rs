use crate::kepub::{Edits, apply};
use cssparser::{Delimiter, ParseError, Parser, Token};
use scraper::{Html, Selector};
use std::collections::HashMap;

pub(super) struct Rule {
    selector: Selector,
    before: bool,
}

fn declarations(p: &mut Parser<'_>, edits: &mut Edits) -> (Vec<bool>, bool) {
    let mut breaks = Vec::new();
    let mut kept_other = false;
    while !p.is_exhausted() {
        p.skip_whitespace();
        if p.is_exhausted() {
            break;
        }
        let start = p.position();
        let prop = p.expect_ident_cloned().ok();
        let colon = p.try_parse(|p| p.expect_colon()).is_ok();
        let mut direction = None;
        let _ = p.parse_until_before(Delimiter::Semicolon, |value| {
            if let (true, Some(name)) = (colon, prop.as_ref()) {
                let before = if name.eq_ignore_ascii_case("page-break-before")
                    || name.eq_ignore_ascii_case("break-before")
                {
                    Some(true)
                } else if name.eq_ignore_ascii_case("page-break-after")
                    || name.eq_ignore_ascii_case("break-after")
                {
                    Some(false)
                } else {
                    None
                };
                if let (Some(before), Ok(v)) = (before, value.expect_ident_cloned())
                    && !["avoid", "avoid-page", "auto", "inherit", "initial", "never"]
                        .iter()
                        .any(|s| v.eq_ignore_ascii_case(s))
                {
                    direction = Some(before);
                }
            }
            while value.next_including_whitespace_and_comments().is_ok() {}
            Ok::<_, ParseError<()>>(())
        });
        let _ = p.try_parse(|p| p.expect_semicolon());
        if let Some(before) = direction {
            breaks.push(before);
            edits.push((start.byte_index()..p.position().byte_index(), String::new()));
        } else if prop.is_some() || colon {
            kept_other = true;
        }
    }
    (breaks, kept_other)
}

pub(super) fn inline(css: &str) -> (String, Option<bool>) {
    let mut edits = Vec::new();
    let (directions, _) = declarations(&mut Parser::new(css), &mut edits);
    (apply(css.to_owned(), edits), directions.last().copied())
}

pub(super) fn stylesheet(css: &str) -> (String, Vec<Rule>) {
    let mut edits = Vec::new();
    let mut rules = vec![];
    let mut p = Parser::new(css);
    while !p.is_exhausted() {
        p.skip_whitespace();
        let start = p.position();
        let mut at = false;
        loop {
            let end = p.position();
            match p.next().cloned() {
                Ok(Token::AtKeyword(_)) => at = true,
                Ok(Token::CurlyBracketBlock) => {
                    let selector = (!at)
                        .then(|| Selector::parse(&css[start.byte_index()..end.byte_index()]).ok())
                        .flatten();
                    if let Some(selector) = selector {
                        let mut body_edits = Vec::new();
                        let mut kept_other = true;
                        let mut had_breaks = false;
                        let _ = p.parse_nested_block(|body| {
                            let (breaks, kept) = declarations(body, &mut body_edits);
                            kept_other = kept;
                            had_breaks = !breaks.is_empty();
                            for before in breaks {
                                rules.push(Rule {
                                    selector: selector.clone(),
                                    before,
                                });
                            }
                            Ok::<_, ParseError<()>>(())
                        });
                        if had_breaks {
                            if !kept_other {
                                edits.push((
                                    start.byte_index()..p.position().byte_index(),
                                    String::new(),
                                ));
                            } else {
                                edits.extend(body_edits);
                            }
                        }
                    }
                    break;
                }
                Err(_) | Ok(Token::Semicolon) => break,
                _ => (),
            }
        }
    }
    (apply(css.to_owned(), edits), rules)
}

pub(super) fn matches<'a>(
    indexed_html: &str,
    attribute: &str,
    rules: impl Iterator<Item = (&'a str, &'a [Rule])>,
) -> HashMap<usize, (bool, &'a str)> {
    let html = Html::parse_document(indexed_html);
    let mut positions = HashMap::new();
    for (sheet, group) in rules {
        for rule in group {
            for element in html.select(&rule.selector) {
                if let Some(n) = element.value().attr(attribute).and_then(|s| s.parse().ok()) {
                    positions.insert(n, (rule.before, sheet));
                }
            }
        }
    }
    positions
}
