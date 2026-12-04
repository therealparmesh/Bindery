use crate::http::{FetchError, Providers, public_web_url};
use scraper::{ElementRef, Html, Selector};
use std::collections::HashSet;
use url::Url;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Listing {
    pub title: String,
    pub authors: String,
    pub price: String,
    pub formats: String,
    pub link: String,
    pub cover_url: String,
}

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
        || first(doc.root_element(),"title").eq_ignore_ascii_case("Access Denied") {
        return Err(FetchError::Refused(format!("{host} requested verification.")));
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
fn store_region(store: &str) -> Option<&'static str> {
    match store {
        "Amazon Kindle" => Some("com"),
        "Amazon UK Kindle" => Some("uk"),
        "Amazon AU Kindle" => Some("au"),
        "Amazon CA Kindle" => Some("ca"),
        "Amazon IN Kindle" => Some("in"),
        "Amazon FR Kindle" => Some("fr"),
        "Amazon DE Kindle" => Some("de"),
        "Amazon IT Kindle" => Some("it"),
        "Amazon ES Kindle" => Some("es"),
        _ => None,
    }
}
pub(crate) fn usable_link(base: &Url, href: &str, domain: &str) -> String {
    if href.is_empty() {
        return String::new();
    }
    base.join(href)
        .ok()
        .filter(|u| {
            public_web_url(u)
                && u.domain().is_some_and(|h| {
                    h == domain || h.strip_suffix(domain).is_some_and(|s| s.ends_with('.'))
                })
        })
        .map(String::from)
        .unwrap_or_default()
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

pub fn website_search(store: &str, query: &str) -> Option<String> {
    if store == "Barnes and Noble" {
        let mut u = Url::parse("https://www.barnesandnoble.com/search").ok()?;
        u.query_pairs_mut().append_pair("q", query);
        return Some(u.into());
    }
    search_url(store, query).ok().map(String::from)
}

fn search_url(store: &str, query: &str) -> Result<Url, String> {
    if let Some(region) = store_region(store) {
        let mut u = Url::parse(&format!(
            "https://www.amazon.{}/s/",
            amazon_suffix(region).unwrap()
        ))
        .unwrap();
        let mut pairs = u.query_pairs_mut();
        if matches!(region, "com" | "fr" | "es") {
            pairs.append_pair("i", "digital-text");
        } else {
            pairs.append_pair("url", "search-alias=digital-text");
        }
        pairs.append_pair("k", query);
        drop(pairs);
        return Ok(u);
    }
    match store {
        "Google Books" => {
            let mut u = Url::parse("https://www.google.com/search").unwrap();
            u.query_pairs_mut()
                .append_pair("tbm", "bks")
                .append_pair("q", query);
            Ok(u)
        }
        "Barnes and Noble" => {
            let mut u = Url::parse("https://www.barnesandnoble.com/s").unwrap();
            u.path_segments_mut()
                .unwrap()
                .push(&query.split_whitespace().collect::<Vec<_>>().join("-"));
            u.query_pairs_mut()
                .append_pair("keyword", query)
                .append_pair("store", "ebook")
                .append_pair("view", "list");
            Ok(u)
        }
        _ => Err(format!("Unknown bookstore: {store}")),
    }
}

fn amazon_listing(item: ElementRef<'_>, url: &Url, suffix: &str) -> Option<Listing> {
    if item.value().classes().any(|c| c == "AdHolder") {
        return None;
    }
    let id = item
        .select(&sel(".a-row.a-size-base.a-color-base a[href*='/dp/']"))
        .find_map(|e| {
            let href = e.attr("href")?;
            if text(e).to_lowercase().contains("kindle")
                || href.to_lowercase().contains("-ebook/dp/")
            {
                dp_asin(href).or_else(|| asin(item.attr("data-asin")?))
            } else {
                None
            }
        })?;
    let title = first(item, "h2");
    if title.is_empty() {
        return None;
    }
    let mut authors = String::new();
    for row in item.select(&sel(".a-row")) {
        let elements: Vec<_> = row.child_elements().collect();
        if let Some(i) = elements.iter().position(|e| {
            e.value().name() == "span" && e.attr("class").map(str::trim) == Some("a-size-base")
        }) {
            authors = elements
                .iter()
                .skip(i + 1)
                .copied()
                .map(text)
                .take_while(|s| s != "|")
                .collect::<Vec<_>>()
                .join(" ")
                .replace(" ,", ",");
            if !authors.is_empty() {
                break;
            }
        }
    }
    let mut price = first(item, ".a-price .a-offscreen");
    if !price.chars().any(|c| matches!(c, '1'..='9')) {
        static MONEY: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(
                r"(?:[$€£¥₹]|R\$|[A-Z]{2,3}\$?)\s?\d[\d.,]*|\d[\d.,]*\s?(?:[$€£¥₹]|[A-Z]{2,3}\b)",
            )
            .unwrap()
        });
        if let Some(v) = item
            .select(&sel(".a-row.a-color-secondary span"))
            .find_map(|e| MONEY.find(&text(e)).map(|m| m.as_str().to_owned()))
        {
            price = v;
        }
    }
    let cover_url = url
        .join(&attr(item, "img.s-image", "src"))
        .ok()
        .filter(|u| u != url && public_web_url(u))
        .map(String::from)
        .unwrap_or_default();
    Some(Listing {
        title,
        authors,
        price,
        cover_url,
        formats: "Kindle".into(),
        link: format!("https://amazon.{suffix}/dp/{id}"),
    })
}

