use crate::http::FetchError;
use regex::Regex;
use roxmltree::Node;
use scraper::{ElementRef, Html, Selector};
use std::{
    collections::HashMap,
    sync::{LazyLock, RwLock},
};

static AMAZON_SERIES_WIDGET_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:Book|Part)\s+(\d+(?:\.\d+)?)\s+(?:of\s+\d+\s*(?::|in)?|in)\s*:?\s*(.+)")
        .unwrap()
});
static AMAZON_BOOK_NUM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:Book|Part)\s+(\d+(?:\.\d+)?)").unwrap());
static AMAZON_SERIES_TRAIL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s*\(\d+(?:\s+books?|\s+part\s+series|-book\s+series)\)\s*$").unwrap()
});
static AMAZON_TITLE_SERIES_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(.+?)\s*\(([^()]+?)(?:,\s*|\s+)(?:(?:Book|Vol\.?|Volume)\s+|#)(\d+(?:\.\d+)?)\)\s*$",
    )
    .unwrap()
});

pub(crate) const AMAZON_DETAIL_SELECTOR: &str = "#detailBullets_feature_div li, [data-feature-name='detailBullets'] li, [data-feature-name='featureBulletsAndDetailBullets'] li, #productDetailsTable li, table[id*='productDetails'] tr, #productDetails_techSpec_sections tr, #bookDetails_container_div #nonHeroSection tr";

pub(crate) fn sel(css: &str) -> Selector {
    static CACHE: LazyLock<RwLock<HashMap<String, Selector>>> =
        LazyLock::new(|| RwLock::new(HashMap::new()));
    if let Ok(map) = CACHE.read()
        && let Some(found) = map.get(css)
    {
        return found.clone();
    }
    let parsed = Selector::parse(css).expect("valid built-in CSS selector");
    if let Ok(mut map) = CACHE.write() {
        map.entry(css.to_owned()).or_insert_with(|| parsed.clone());
    }
    parsed
}

pub(crate) fn text(e: ElementRef<'_>) -> String {
    e.text()
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ")
}

