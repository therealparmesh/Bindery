//! Read metadata and cover from a selected Barnes & Noble NOOK ebook product URL.
use crate::http::{FetchError, Providers, host_matches, public_web_url};
use crate::listings::{parse_page, sel, text};
use serde_json::Value;
use url::Url;

const SITE: &str = "www.barnesandnoble.com";

fn product(s: &str) -> Option<Url> {
    let url = Url::parse(s).ok()?;
    let parts: Vec<_> = url.path_segments()?.collect();
    if url.scheme() != "https"
        || !public_web_url(&url)
        || url.host_str() != Some(SITE)
        || url.port().is_some()
        || parts.len() != 3
        || parts[0] != "w"
        || parts[1].is_empty()
        || parts[2].is_empty()
        || !parts[2].bytes().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let ean = url
        .query_pairs()
        .find(|(k, v)| k == "ean" && v.len() == 13 && v.bytes().all(|c| c.is_ascii_digit()))
        .map(|(_, v)| v.into_owned());
    let mut safe = url;
    safe.set_query(None);
    safe.set_fragment(None);
    if let Some(ean) = ean {
        safe.query_pairs_mut().append_pair("ean", &ean);
    }
    Some(safe)
}

pub(crate) fn groups(doc: &scraper::Html) -> Vec<Value> {
    doc.select(&sel("script[type='application/ld+json']"))
        .filter_map(|script| {
            let raw: String = script.text().collect();
            serde_json::from_str::<Value>(&raw).ok()
        })
        .flat_map(|mut data| match data.get_mut("@graph").map(Value::take) {
            Some(Value::Array(groups)) => groups,
            _ => vec![data],
        })
        .collect()
}

pub(crate) fn is_ebook(variant: &Value) -> bool {
    variant["bookFormat"]
        .as_str()
        .and_then(|s| s.rsplit('/').next())
        .is_some_and(|s| s.eq_ignore_ascii_case("ebook"))
}

fn bn_product_url(url: &Url) -> bool {
    product(url.as_str()).is_some()
}

fn bn_cover_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && public_web_url(url)
        && url.domain().is_some_and(|d| {
            d == "cdn.shopify.com"
                || ["barnesandnoble.com", "bn.com"]
                    .iter()
                    .any(|host| host_matches(d, host))
        })
}

pub(crate) fn image(base: &Url, value: &Value) -> Option<Url> {
    let images = value
        .as_array()
        .map_or(std::slice::from_ref(value), Vec::as_slice);
    images.iter().find_map(|item| {
        let raw = item
            .as_str()
            .or_else(|| item["url"].as_str())
            .or_else(|| item["contentUrl"].as_str())?
            .trim();
        if raw.is_empty() {
            return None;
        }
        let mut url = base.join(raw).ok()?;
        if url.scheme() == "http" {
            url.set_scheme("https").ok()?;
        }
        bn_cover_url(&url).then_some(url)
    })
}

fn edition(
    base: &Url,
    doc: &scraper::Html,
) -> Result<(Option<Url>, crate::BookMetadata), FetchError> {
    let author = doc
        .select(&sel(".product__contributor"))
        .next()
        .map(|node| {
            crate::metadata::join_authors(node.select(&sel("a[href*='/authors/']")).map(text))
        })
        .unwrap_or_default();
    for group in groups(doc) {
        for edition in group["hasVariant"].as_array().into_iter().flatten() {
            if !is_ebook(edition) {
                continue;
            }
            let Some(link) = edition["url"]
                .as_str()
                .and_then(|raw| base.join(raw.trim()).ok())
                .and_then(|resolved| product(resolved.as_str()))
            else {
                continue;
            };
            if link.path() != base.path() || base.query().is_some_and(|q| link.query() != Some(q)) {
                continue;
            }
            let Some(title) = edition["name"].as_str().or_else(|| group["name"].as_str()) else {
                continue;
            };
            let mut metadata = crate::BookMetadata::default();
            metadata.insert("title", title.into());
            metadata.insert("authors", author);
            fn extract<'a>(v: &'a Value, source: &str) -> Option<&'a str> {
                v.as_str().or_else(|| {
                    (source == "publisher")
                        .then(|| v["name"].as_str())
                        .flatten()
                })
            }
            for (key, source) in [
                ("publisher", "publisher"),
                ("pubdate", "datePublished"),
                ("comments", "description"),
            ] {
                if let Some(value) =
                    extract(&edition[source], source).or_else(|| extract(&group[source], source))
                {
                    if key == "pubdate" {
                        if let Some(iso) = crate::parse_iso_date(value) {
                            metadata.insert(key, iso);
                        }
                    } else {
                        metadata.insert(key, value.into());
                    }
                }
            }
            metadata.identifiers.insert("nook".into(), link.to_string());
            if let Some(id) = edition["sku"].as_str().and_then(crate::metadata::isbn) {
                metadata.identifiers.insert("isbn".into(), id);
            }
            metadata.insert(
                "identifiers",
                metadata
                    .identifiers
                    .iter()
                    .map(|(k, v)| format!("{k}:{v}"))
                    .collect::<Vec<_>>()
                    .join(", "),
            );
            let cover_url = image(base, &edition["image"]);
            return Ok((cover_url, metadata));
        }
    }
    Err(
        "The product page did not identify the selected NOOK ebook edition."
            .to_owned()
            .into(),
    )
}

impl Providers {
    pub(crate) fn nook_metadata(
        &self,
        link: &str,
        cover: bool,
    ) -> Result<crate::BookMetadata, FetchError> {
        let url = product(link).ok_or("Enter a Barnes & Noble ebook product URL".to_owned())?;
        let (final_url, body) = self.request_final(url.clone(), None, Some(bn_product_url))?;
        let resolved_url = product(final_url.as_str()).unwrap_or(url);
        let doc = parse_page(&body, SITE)?;
        let (cover_url, mut m) = edition(&resolved_url, &doc)?;
        if cover && let Some(image) = cover_url {
            match self.request_final(image, None, Some(bn_cover_url)) {
                Ok((_, data)) if crate::metadata::image_dimensions(&data).is_some() => {
                    m.cover = Some(data)
                }
                Ok(_) => (),
                Err(e) => m.notices.push(e.to_string()),
            }
        }
        Ok(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_ld_script_text_does_not_html_escape_ampersands() {
        let html = r#"<html><head><script type="application/ld+json">{"publisher":{"name":"Simon & Schuster"},"url":"https://www.barnesandnoble.com/w/test/111?foo=1&ean=9780743273565"}</script></head></html>"#;
        let doc = scraper::Html::parse_document(html);
        let parsed = groups(&doc);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0]["publisher"]["name"], "Simon & Schuster");
        assert_eq!(
            parsed[0]["url"],
            "https://www.barnesandnoble.com/w/test/111?foo=1&ean=9780743273565"
        );
    }
}
