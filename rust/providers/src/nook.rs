//! The public NOOK collection has searchable featured editions. Full-store search is browser-only.
use crate::http::{FetchError, Providers, public_web_url};
use crate::listings::{Listing, attr, first, parse_page, sel, text, usable_link};
use std::collections::HashSet;
use url::Url;

const SITE: &str = "www.barnesandnoble.com";
const COLLECTION: &str = "https://www.barnesandnoble.com/collections/ebooks-nook";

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

fn edition(base: &Url, doc: &scraper::Html) -> Result<(Listing, crate::BookMetadata), FetchError> {
    let author = doc
        .select(&sel(".product__contributor"))
        .next()
        .map(|node| {
            node.select(&sel("a[href*='/authors/']"))
                .map(text)
                .collect::<Vec<_>>()
                .join(" & ")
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
                let offer = &edition["offers"];
                let price = match (offer["price"].as_str(), offer["priceCurrency"].as_str()) {
                    (Some(p), Some("USD")) => format!("${p}"),
                    (Some(p), Some(currency)) => format!("{p} {currency}"),
                    _ => String::new(),
                };
                let mut metadata = crate::BookMetadata::default();
                metadata.insert("title", title.into());
                metadata.insert("authors", author.clone());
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
                return Ok((
                    Listing {
                        title: title.into(),
                        authors: author,
                        formats: "Nook".into(),
                        price,
                        link: link.into(),
                        cover_url: image(base, edition["image"].as_str().unwrap_or_default()),
                    },
                    metadata,
                ));
            }
        }
    }
    Err(
        "The product page did not identify the selected NOOK ebook edition."
            .to_owned()
            .into(),
    )
}

pub(crate) fn page(
    base: &Url,
    bytes: &[u8],
    query: &str,
    limit: usize,
) -> Result<Vec<Listing>, FetchError> {
    let doc = parse_page(bytes, SITE)?;
    if limit == 0 {
        return Ok(Vec::new());
    }
    if product(base.as_str()).is_some() {
        return Ok(vec![edition(base, &doc)?.0]);
    }
    let mut seen = HashSet::new();
    let mut hits = Vec::new();
    let query = query.trim().to_lowercase();
    for item in doc.select(&sel(".carousel-product-item")) {
        if !first(item, ".carousel-card__format").eq_ignore_ascii_case("ebook") {
            continue;
        }
        let title = first(item, ".carousel-card__title");
        let authors = first(item, ".carousel-card__author");
        let link = usable_link(
            base,
            &attr(item, ".carousel-product-item__title-link", "href"),
            SITE,
        );
        let Some(url) = product(&link) else { continue };
        let fields = format!(
            "{} {} {}",
            title.to_lowercase(),
            authors.to_lowercase(),
            url.query().unwrap_or_default()
        );
        if title.is_empty()
            || !query.split_whitespace().all(|term| fields.contains(term))
            || !seen.insert(link.clone())
        {
            continue;
        }
        hits.push(Listing {
            title,
            authors,
            price: first(item, ".product-item-card__current-price"),
            formats: "Nook".into(),
            link,
            cover_url: image(base, &attr(item, "img", "src")),
        });
        if hits.len() == limit {
            break;
        }
    }
    if hits.is_empty() {
        return Err("No match in the featured NOOK collection. Use the retailer’s search to check its full catalogue.".to_owned().into());
    }
    Ok(hits)
}

impl Providers {
    pub(crate) fn nook_metadata(
        &self,
        link: &str,
        cover: bool,
    ) -> Result<crate::BookMetadata, FetchError> {
        let url = product(link).ok_or("Enter a Barnes & Noble ebook product URL".to_owned())?;
        let doc = parse_page(&self.get(url.clone())?, SITE)?;
        let (listing, mut m) = edition(&url, &doc)?;
        if cover && !listing.cover_url.is_empty() {
            let image = Url::parse(&listing.cover_url).map_err(|e| e.to_string())?;
            if image.domain().is_some_and(|d| {
                d == "cdn.shopify.com"
                    || d == "images.barnesandnoble.com"
                    || d.ends_with(".barnesandnoble.com")
            }) {
                match self.get(image) {
                    Ok(data) if !data.is_empty() => m.cover = Some(data),
                    Ok(_) => (),
                    Err(e) => m.notices.push(e.to_string()),
                }
            }
        }
        Ok(m)
    }
    pub(crate) fn nook_search(&self, query: &str, limit: usize) -> Result<Vec<Listing>, String> {
        let url = if query.contains("://") {
            product(query.trim())
                .ok_or("Enter a Barnes & Noble product URL or a title, author or ISBN.")?
        } else {
            Url::parse(COLLECTION).unwrap()
        };
        let data = self.get(url.clone()).map_err(|e| e.to_string())?;
        page(&url, &data, query, limit).map_err(|e| e.to_string())
    }
}
