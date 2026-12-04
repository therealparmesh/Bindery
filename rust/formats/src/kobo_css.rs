//! Apply Kobo stylesheet overrides while preserving publisher CSS syntax and comments.
use crate::kepub::{Edits, apply};
use cssparser::{Delimiter, ParseError, Parser, Token};
use std::ops::Range;

struct Property {
    name: Range<usize>,
    declaration: Range<usize>,
}
#[derive(Default)]
struct Overrides {
    pages: Vec<Range<usize>>,
    properties: Vec<Property>,
}
fn declarations(p: &mut Parser<'_>, found: &mut Overrides) {
    while !p.is_exhausted() {
        p.skip_whitespace();
        let start = p.position();
        let Ok(token) = p.next().cloned() else {
            break;
        };
        if matches!(token, Token::Semicolon) {
            continue;
        }
        let end = p.position();
        let relevant = matches!(token,Token::Ident(ref n) if n.eq_ignore_ascii_case("widows")||n.eq_ignore_ascii_case("orphans"));
        let valid = relevant && p.expect_colon().is_ok();
        let _ = p.parse_until_before(Delimiter::Semicolon, |value| {
            let nonempty = !value.is_exhausted();
            while value.next_including_whitespace_and_comments().is_ok() {}
            if valid && nonempty {
                found.properties.push(Property {
                    name: start.byte_index()..end.byte_index(),
                    declaration: start.byte_index()..value.position().byte_index(),
                });
            }
            Ok::<_, ParseError<()>>(())
        });
        let _ = p.try_parse(|p| p.expect_semicolon());
    }
}
fn inspect(css: &str) -> Overrides {
    let mut p = Parser::new(css);
    let mut found = Overrides::default();
    while !p.is_exhausted() {
        p.skip_whitespace();
        let start = p.position().byte_index();
        let Ok(first) = p.next().cloned() else {
            break;
        };
        if matches!(first, Token::Semicolon) {
            continue;
        }
        let page = matches!(first,Token::AtKeyword(ref n) if n.eq_ignore_ascii_case("page"));
        let style = !matches!(first, Token::AtKeyword(_));
        let mut token = first;
        loop {
            match token {
                Token::CurlyBracketBlock => {
                    let _ = p.parse_nested_block(|body| {
                        if style {
                            declarations(body, &mut found);
                        } else {
                            while body.next_including_whitespace_and_comments().is_ok() {}
                        }
                        Ok::<_, ParseError<()>>(())
                    });
                    if page {
                        found.pages.push(start..p.position().byte_index());
                    }
                    break;
                }
                Token::Semicolon => break,
                _ => (),
            }
            let Ok(next) = p.next().cloned() else {
                break;
            };
            token = next;
        }
    }
    found
}

pub fn kobo_css_overrides(publisher_css: &str, extra_css: &str, reversible: bool) -> String {
    let source = crate::kepub_input::restore_css(publisher_css);
    if extra_css.trim().is_empty() {
        return source;
    }
    let overrides = inspect(extra_css);
    if overrides.pages.is_empty() && overrides.properties.is_empty() {
        return source;
    }
    let current = inspect(&source);
    let mut edits = Edits::new();
    if !overrides.pages.is_empty() {
        for page in current.pages {
            let replacement = if reversible {
                format!(
                    "/* calibre-removed-css-for-kobo: {} */",
                    source[page.clone()].replace("*/", "*\u{200c}/")
                )
            } else {
                String::new()
            };
            edits.push((page, replacement));
        }
    }
    if !overrides.properties.is_empty() {
        for prop in current.properties {
            if reversible {
                let name = source[prop.name.clone()].to_lowercase();
                edits.push((prop.name, format!("-calibre-removed-css-for-kobo-{name}")));
            } else {
                edits.push((prop.declaration, String::new()));
            }
        }
    }
    apply(source, edits)
}