fn collect_text_excluding_class(node: ElementRef<'_>, excluded_class: &str, out: &mut Vec<String>) {
    for child in node.children() {
        match child.value() {
            scraper::Node::Text(t) => out.extend(t.split_whitespace().map(str::to_owned)),
            scraper::Node::Element(_) => {
                if let Some(el) = ElementRef::wrap(child)
                    && !el.value().classes().any(|c| c == excluded_class)
                {
                    collect_text_excluding_class(el, excluded_class, out);
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn text_excluding_class(e: ElementRef<'_>, excluded_class: &str) -> String {
    let mut parts = Vec::new();
    collect_text_excluding_class(e, excluded_class, &mut parts);
    parts.join(" ")
}

fn is_non_content_tag(name: &str) -> bool {
    name.eq_ignore_ascii_case("noscript")
        || name.eq_ignore_ascii_case("script")
        || name.eq_ignore_ascii_case("style")
}

fn collect_visible_text<'a>(node: ElementRef<'a>, out: &mut Vec<&'a str>) {
    for child in node.children() {
        match child.value() {
            scraper::Node::Text(t) => out.extend(t.split_whitespace()),
            scraper::Node::Element(el_data) if !is_non_content_tag(el_data.name()) => {
                if let Some(el) = ElementRef::wrap(child) {
                    collect_visible_text(el, out);
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn visible_text(e: ElementRef<'_>) -> String {
    let mut parts = Vec::new();
    collect_visible_text(e, &mut parts);
    parts.join(" ")
}

fn element_text(e: ElementRef<'_>) -> String {
    if e.value().name().eq_ignore_ascii_case("noscript")
        && e.children().all(|c| !c.value().is_element())
    {
        let raw = text(e);
        if raw.contains('<') || raw.contains('&') {
            let frag = Html::parse_fragment(&raw);
            return visible_text(frag.root_element());
        }
        return raw;
    }
    visible_text(e)
}

pub(crate) fn first(e: ElementRef<'_>, css: &str) -> String {
    e.select(&sel(css)).next().map(text).unwrap_or_default()
}

pub(crate) fn first_of<'a>(e: ElementRef<'a>, selectors: &[&str]) -> Option<ElementRef<'a>> {
    selectors.iter().find_map(|css| e.select(&sel(css)).next())
}

pub(crate) fn first_text_of(e: ElementRef<'_>, selectors: &[&str]) -> String {
    selectors
        .iter()
        .find_map(|css| {
            e.select(&sel(css))
                .map(element_text)
                .find(|t| !t.is_empty())
        })
        .unwrap_or_default()
}

pub(crate) fn attr(e: ElementRef<'_>, css: &str, key: &str) -> String {
    e.select(&sel(css))
        .find_map(|v| v.attr(key))
        .unwrap_or_default()
        .to_owned()
}

pub(crate) fn parse_page(bytes: &[u8], host: &str) -> Result<Html, FetchError> {
    let doc = Html::parse_document(&String::from_utf8_lossy(bytes));
    if doc.select(&sel("#captcha-form, #recaptcha, #challenge-container, form[action*='validateCaptcha'], form[action*='/checkpoint/validate'], script[src*='.awswaf.com/'], form[action*='consent.google.']")).next().is_some()
        || first(doc.root_element(), "title").eq_ignore_ascii_case("Access Denied")
    {
        return Err(FetchError::Refused(format!(
            "{host} requested verification."
        )));
    }
    Ok(doc)
}

pub fn amazon_suffix(region: &str) -> Option<&str> {
    match region {
        "uk" => Some("co.uk"),
        "au" => Some("com.au"),
        "jp" => Some("co.jp"),
        "br" => Some("com.br"),
        "mx" => Some("com.mx"),
        "com" | "de" | "fr" | "es" | "it" | "ca" | "in" | "nl" | "cn" | "se" => Some(region),
        _ => None,
    }
}

pub(crate) fn asin(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (trimmed.len() == 10 && trimmed.bytes().all(|b| b.is_ascii_alphanumeric()))
        .then(|| trimmed.to_ascii_uppercase())
}

pub(crate) fn strict_kindle_asin(value: &str) -> bool {
    value.len() == 10
        && value.starts_with('B')
        && value
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

pub(crate) fn dp_asin(link: &str) -> Option<String> {
    let id = link.split("/dp/").nth(1)?.split(['/', '?', '#']).next()?;
    asin(id)
}

pub(crate) fn clean_amazon_series(raw: &str) -> String {
    AMAZON_SERIES_TRAIL_RE
        .replace(raw.trim(), "")
        .trim()
        .to_owned()
}

pub(crate) fn parse_series_index(raw: &str) -> Option<f64> {
    let val = raw.trim().parse::<f64>().ok()?;
    (val.is_finite() && val >= 0.0).then_some(val)
}

pub(crate) fn amazon_series_from_dom(root: ElementRef<'_>) -> (Option<String>, Option<f64>) {
    for node in root.select(&sel(
        "#seriesBulletWidget_feature_div, #rpi-attribute-book_details-series",
    )) {
        let full = text(node);
        if let Some(cap) = AMAZON_SERIES_WIDGET_RE.captures(&full) {
            let series = clean_amazon_series(&cap[2]);
            if !series.is_empty() {
                return (Some(series), parse_series_index(&cap[1]));
            }
        }
        let label = first(node, "[class*='rpi-attribute-label']");
        let value = first(node, "[class*='rpi-attribute-value']");
        if !value.is_empty() {
            let series = clean_amazon_series(&value);
            if !series.is_empty() {
                let idx = AMAZON_BOOK_NUM_RE
                    .captures(&label)
                    .and_then(|c| parse_series_index(&c[1]));
                return (Some(series), idx);
            }
        }
        if let Some((_, rest)) = full
            .split_once("Part of:")
            .or_else(|| full.split_once("part of:"))
        {
            let series = clean_amazon_series(rest);
            if !series.is_empty() {
                return (Some(series), None);
            }
        }
    }
    (None, None)
}

pub(crate) fn amazon_title_series(title: &str) -> Option<(String, String, f64)> {
    let cap = AMAZON_TITLE_SERIES_RE.captures(title)?;
    let idx = parse_series_index(&cap[3])?;
    let cleaned_title = cap[1].trim().to_owned();
    let cleaned_series = clean_amazon_series(&cap[2]);
    (!cleaned_title.is_empty() && !cleaned_series.is_empty()).then_some((
        cleaned_title,
        cleaned_series,
        idx,
    ))
}

pub(crate) fn is_amazon_publisher_label(label: &str) -> bool {
    matches!(
        label,
        "publisher"
            | "verlag"
            | "herausgeber"
            | "editore"
            | "éditeur"
            | "editeur"
            | "editor"
            | "editora"
            | "uitgever"
            | "utgivare"
            | "出版社"
    )
}

pub(crate) fn is_amazon_pubdate_label(label: &str) -> bool {
    label.starts_with("publication date")
        || label.starts_with("発売日")
        || matches!(
            label,
            "erscheinungstermin"
                | "erscheinungsdatum"
                | "date de publication"
                | "data di pubblicazione"
                | "fecha de publicación"
                | "fecha de publicacion"
                | "data de publicação"
                | "data de publicacao"
                | "publicatiedatum"
                | "utgivningsdatum"
                | "出版日期"
        )
}

pub(crate) fn is_amazon_language_label(label: &str) -> bool {
    label.starts_with("language")
        || matches!(
            label,
            "sprache" | "språk" | "lingua" | "idioma" | "langue" | "言語" | "taal" | "语种"
        )
}

pub(crate) fn is_amazon_author_role(contribution: &str) -> bool {
    let lower = contribution.to_lowercase();
    lower
        .split(|c: char| {
            c.is_whitespace() || matches!(c, '(' | ')' | '（' | '）' | ',' | ';' | '、')
        })
        .filter(|tok| !tok.is_empty())
        .any(|tok| {
            matches!(
                tok,
                "author"
                    | "autor"
                    | "autora"
                    | "autor/a"
                    | "autorin"
                    | "auteur"
                    | "auteure"
                    | "autore"
                    | "autrice"
                    | "författare"
                    | "forfattare"
                    | "著"
                    | "著者"
                    | "作者"
                    | "原著"
            )
        })
}

fn strip_bidi(s: &str) -> String {
    s.replace(['\u{200e}', '\u{200f}'], "")
}

fn detail_cell_pair(
    label_el: ElementRef<'_>,
    value_el: ElementRef<'_>,
) -> Option<(String, String)> {
    let raw_label = strip_bidi(&text(label_el));
    let label = raw_label
        .trim()
        .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ':' | '：'))
        .to_lowercase();
    let value = strip_bidi(&text(value_el)).trim().to_owned();
    (!label.is_empty() && !value.is_empty()).then_some((label, value))
}

pub(crate) fn amazon_detail_entry(item: ElementRef<'_>) -> Option<(String, String)> {
    if let (Some(th), Some(td)) = (
        item.select(&sel("th")).next(),
        item.select(&sel("td")).next(),
    ) {
        return detail_cell_pair(th, td);
    }
    if item.value().name().eq_ignore_ascii_case("tr") {
        let td_sel = sel("td");
        let mut tds = item.select(&td_sel);
        if let (Some(label_el), Some(value_el)) = (tds.next(), tds.next()) {
            return detail_cell_pair(label_el, value_el);
        }
    }
    if let Some(list_item) = item.select(&sel(".a-list-item")).next() {
        let mut spans = list_item
            .children()
            .filter_map(ElementRef::wrap)
            .filter(|e| e.value().name().eq_ignore_ascii_case("span"));
        if let (Some(label_el), Some(value_el)) = (spans.next(), spans.next())
            && let Some(pair) = detail_cell_pair(label_el, value_el)
        {
            return Some(pair);
        }
    }
    let s = strip_bidi(&text(item));
    let (raw_label, raw_value) = s.split_once([':', '：'])?;
    let label = raw_label.trim().to_lowercase();
    let value = raw_value.trim().to_owned();
    (!label.is_empty() && !value.is_empty()).then_some((label, value))
}

pub(crate) fn amazon_authors_from_dom(
    root: ElementRef<'_>,
    fallback_any_role: bool,
) -> Vec<String> {
    let mut authors = Vec::new();
    let mut fallback = Vec::new();
    for node in root.select(&sel("#byline .author, #bylineInfo .author")) {
        let author = first(node, "a");
        if author.is_empty() {
            continue;
        }
        let contribution = first(node, "[class*='contribution']");
        if contribution.is_empty() || is_amazon_author_role(&contribution) {
            if !authors.contains(&author) {
                authors.push(author);
            }
        } else if fallback_any_role && !fallback.contains(&author) {
            fallback.push(author);
        }
    }
    if authors.is_empty() && fallback_any_role {
        authors = fallback;
    }
    if authors.is_empty() {
        for link in root.select(&sel("#bylineInfo > a.a-link-normal")) {
            let author = text(link);
            if !author.is_empty() && !authors.contains(&author) {
                authors.push(author);
            }
        }
    }
    authors
}

pub(crate) fn clean_amazon_publisher(raw: &str) -> (String, Option<String>) {
    let trimmed = raw.trim();
    let embedded_date = trimmed.rfind('(').and_then(|open| {
        let close = trimmed[open + 1..].find(')')?;
        crate::parse_iso_date(&trimmed[open + 1..open + 1 + close])
    });
    let clean = trimmed
        .split(';')
        .next()
        .unwrap_or(trimmed)
        .split('(')
        .next()
        .unwrap_or(trimmed)
        .trim();
    let publisher = if clean.is_empty() {
        trimmed.to_owned()
    } else {
        clean.to_owned()
    };
    (publisher, embedded_date)
}

pub(crate) fn xml_children<'a>(
    n: Node<'a, 'a>,
    name: &'a str,
) -> impl Iterator<Item = Node<'a, 'a>> {
    n.children()
        .filter(move |c| c.is_element() && c.tag_name().name() == name)
}

pub(crate) fn xml_child_texts(n: Node<'_, '_>, name: &str) -> Vec<String> {
    xml_children(n, name)
        .filter_map(|x| x.text())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

pub(crate) fn strip_amazon_series_suffix(title: &mut String, series: &str, idx: &str) {
    if series.is_empty() || idx.is_empty() {
        return;
    }
    let suffixes = [
        format!(" ({series} Book {idx})").to_lowercase(),
        format!(" ({series}, Book {idx})").to_lowercase(),
        format!(" ({series} series Book {idx})").to_lowercase(),
        format!(" ({series} #{idx})").to_lowercase(),
    ];
    if let Some((pos, _)) = title
        .char_indices()
        .rev()
        .find(|&(i, _)| suffixes.contains(&title[i..].to_lowercase()))
    {
        title.truncate(pos);
        let trimmed_len = title.trim_end().len();
        title.truncate(trimmed_len);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Lookup, Providers, preferences::AMAZON_DOMAINS};
    use serde_json::json;

    #[test]
    fn amazon_suffix_supports_mx_and_all_configured_domains() {
        assert_eq!(amazon_suffix("mx"), Some("com.mx"));
        assert_eq!(amazon_suffix("uk"), Some("co.uk"));
        assert_eq!(amazon_suffix("br"), Some("com.br"));
        assert_eq!(amazon_suffix("invalid"), None);
        for &domain in AMAZON_DOMAINS {
            assert!(
                amazon_suffix(domain).is_some(),
                "AMAZON_DOMAINS entry {domain:?} missing from amazon_suffix"
            );
        }
    }

    #[test]
    fn amazon_id_honors_mx_preference_and_identifier() {
        let q = Lookup::default();
        let (region, id) = Providers::amazon_id(&q, &json!({"domain": "mx"}));
        assert_eq!(region, "mx");
        assert_eq!(id, None);

        let mut q_id = Lookup::default();
        q_id.identifiers
            .insert("amazon_mx".into(), "B012345678".into());
        let (region, id) = Providers::amazon_id(&q_id, &json!({"domain": "com"}));
        assert_eq!(region, "mx");
        assert_eq!(id.as_deref(), Some("B012345678"));

        // Case-insensitive mobi-asin and trimmed/lowercased ASIN normalization.
        assert_eq!(asin(" b012345678 ").as_deref(), Some("B012345678"));
        assert_eq!(asin("short"), None);
        let mut q_mobi = Lookup::default();
        q_mobi
            .identifiers
            .insert("MOBI-ASIN".into(), " b0abcdef12 ".into());
        let (region, id) =
            Providers::amazon_id(&q_mobi, &json!({"domain": "uk", "use_mobi_asin": true}));
        assert_eq!(region, "uk");
        assert_eq!(id.as_deref(), Some("B0ABCDEF12"));
    }
}
