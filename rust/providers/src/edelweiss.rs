//! Edelweiss direct-SKU metadata. Upstream disables its keyword route because it returns unrelated books.
use crate::{
    BookMetadata, Lookup, Providers,
    http::{FetchError, public_web_url},
    listings::{parse_page, sel, text, visible_text},
    metadata::isbn,
};
use regex::Regex;
use scraper::ElementRef;
use std::sync::LazyLock;
use url::Url;

static EDELWEISS_RATING_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)width:\s*(\d+)px;.*max-width:\s*(\d+)px").unwrap());

fn parse_edelweiss_ship_date(raw: &str) -> Option<String> {
    crate::parse_iso_date(raw).or_else(|| {
        raw.split_once(':')
            .and_then(|(_, rest)| crate::parse_iso_date(rest))
    })
}

fn parse_edelweiss_rating(row: ElementRef<'_>) -> Option<String> {
    for bar in row
        .select(&sel("[class*=bgdColorCommunity][style]"))
        .filter_map(|e| e.attr("style"))
    {
        if let Some(cap) = EDELWEISS_RATING_RE.captures(bar) {
            let width = cap[1].parse::<f64>().ok()?;
            let max_width = cap[2].parse::<f64>().ok()?;
            if max_width > 0.0 {
                let rating = width / max_width;
                if rating.is_finite() && rating > 0.0 {
                    return Some(rating.to_string());
                }
            }
            return None;
        }
    }
    None
}

fn parse_edelweiss_cover_url(row: ElementRef<'_>, base: &Url) -> String {
    row.select(&sel("img[src]"))
        .find_map(|e| {
            let raw = e.attr("src")?.split('?').next()?.trim();
            if raw.is_empty() || raw.starts_with('/') {
                return None;
            }
            base.join(raw).ok().filter(public_web_url).map(String::from)
        })
        .unwrap_or_default()
}

