//! KoboTouch stylesheet overrides. Token offsets keep unrelated CSS byte-for-byte.
use cssparser::{Parser, ParserInput, Token};
use std::ops::Range;

const COOKIE: &str = "calibre-removed-css-for-kobo";

#[derive(Default)]
pub(super) struct Overrides {
    page: bool,
    pagination: bool,
}

enum Rule {
    Page(Range<usize>),
    Property(Range<usize>, usize),
}

fn declarations(block: &mut Parser<'_, '_>, rules: &mut Vec<Rule>) {
    while !block.is_exhausted() {
        block.skip_whitespace();
        let begin = block.position().byte_index();
        let target = match block.next() {
            Ok(Token::Semicolon) => continue,
            Ok(Token::Ident(name)) => {
                name.eq_ignore_ascii_case("orphans") || name.eq_ignore_ascii_case("widows")
            }
            _ => false,
        };
        let end = block.position().byte_index();
        let property = target && block.try_parse(|p| p.expect_colon()).is_ok();
        loop {
            let pos = block.position().byte_index();
            if matches!(block.next(), Err(_) | Ok(Token::Semicolon)) {
                if property {
                    rules.push(Rule::Property(begin..end, pos));
                }
                break;
            }
        }
    }
}

fn rules(css: &str) -> Vec<Rule> {
    let mut input = ParserInput::new(css);
    let mut p = Parser::new(&mut input);
    let mut rules = Vec::new();
    let mut at = None;
    loop {
        p.skip_whitespace();
        let start = p.position().byte_index();
        match p.next() {
            Err(_) => break,
            Ok(Token::AtKeyword(name)) => at = Some((start, name.eq_ignore_ascii_case("page"))),
            Ok(Token::Semicolon) => at = None,
            Ok(Token::CurlyBracketBlock) => {
                let header = at.take();
                let _ = p.parse_nested_block::<_, _, ()>(|block| {
                    if header.is_none() {
                        declarations(block, &mut rules);
                    } else {
                        while block.next().is_ok() {}
                    }
                    Ok(())
                });
                if let Some((i, true)) = header {
                    rules.push(Rule::Page(i..p.position().byte_index()));
                }
            }
            _ => (),
        }
    }
    rules
}

impl Overrides {
    pub(super) fn new(css: &str) -> Self {
        let mut result = Self::default();
        for item in rules(css) {
            match item {
                Rule::Page(_) => result.page = true,
                Rule::Property(..) => result.pagination = true,
            }
        }
        result
    }
    pub(super) fn active(&self) -> bool {
        self.page || self.pagination
    }
    pub(super) fn apply(&self, css: &str, kepub: bool) -> String {
        let mut result = css.to_owned();
        if !self.active() {
            return result;
        }
        for item in rules(css).into_iter().rev() {
            match item {
                Rule::Page(range) if self.page => {
                    let replacement = if kepub {
                        format!(
                            "/* {COOKIE}: {} */",
                            css[range.clone()].replace("*/", "*\u{200c}/")
                        )
                    } else {
                        String::new()
                    };
                    result.replace_range(range, &replacement);
                }
                Rule::Property(name, end) if self.pagination => {
                    if kepub {
                        result.insert_str(name.start, &format!("-{COOKIE}-"));
                    } else {
                        result.replace_range(name.start..end, "");
                    }
                }
                _ => (),
            }
        }
        result
    }

