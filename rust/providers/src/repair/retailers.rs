use super::{Batch, Edition, language, normalize, trusted};
use crate::listings::{asin, first, parse_page, sel, text};
use regex::Regex;
use scraper::Html;
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap},
    sync::LazyLock,
};
use url::Url;

static BN_STREAM_ARG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"streamController\.enqueue\(("(?:\\.|[^"\\])*")\)"#).unwrap());
static AMAZON_SERIES_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\bBook\s+(\d+(?:\.\d+)?)\s+of\s+\d+\s*:\s*(.+)").unwrap());

fn string(v: &Value) -> String {
    v.as_str().unwrap_or("").into()
}
fn router<'a>(table: &'a [Value], obj: &'a Value, name: &str) -> Option<&'a Value> {
    obj.as_object()?.iter().find_map(|(k, v)| {
        let i: usize = k.strip_prefix('_')?.parse().ok()?;
        (table.get(i)?.as_str()? == name)
            .then(|| table.get(usize::try_from(v.as_u64()?).ok()?))
            .flatten()
    })
}
fn bn_product(doc: &Html, key: &str) -> Option<Edition> {
    for script in doc.select(&sel("script")) {
        let s = script.inner_html();
        let Some(cap) = BN_STREAM_ARG.captures(&s) else {
            continue;
        };
        let Ok(payload) = serde_json::from_str::<String>(&cap[1]) else {
            continue;
        };
        let Ok(table) = serde_json::from_str::<Vec<Value>>(&payload) else {
            continue;
        };
        for obj in &table {
            let field = |n| router(&table, obj, n);
            let nested = |n| {
                field(n)
                    .and_then(|v| router(&table, v, "value"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
            };
            if field("productType").and_then(Value::as_str) != Some("eBook")
                || field("handle").and_then(Value::as_str) != Some(key)
                || nested("ean") != key
            {
                continue;
            }
            let Some(publisher) = field("vendor")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let mut r = Edition {
                source: "Barnes & Noble".into(),
                title: field("title")?.as_str()?.into(),
                publisher: publisher.into(),
                pubdate: nested("publicationDate").chars().take(10).collect(),
                language: language(nested("language")),
                series: nested("seriesTitle").into(),
                ..Default::default()
            };
            for meta in field("metafields")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|v| table.get(v.as_u64()? as usize))
            {
                let value = router(&table, meta, "value")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                match router(&table, meta, "key").and_then(Value::as_str) {
                    Some("seriesNumber") => {
                        r.number = value
                            .parse::<f64>()
                            .ok()
                            .filter(|n| n.is_finite() && *n >= 0.)
                    }
                    Some("keyContributor") => {
                        if let Ok(list) = serde_json::from_str::<Vec<Value>>(value) {
                            r.authors = list
                                .iter()
                                .filter(|v| v["jobName"] == "Author")
                                .filter_map(|v| {
                                    v["fullName"]
                                        .as_str()
                                        .filter(|s| !s.is_empty())
                                        .map(str::to_owned)
                                })
                                .collect()
                        }
                    }
                    _ => (),
                }
            }
            return Some(r);
        }
    }
    None
}
pub(super) fn barnes(bytes: &[u8], key: &str) -> Result<Vec<Edition>, String> {
    let doc = parse_page(bytes, "Barnes & Noble").map_err(|e| e.to_string())?;
    let mut found = bn_product(&doc, key);
    let mut variants = false;
    for node in doc.select(&sel("script[type='application/ld+json']")) {
        let Ok(data) = serde_json::from_str::<Value>(&node.inner_html()) else {
            continue;
        };
        for group in data["@graph"]
            .as_array()
            .map(|g| g.as_slice())
            .unwrap_or(std::slice::from_ref(&data))
        {
            for item in group["hasVariant"].as_array().into_iter().flatten() {
                variants = true;
                if item["sku"] != key
                    || !item["bookFormat"]
                        .as_str()
                        .and_then(|s| s.rsplit('/').next())
                        .is_some_and(|s| s.eq_ignore_ascii_case("ebook"))
                {
                    continue;
                }
                let mut record = found.take().unwrap_or_else(|| Edition {
                    source: "Barnes & Noble".into(),
                    title: string(&item["name"]),
                    ..Default::default()
                });
                let base = Url::parse("https://www.barnesandnoble.com/w/").unwrap();
                if let Some(raw_url) = item["image"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    && let Ok(mut parsed) = base.join(raw_url)
                {
                    if parsed.scheme() == "http" {
                        let _ = parsed.set_scheme("https");
                    }
                    if trusted(&parsed) {
                        record.covers = vec![parsed.into()];
                    }
                }
                return Ok(vec![record]);
            }
        }
    }
    if found.is_none() && !variants {
        return Err("Could not read the B&N edition listing".into());
    }
    Ok(found.into_iter().collect())
}
pub(super) fn amazon_detail(doc: &Html, id: &str, expected: Option<&str>) -> Option<Edition> {
    let ids: BTreeSet<_> = doc
        .select(&sel("input#ASIN, input[name='ASIN']"))
        .filter_map(|n| n.attr("value"))
        .collect();
    if ids != BTreeSet::from([id]) {
        return None;
    }
    let mut fields = HashMap::new();
    for n in doc.select(&sel(
        "#detailBullets_feature_div li, table[id*='productDetails'] tr",
    )) {
        let chunks: Vec<_> = n
            .text()
            .map(|s| {
                s.trim_matches(|c: char| {
                    c.is_whitespace() || matches!(c, ':' | '\u{200e}' | '\u{200f}')
                })
            })
            .filter(|s| !s.is_empty())
            .collect();
        if chunks.len() >= 2 {
            fields.insert(chunks[0].to_lowercase(), chunks[1..].join(" "));
        }
    }
    for n in doc.select(&sel("[data-rpi-attribute-name]")) {
        let k = first(n, "[class*='rpi-attribute-label']");
        let v = first(n, "[class*='rpi-attribute-value']");
        if !k.is_empty() && !v.is_empty() {
            fields.insert(k.to_lowercase(), v);
        }
    }
    let kindle=doc.select(&sel("#productSubtitle, #binding, #formats .selected, #formats .a-button-selected, #tmmSwatches .selected, #tmmSwatches .a-button-selected")).any(|n|text(n).to_lowercase().contains("kindle"));
    if !(kindle
        || fields.contains_key("text-to-speech")
        || fields.contains_key("enhanced typesetting"))
    {
        return None;
    }
    let ids: BTreeSet<_> = ["isbn-13", "isbn-10", "isbn"]
        .iter()
        .filter_map(|k| normalize(fields.get(*k)?))
        .collect();
    if expected.is_some_and(|e| ids.len() != 1 || !ids.contains(e)) {
        return None;
    }
    let mut title = text(doc.select(&sel("#productTitle")).next()?);
    let mut authors = vec![];
    for n in doc.select(&sel("#bylineInfo .author")) {
        if text(n).contains("(Author)")
            || n.select(&sel("[class*='contribution']")).next().is_none()
        {
            let author = first(n, "a");
            if !author.is_empty() && !authors.contains(&author) {
                authors.push(author)
            }
        }
    }
    let mut series = String::new();
    let mut number = None;
    for n in doc.select(&sel(
        "#seriesBulletWidget_feature_div, #rpi-attribute-book_details-series",
    )) {
        if let Some(c) = AMAZON_SERIES_RE.captures(&text(n)) {
            number = c[1].parse::<f64>().ok();
            series = c[2].trim().into()
        }
    }
    if let Some(num) = number {
        let suffix = format!(" ({series} Book {num})");
        if title.to_lowercase().ends_with(&suffix.to_lowercase())
            && let Some(pos) = title
                .char_indices()
                .rev()
                .nth(suffix.chars().count() - 1)
                .map(|p| p.0)
        {
            title.truncate(pos)
        }
    }
    let mut covers = vec![format!(
        "https://ec2.images-amazon.com/images/P/{id}.01.MAIN._SCRM_.jpg"
    )];
    for (selector, key) in [
        ("#landingImage, #ebooksImgBlkFront", "data-old-hires"),
        ("#ebooksImgBlkFront", "src"),
    ] {
        for u in doc.select(&sel(selector)).filter_map(|n| n.attr(key)) {
            if Url::parse(u).is_ok_and(|url| trusted(&url)) && !covers.iter().any(|c| c == u) {
                covers.push(u.into())
            }
        }
    }
    let date = fields.remove("publication date").unwrap_or_default();
    Some(Edition {
        source: "Amazon Kindle".into(),
        title,
        authors,
        publisher: fields.remove("publisher").unwrap_or_default(),
        pubdate: chrono::NaiveDate::parse_from_str(&date, "%B %d, %Y")
            .map(|d| d.to_string())
            .unwrap_or(date),
        language: language(fields.get("language").map(String::as_str).unwrap_or("")),
        series,
        number,
        covers,
        listed_isbn: if ids.len() == 1 {
            ids.into_iter().next().unwrap()
        } else {
            String::new()
        },
        ..Default::default()
    })
}
impl Batch {
    fn kindle_page(&mut self, url: &str) -> Result<Html, String> {
        let data = self.fetch(url, 7_000_000).map_err(|e| {
            if matches!(e.code, 403 | 429 | 503) {
                self.kindle_pause = Some(e.message.clone());
            }
            e.message
        })?;
        parse_page(&data, "Amazon Kindle").map_err(|e| {
            let msg = e.to_string();
            self.kindle_pause = Some(msg.clone());
            msg
        })
    }
    pub(super) fn kindle(&mut self, key: &str, by_isbn: bool) -> Result<Vec<Edition>, String> {
        let mut ids = Vec::new();
        if by_isbn {
            let mut url = Url::parse("https://www.amazon.com/s").unwrap();
            url.query_pairs_mut()
                .append_pair("i", "digital-text")
                .append_pair("k", key);
            let doc = self.kindle_page(url.as_str())?;
            for n in doc.select(&sel("[data-asin]")) {
                if let Some(id) = n
                    .attr("data-asin")
                    .and_then(asin)
                    .filter(|s| s.starts_with('B'))
                    && !ids.contains(&id.to_string())
                {
                    ids.push(id.to_owned());
                    if ids.len() == 3 {
                        break;
                    }
                }
            }
        } else if asin(key).is_some() && key.starts_with('B') {
            ids.push(key.into())
        }
        let mut out = Vec::new();
        let mut error = None;
        for id in ids {
            match self.kindle_page(&format!("https://www.amazon.com/dp/{id}")) {
                Ok(doc) => {
                    if let Some(edition) = amazon_detail(&doc, &id, by_isbn.then_some(key)) {
                        out.push(edition)
                    }
                }
                Err(e) => {
                    if self.kindle_pause.is_some() {
                        return Err(e);
                    }
                    error = Some(e)
                }
            }
        }
        if out.is_empty()
            && let Some(error) = error
        {
            return Err(error);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn barnes_ignores_empty_image_string() {
        let html = br#"<html><head><script type="application/ld+json">{
            "@graph": [{
                "hasVariant": [{
                    "sku": "9780743273565",
                    "bookFormat": "https://schema.org/EBook",
                    "name": "Night Harbor",
                    "image": "   "
                }]
            }]
        }</script></head><body></body></html>"#;
        let editions = barnes(html, "9780743273565").unwrap();
        assert_eq!(editions.len(), 1);
        assert!(editions[0].covers.is_empty());
    }

    #[test]
    fn barnes_normalizes_relative_protocol_relative_and_http_image_urls() {
        let make = |img: &str| {
            format!(
                r#"<html><head><script type="application/ld+json">{{
                    "@graph": [{{
                        "hasVariant": [{{
                            "sku": "9780743273565",
                            "bookFormat": "https://schema.org/EBook",
                            "name": "Night Harbor",
                            "image": "{img}"
                        }}]
                    }}]
                }}</script></head><body></body></html>"#
            )
        };
        let proto = barnes(
            make("//images.barnesandnoble.com/c.jpg").as_bytes(),
            "9780743273565",
        )
        .unwrap();
        assert_eq!(
            proto[0].covers,
            vec!["https://images.barnesandnoble.com/c.jpg"]
        );

        let rel = barnes(make("/images/c.jpg").as_bytes(), "9780743273565").unwrap();
        assert_eq!(
            rel[0].covers,
            vec!["https://www.barnesandnoble.com/images/c.jpg"]
        );

        let http = barnes(
            make("http://images.barnesandnoble.com/c.jpg").as_bytes(),
            "9780743273565",
        )
        .unwrap();
        assert_eq!(
            http[0].covers,
            vec!["https://images.barnesandnoble.com/c.jpg"]
        );

        let untrusted = barnes(
            make("https://evil.example/c.jpg").as_bytes(),
            "9780743273565",
        )
        .unwrap();
        assert!(untrusted[0].covers.is_empty());
    }
}