impl Providers {
    pub(crate) fn edelweiss(&self, q: &Lookup) -> Result<Option<BookMetadata>, FetchError> {
        let Some(sku) = q.identifiers.get("edelweiss") else {
            return Ok(None);
        };
        if sku.is_empty()
            || sku.len() > 128
            || !sku
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        {
            return Err("Invalid Edelweiss SKU".to_owned().into());
        }
        let url=Url::parse("https://www.edelweiss.plus/GetTreelineControl.aspx?controlName=/uc/listviews/ListView_Title_Multi.ascx").unwrap();
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs([
                ("skus", sku.as_str()),
                ("drc", "0"),
                ("startPosition", "0"),
                ("sequence", "1"),
                ("selected", "0"),
                ("itemID", "0"),
                ("orderID", "0"),
                ("mailingID", ""),
                ("tContentWidth", "926"),
                ("originalOrder", "0"),
                ("selectedOrderID", "0"),
                ("selectedSortColumn", "0"),
                ("listType", "1"),
                ("resultType", "32"),
                ("blockView", "1"),
            ])
            .finish();
        let bytes = self.request(url.clone(), Some(&body))?;
        let page = parse_page(&bytes, "Edelweiss")?;
        let Some(row) = page
            .select(&sel("div[data-priority]"))
            .find(|e| {
                e.attr("id")
                    .is_some_and(|id| id.ends_with(&format!("-{sku}")))
            })
            .and_then(|e| e.parent())
            .and_then(|e| e.parent())
            .and_then(ElementRef::wrap)
        else {
            return Ok(None);
        };
        let value = |css: &str| row.select(&sel(css)).next().map(text).unwrap_or_default();
        if value("[class*=pev_format]")
            .to_lowercase()
            .split_whitespace()
            .any(|s| s.contains("audio") || s.contains("mp3"))
        {
            return Ok(None);
        }
        let title = row
            .select(&sel("[id]"))
            .find(|e| e.attr("id") == Some(&format!("title_{sku}")))
            .map(text)
            .unwrap_or_default();
        if title.is_empty() {
            return Ok(None);
        }
        let mut m = BookMetadata::default();
        m.insert("title", title);
        m.identifiers.insert("edelweiss".into(), sku.clone());
        m.insert(
            "authors",
            crate::metadata::join_authors(
                row.select(&sel("[class*=pev_contributor][title]"))
                    .filter_map(|e| e.attr("title"))
                    .flat_map(|s| s.split(','))
                    .map(str::trim),
            ),
        );
        m.insert("publisher", value("[class*=headerPublisher]"));
        m.insert(
            "tags",
            value("[class*=pev_categories]")
                .split('/')
                .map(|s| s.trim().trim_start_matches('&').trim())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(", "),
        );
        if let Some(rating) = parse_edelweiss_rating(row) {
            m.insert("rating", rating);
        }
        let date = value("[class*=pev_shipDate]");
        if let Some(d) = parse_edelweiss_ship_date(&date) {
            m.insert("pubdate", d);
        }
        let mut isbns = value("[class*=pev_sku]")
            .split(',')
            .filter_map(|v| isbn(v.trim()))
            .collect::<Vec<_>>();
        isbns.sort_by_key(|x| std::cmp::Reverse(x.len()));
        if let Some(n) = isbns.first() {
            m.identifiers.insert("isbn".into(), n.clone());
        }
        let cover = parse_edelweiss_cover_url(row, &url);
        self.remember_cover("Edelweiss", sku, isbns.first(), &cover)?;
        let mut url=Url::parse("https://www.edelweiss.plus/GetTreelineControl.aspx?controlName=/uc/product/two_Enhanced.ascx").unwrap();
        url.query_pairs_mut()
            .append_pair("sku", sku)
            .append_pair("idPrefix", &format!("content_1_{sku}"))
            .append_pair("mode", "0");
        match self
            .get(url)
            .and_then(|bytes| parse_page(&bytes, "Edelweiss"))
        {
            Ok(detail) => {
                m.insert(
                    "comments",
                    ["summary", "contributorbio", "quotes_reviews"]
                        .iter()
                        .filter_map(|key| {
                            let target_id = format!("desc_{key}{sku}-content");
                            detail
                                .select(&sel("[id]"))
                                .find(|e| e.attr("id") == Some(target_id.as_str()))
                                .map(visible_text)
                                .filter(|s| !s.is_empty())
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                );
            }
            Err(err) => m.notices.push(err.to_string()),
        }
        Ok(Some(m))
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_edelweiss_cover_url, parse_edelweiss_rating, parse_edelweiss_ship_date};
    use crate::parse_iso_date;
    use url::Url;

    #[test]
    fn edelweiss_dates_normalize_to_iso() {
        assert_eq!(parse_iso_date("05/14/2024").as_deref(), Some("2024-05-14"));
        assert_eq!(parse_iso_date("5/4/2024").as_deref(), Some("2024-05-04"));
        assert_eq!(parse_iso_date("05/14/24").as_deref(), Some("2024-05-14"));
        assert_eq!(
            parse_iso_date("May 14, 2024").as_deref(),
            Some("2024-05-14")
        );
        assert_eq!(
            parse_iso_date("Mar. 5, 2024").as_deref(),
            Some("2024-03-05")
        );
        assert_eq!(
            parse_iso_date("Sept. 9, 2024").as_deref(),
            Some("2024-09-09")
        );
        assert_eq!(parse_iso_date("May 2024").as_deref(), Some("2024-05"));
        assert_eq!(parse_iso_date("2024-05-14").as_deref(), Some("2024-05-14"));
        assert_eq!(parse_iso_date("2024-05").as_deref(), Some("2024-05"));
        assert_eq!(parse_iso_date("2024").as_deref(), Some("2024"));
        assert_eq!(
            parse_iso_date("2024-05-14T00:00:00Z").as_deref(),
            Some("2024-05-14")
        );
        assert_eq!(parse_iso_date("2024-+5"), None);
        assert_eq!(parse_iso_date("TBD"), None);
        assert_eq!(parse_iso_date(""), None);
    }

    #[test]
    fn edelweiss_ship_date_preserves_rfc3339_timestamps_with_and_without_label() {
        assert_eq!(
            parse_edelweiss_ship_date("2024-05-14T00:00:00Z").as_deref(),
            Some("2024-05-14")
        );
        assert_eq!(
            parse_edelweiss_ship_date("On Sale: 2024-05-14T00:00:00Z").as_deref(),
            Some("2024-05-14")
        );
        assert_eq!(
            parse_edelweiss_ship_date("Pub Date: 05/12/2020").as_deref(),
            Some("2020-05-12")
        );
        assert_eq!(
            parse_edelweiss_ship_date("On Sale: 05/14/2024").as_deref(),
            Some("2024-05-14")
        );
        assert_eq!(parse_edelweiss_ship_date("On Sale: TBD"), None);
    }

    #[test]
    fn edelweiss_rating_matches_calibre_community_bar_scale() {
        let parse = |html: &str| {
            let doc = scraper::Html::parse_fragment(html);
            parse_edelweiss_rating(doc.root_element())
        };
        assert_eq!(
            parse(
                r#"<div class="bar bgdColorCommunity" style="width: 40px; max-width: 50px"></div>"#
            )
            .as_deref(),
            Some("0.8")
        );
        assert_eq!(
            parse(
                r#"<span class="bgdColorCommunity" style="width: 80px; background: red; max-width: 20px;"></span>"#
            )
            .as_deref(),
            Some("4")
        );
        // Zero width or zero max-width yields no rating (matching Calibre's `if rating:`).
        assert_eq!(
            parse(r#"<div class="bgdColorCommunity" style="width: 0px; max-width: 50px"></div>"#),
            None
        );
        assert_eq!(
            parse(r#"<div class="bgdColorCommunity" style="width: 40px; max-width: 0px"></div>"#),
            None
        );
        // Unrelated styles or missing community bar yield None.
        assert_eq!(
            parse(r#"<div class="bgdColorCommunity" style="height: 10px"></div>"#),
            None
        );
        assert_eq!(parse(r#"<div>no rating</div>"#), None);
    }

    #[test]
    fn edelweiss_cover_rejects_site_relative_placeholder_paths() {
        let base = Url::parse("https://www.edelweiss.plus/GetTreelineControl.aspx").unwrap();
        let parse = |html: &str| {
            let doc = scraper::Html::parse_fragment(html);
            parse_edelweiss_cover_url(doc.root_element(), &base)
        };
        assert_eq!(
            parse(r#"<img src="https://images.example/9780743273565.jpg?small">"#),
            "https://images.example/9780743273565.jpg"
        );
        assert_eq!(parse(r#"<img src="/images/no-cover.png">"#), "");
        assert_eq!(parse(r#"<img src="  /images/no-cover.png?v=1  ">"#), "");
        assert_eq!(parse(r#"<img src="//images.example/placeholder.png">"#), "");
        assert_eq!(parse(r#"<img src="?small">"#), "");
        assert_eq!(parse(r#"<img src="   ">"#), "");
        assert_eq!(
            parse(
                r#"<img src="/images/badge.png"><img src="https://images.example/real-cover.jpg?w=200">"#
            ),
            "https://images.example/real-cover.jpg"
        );
    }
}
