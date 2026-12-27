use crate::http::FetchError;
use scraper::{ElementRef, Html, Selector};
use std::{
    collections::HashMap,
    sync::{LazyLock, RwLock},
};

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

pub(crate) fn first(e: ElementRef<'_>, css: &str) -> String {
    e.select(&sel(css)).next().map(text).unwrap_or_default()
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

pub(crate) fn amazon_suffix(region: &str) -> Option<&str> {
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

pub(crate) fn asin(value: &str) -> Option<&str> {
    (value.len() == 10
        && value
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()))
    .then_some(value)
}

pub(crate) fn dp_asin(link: &str) -> Option<&str> {
    let id = link.split("/dp/").nth(1)?.split(['/', '?', '#']).next()?;
    asin(id)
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
    }
}
