//! Read metadata and cover from a selected Barnes & Noble NOOK ebook product URL.
use crate::http::{FetchError, Providers, public_web_url};
use crate::listings::{parse_page, sel, text};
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

fn image(base: &Url, value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    base.join(value)
        .ok()
        .filter(public_web_url)
        .map(String::from)
        .unwrap_or_default()
}

fn edition(base: &Url, doc: &scraper::Html) -> Result<(String, crate::BookMetadata), FetchError> {
    let author = doc
        .select(&sel(".product__contributor"))
        .next()
        .map(|node| {
            crate::metadata::join_authors(node.select(&sel("a[href*='/authors/']")).map(text))
        })
        .unwrap_or_default();
    for script in doc.select(&sel("script[type='application/ld+json']")) {
        let Ok(data) = serde_json::from_str::<serde_json::Value>(&script.inner_html()) else {
            continue;
        };
        for group in data["@graph"].as_array().into_iter().flatten() {
            for edition in group["hasVariant"].as_array().into_iter().flatten() {
                if edition["bookFormat"]
                    .as_str()
                    .and_then(|s| s.rsplit('/').next())
                    != Some("EBook")
                {
                    continue;
                }
                let Some(link) = edition["url"].as_str().and_then(product) else {
                    continue;
                };
                if link.path() != base.path()
                    || base.query().is_some_and(|q| link.query() != Some(q))
                {
                    continue;
                }
                let Some(title) = edition["name"].as_str().or_else(|| group["name"].as_str())
                else {
                    continue;
                };
                let mut metadata = crate::BookMetadata::default();
                metadata.insert("title", title.into());
                metadata.insert("authors", author);
                for (key, source) in [
                    ("publisher", "publisher"),
                    ("pubdate", "datePublished"),
                    ("comments", "description"),
                ] {
                    if let Some(value) = edition[source].as_str().or_else(|| group[source].as_str())
                    {
                        metadata.insert(key, value.into())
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
                let cover_url = image(base, edition["image"].as_str().unwrap_or_default());
                return Ok((cover_url, metadata));
            }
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
        let doc = parse_page(&self.get(url.clone())?, SITE)?;
        let (cover_url, mut m) = edition(&url, &doc)?;
        if cover && !cover_url.is_empty() {
            let image = Url::parse(&cover_url).map_err(|e| e.to_string())?;
            if image
                .domain()
                .is_some_and(|d| d == "cdn.shopify.com" || d.ends_with(".barnesandnoble.com"))
            {
                match self.get(image) {
                    Ok(data) if crate::metadata::image_dimensions(&data).is_some() => {
                        m.cover = Some(data)
                    }
                    Ok(_) => (),
                    Err(e) => m.notices.push(e.to_string()),
                }
            }
        }
        Ok(m)
    }
}