    pub(super) fn inline(&self, html: &str, justify: bool) -> String {
        let Ok(doc) = bindery_formats::xml::Document::parse_with_options(
            html,
            bindery_formats::xml::ParsingOptions {
                allow_dtd: true,
                ..Default::default()
            },
        ) else {
            return html.to_owned();
        };
        let is_css_style = |n: &bindery_formats::xml::Node<'_, '_>| {
            n.is_element()
                && n.tag_name().name() == "style"
                && n.attribute("type").unwrap_or("text/css") == "text/css"
        };
        let mut out = html.to_owned();
        for node in doc
            .descendants()
            .filter(|n| {
                n.is_element()
                    && match n.tag_name().name() {
                        "style" => {
                            self.active()
                                && is_css_style(n)
                                && !n.ancestors().skip(1).any(|a| is_css_style(&a))
                        }
                        "span" => justify && n.attribute("class") == Some("koboSpan"),
                        _ => false,
                    }
            })
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            // Keep sentence IDs and escaped XHTML intact. Only move whitespace
            // across the boundaries of generated, text-only Kobo spans.
            if node.tag_name().name() == "span" {
                if let Some(text) = node
                    .first_child()
                    .filter(|n| n.is_text() && n.next_sibling().is_none())
                {
                    let span = node.range();
                    let inner = text.range();
                    if inner.start < span.start
                        || inner.end > span.end
                        || html[inner.clone()].starts_with("<![CDATA[")
                        || html[inner.end..].starts_with("<![CDATA[")
                    {
                        continue;
                    }
                    let start = &html[span.start..inner.start];
                    let end = &html[inner.end..span.end];
                    if !start.ends_with('>') || !end.starts_with("</") {
                        continue;
                    }
                    let raw = &html[inner];
                    let trimmed = raw.trim();
                    if !trimmed.is_empty() && raw != trimmed {
                        let before = &raw[..raw.len() - raw.trim_start().len()];
                        let after = &raw[raw.trim_end().len()..];
                        out.replace_range(span, &format!("{before}{start}{trimmed}{end}{after}"));
                    }
                }
                continue;
            }
            let range = node.range();
            let raw_el = &html[range.clone()];
            if raw_el.ends_with("/>") {
                continue;
            }
            let after_attrs = node
                .attributes()
                .next_back()
                .map_or(range.start, |a| a.range().end);
            let Some(open_rel) = html[after_attrs..range.end].find('>') else {
                continue;
            };
            let content_start = after_attrs + open_rel + 1;
            let Some(close_rel) = html[content_start..range.end].rfind("</") else {
                continue;
            };
            let content_end = content_start + close_rel;
            let raw = &html[content_start..content_end];
            let trimmed = raw.trim();
            if let Some(css) = trimmed
                .strip_prefix("<![CDATA[")
                .and_then(|s| s.strip_suffix("]]>"))
            {
                let lead = &raw[..raw.len() - raw.trim_start().len()];
                let trail = &raw[raw.trim_end().len()..];
                out.replace_range(
                    content_start..content_end,
                    &format!("{lead}<![CDATA[{}]]>{trail}", self.apply(css, true)),
                );
            } else {
                out.replace_range(content_start..content_end, &self.apply(raw, true));
            }
        }
        out
    }
}

