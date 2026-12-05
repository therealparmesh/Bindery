use crate::http::FetchError;
use scraper::{ElementRef, Html, Selector};

pub(crate) fn sel(css: &str) -> Selector {
    Selector::parse(css).expect("valid built-in CSS selector")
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