pub(crate) fn parse_listings(
    store: &str,
    url: &Url,
    bytes: &[u8],
    limit: usize,
) -> Result<Vec<Listing>, FetchError> {
    let doc = parse_page(bytes, url.host_str().unwrap_or_default())?;
    let mut rows = Vec::new();
    if limit == 0 {
        return Ok(rows);
    }
    if let Some(region) = store_region(store) {
        let mut seen = HashSet::new();
        for item in doc.select(&sel("[data-component-type='s-search-result'][data-asin]")) {
            if let Some(row) = amazon_listing(item, url, amazon_suffix(region).unwrap())
                && seen.insert(row.link.clone())
            {
                rows.push(row);
            }
            if rows.len() >= limit {
                break;
            }
        }
    } else if store == "Barnes and Noble" {
        for item in doc.select(&sel("#gridView .product-shelf-tile-book")) {
            let title = first(item, ".product-shelf-title a");
            let link = usable_link(
                url,
                &attr(item, ".product-shelf-title a", "href"),
                "barnesandnoble.com",
            );
            if title.is_empty() || link.is_empty() {
                continue;
            }
            let image = attr(item, ".product-shelf-image img", "src");
            let cover_url = (!image.is_empty())
                .then(|| url.join(&image).ok())
                .flatten()
                .filter(public_web_url)
                .map(String::from)
                .unwrap_or_default();
            rows.push(Listing {
                title,
                authors: first(item, ".product-shelf-author a"),
                price: item
                    .select(&sel(".product-shelf-pricing .current span"))
                    .last()
                    .map(text)
                    .unwrap_or_default(),
                formats: "Nook".into(),
                link,
                cover_url,
            });
            if rows.len() >= limit {
                break;
            }
        }
    } else if store == "Google Books" {
        for item in doc.select(&sel("#rso > div")) {
            let Some(h) = item.select(&sel("h3")).next() else {
                continue;
            };
            let Some(anchor) = h
                .ancestors()
                .filter_map(ElementRef::wrap)
                .find(|e| e.value().name() == "a")
            else {
                continue;
            };
            let link = usable_link(url, anchor.attr("href").unwrap_or_default(), "google.com");
            let mut authors = item
                .select(&sel("a.fl[href]"))
                .map(text)
                .collect::<Vec<_>>();
            while authors.last().is_some_and(|s| {
                matches!(
                    s.to_lowercase().as_str(),
                    "preview" | "read" | "more editions"
                )
            }) {
                authors.pop();
            }
            if link.is_empty() || authors.is_empty() {
                continue;
            }
            rows.push(Listing {
                title: text(h),
                authors: authors.join(" & "),
                link,
                ..Default::default()
            });
            if rows.len() >= limit {
                break;
            }
        }
    }
    Ok(rows)
}

/// Parse a captured response using the same retailer parser as an online lookup.
pub fn listing_page(
    store: &str,
    query: &str,
    bytes: &[u8],
    limit: usize,
) -> Result<Vec<Listing>, String> {
    if store == "Barnes and Noble" && !bytes.windows(8).any(|b| b == b"gridView") {
        let base = Url::parse(query).unwrap_or_else(|_| {
            Url::parse("https://www.barnesandnoble.com/collections/ebooks-nook").unwrap()
        });
        return crate::nook::page(&base, bytes, query, limit).map_err(|e| e.to_string());
    }
    let url = search_url(store, query)?;
    parse_listings(store, &url, bytes, limit).map_err(|e| e.to_string())
}

impl Providers {
    pub fn store_result_limit(&self) -> usize {
        self.prefs(std::path::Path::new("store/search.json"))["max_results"]
            .as_u64()
            .unwrap_or(15) as usize
    }

    pub fn search(&self, store: &str, query: &str, limit: usize) -> Result<Vec<Listing>, String> {
        if query.trim().is_empty() {
            return Err("Enter a title, author or ISBN.".into());
        }
        if store == "Barnes and Noble" {
            return self.nook_search(query, limit);
        }
        let url = search_url(store, query)?;
        let data = self.get(url.clone()).map_err(|e| e.to_string())?;
        parse_listings(store, &url, &data, limit).map_err(|e| e.to_string())
    }
    pub fn details(&self, store: &str, listing: &Listing) -> Result<Listing, String> {
        if store == "Barnes and Noble" {
            return self
                .nook_search(&listing.link, 1)?
                .into_iter()
                .next()
                .ok_or_else(|| "NOOK edition unavailable".into());
        }
        if store != "Google Books" {
            return Ok(listing.clone());
        }
        let base = Url::parse("https://books.google.com/").unwrap();
        let safe = usable_link(&base, &listing.link, "google.com");
        let url = Url::parse(&safe).map_err(|_| "Invalid Google Books detail link")?;
        let doc = parse_page(&self.get(url).map_err(|e| e.to_string())?, "Google Books")
            .map_err(|e| e.to_string())?;
        let el = doc.root_element();
        let mut out = listing.clone();
        out.cover_url = attr(el, ".sidebarcover img", "src");
        let price = first(el, "#gb-get-book-container a");
        out.price = if price.to_lowercase().contains("read") {
            "Unknown".to_owned()
        } else if price.is_empty() || price.to_lowercase().contains("free") {
            "$0.00".into()
        } else {
            price
                .split(" - ")
                .last()
                .unwrap_or(&price)
                .trim()
                .to_owned()
        };
        out.formats = el
            .select(&sel(".download-panel-div a"))
            .map(text)
            .collect::<Vec<_>>()
            .join(", ")
            .to_uppercase();
        Ok(out)
    }
}