impl super::Settings {
    pub(super) fn hyphenation(&self) -> String {
        if !self.affect_hyphenation {
            return String::new();
        }
        let disable = "-webkit-hyphens: none !important; hyphens: none !important;";
        if self.disable_hyphenation {
            return format!("* {{ {disable} }}");
        }
        let chars = self.hyphenation_min_chars;
        if chars == 0 {
            return String::new();
        }
        let before = self.hyphenation_min_chars_before;
        let after = self.hyphenation_min_chars_after;
        let lines = if self.hyphenation_limit_lines == 0 {
            "no-limit".to_owned()
        } else {
            self.hyphenation_limit_lines.to_string()
        };
        format!(
            "* {{
    -webkit-hyphens: auto;
    -webkit-hyphenate-limit-after: {after};
    -webkit-hyphenate-limit-before: {before};
    -webkit-hyphenate-limit-chars: {chars} {before} {after};
    -webkit-hyphenate-limit-lines: {lines};
    hyphens: auto;
    hyphenate-limit-chars: {chars} {before} {after};
    hyphenate-limit-lines: {lines};
    hyphenate-limit-last: page;
}}
h1, h2, h3, h4, h5, h6, td {{ {disable} }}"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn justification_preserves_ids_and_literal_text() {
        let html = r#"<p><span class="koboSpan" id="kobo.1.1"> A &amp; B.  </span><span class="koboSpan" id="kobo.1.2">C. </span></p>"#;
        let rules = Overrides::default();
        assert_eq!(rules.inline(html, false), html);
        let aligned = r#"<p> <span class="koboSpan" id="kobo.1.1">A &amp; B.</span>  <span class="koboSpan" id="kobo.1.2">C.</span> </p>"#;
        assert_eq!(rules.inline(html, true), aligned);
        assert_eq!(rules.inline(aligned, true), aligned);
    }

    #[test]
    fn page_and_paragraph_overrides_respect_css_boundaries() {
        let original = r#"@page :left { margin: 2em; /* note */ } p {content:"orphans:99; @page";Orphans:2; color:red; widows: 3}"#;
        let rules = Overrides::new("@page {margin:0} body{widows:1}");
        let plain = rules.apply(original, false);
        assert!(plain.contains("color:red") && plain.contains("orphans:99; @page"));
        assert!(
            !plain.contains("margin: 2em")
                && !plain.contains("Orphans:2")
                && !plain.contains("widows: 3")
        );
        let kepub = rules.apply(original, true);
        assert!(kepub.contains("/* calibre-removed-css-for-kobo: @page"));
        assert!(kepub.contains("-calibre-removed-css-for-kobo-widows: 3"));
        assert_eq!(
            Overrides::new("/* @page {} */ p{content:'widows:9'}").apply(original, false),
            original
        );
        assert!(
            rules
                .inline("<html><style>p{orphans:2}</style></html>", false)
                .contains("-calibre-removed-css-for-kobo-orphans:2")
        );
    }
    #[test]
    fn kobo_hyphenation_uses_configured_limits_and_disabled_state() {
        let mut prefs = super::super::Settings {
            affect_hyphenation: true,
            hyphenation_min_chars: 9,
            hyphenation_min_chars_before: 4,
            ..Default::default()
        };
        let css = prefs.hyphenation();
        assert!(css.contains("hyphenate-limit-chars: 9 4 3;"));
        assert!(css.contains("-webkit-hyphenate-limit-lines: 2;"));
        prefs.hyphenation_limit_lines = 0;
        let unlimited = prefs.hyphenation();
        assert!(unlimited.contains("-webkit-hyphenate-limit-lines: no-limit;"));
        assert!(unlimited.contains("hyphenate-limit-lines: no-limit;"));
        prefs.disable_hyphenation = true;
        assert!(prefs.hyphenation().contains("none !important"));
        prefs.affect_hyphenation = false;
        assert!(prefs.hyphenation().is_empty());
    }

    #[test]
    fn inline_handles_xhtml_doctype_declarations() {
        let html = concat!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>",
            "<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.1//EN\" \"http://www.w3.org/TR/xhtml11/DTD/xhtml11.dtd\">",
            "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><style>p{widows:2}</style></head>",
            "<body><p><span class=\"koboSpan\" id=\"kobo.1.1\"> Hello. </span></p></body></html>"
        );
        let rules = Overrides::new("body { widows: 1; }");
        let out = rules.inline(html, true);
        assert!(out.contains("-calibre-removed-css-for-kobo-widows:2"));
        assert!(out.contains(" <span class=\"koboSpan\" id=\"kobo.1.1\">Hello.</span> "));
    }

    #[test]
    fn inline_guards_dtd_entity_span_cdata_span_and_cdata_comment_style() {
        let rules = Overrides::new("body { widows: 1; }");

        // Internal DTD entity at span start must not panic.
        let dtd_span = concat!(
            "<!DOCTYPE html [ <!ENTITY sp '&#160; '> ]>",
            "<html xmlns=\"http://www.w3.org/1999/xhtml\"><body>",
            "<p><span class=\"koboSpan\" id=\"kobo.1.1\">&sp;Hello</span></p></body></html>"
        );
        assert_eq!(rules.inline(dtd_span, true), dtd_span);

        // Text + CDATA inside a span must not corrupt whitespace around CDATA.
        let cdata_span = r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><p><span class="koboSpan" id="kobo.1.1"> a <![CDATA[b]]></span></p></body></html>"#;
        assert_eq!(rules.inline(cdata_span, true), cdata_span);

        // /*<![CDATA[*/ ... /*]]>*/ style wrapper must still have widows disabled.
        let cdata_style = "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><style>/*<![CDATA[*/\np { widows: 2; }\n/*]]>*/</style></head><body/></html>";
        let out = rules.inline(cdata_style, false);
        assert!(
            out.contains("-calibre-removed-css-for-kobo-widows: 2"),
            "expected widows disabled inside CDATA-commented style: {out}"
        );

        // Whitespace-padded <![CDATA[...]]> inside <style> must also disable @page and widows.
        let padded_cdata = "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><style>\n  <![CDATA[\n    @page { margin: 2em; }\n    p { widows: 2; }\n  ]]>\n</style></head><body/></html>";
        let page_and_widows = Overrides::new("@page { margin: 0; } body { widows: 1; }");
        let out_padded = page_and_widows.inline(padded_cdata, false);
        assert!(
            out_padded.contains("/* calibre-removed-css-for-kobo: @page { margin: 2em; } */"),
            "expected @page disabled inside padded CDATA style: {out_padded}"
        );
        assert!(
            out_padded.contains("-calibre-removed-css-for-kobo-widows: 2"),
            "expected widows disabled inside padded CDATA style: {out_padded}"
        );
    }
}
