//! Edelweiss direct-SKU metadata. Upstream disables its keyword route because it returns unrelated books.
use crate::{
    BookMetadata, Lookup, Providers,
    http::{FetchError, public_web_url},
    listings::{parse_page, sel, text},
    metadata::isbn,
};
use chrono::{DateTime, Datelike, NaiveDate};
use scraper::ElementRef;
use url::Url;

fn normalize_edelweiss_date(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.format("%Y-%m-%d").to_string());
    }
    if trimmed.len() == 4
        && trimmed.bytes().all(|b| b.is_ascii_digit())
        && trimmed
            .parse::<i32>()
            .is_ok_and(|y| (1000..=9999).contains(&y))
    {
        return Some(trimmed.to_owned());
    }
    if trimmed.len() == 7
        && trimmed.is_ascii()
        && trimmed.as_bytes()[4] == b'-'
        && trimmed[..4].bytes().all(|b| b.is_ascii_digit())
        && trimmed[5..7].bytes().all(|b| b.is_ascii_digit())
        && let Ok(y) = trimmed[..4].parse::<i32>()
        && let Ok(m) = trimmed[5..7].parse::<u32>()
        && (1000..=9999).contains(&y)
        && NaiveDate::from_ymd_opt(y, m, 1).is_some()
    {
        return Some(format!("{y:04}-{m:02}"));
    }
    // Normalize dotted month abbreviations (e.g., "Mar. 5, 2024", "Sept. 5, 2024").
    let cleaned = trimmed
        .split_whitespace()
        .map(|tok| {
            let no_dot = tok.trim_end_matches('.');
            if no_dot.eq_ignore_ascii_case("sept") {
                "Sep"
            } else {
                no_dot
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    for fmt in [
        "%Y-%m-%d",
        "%Y/%m/%d",
        "%m/%d/%Y",
        "%m-%d-%Y",
        "%B %e, %Y",
        "%b %e, %Y",
        "%B %e %Y",
        "%b %e %Y",
        "%e %B %Y",
        "%e %b %Y",
        "%e %B, %Y",
        "%e %b, %Y",
    ] {
        if let Ok(d) = NaiveDate::parse_from_str(&cleaned, fmt)
            && d.year() >= 1000
        {
            return Some(d.format("%Y-%m-%d").to_string());
        }
    }
    for fmt in ["%m/%d/%y", "%m-%d-%y"] {
        if let Ok(d) = NaiveDate::parse_from_str(&cleaned, fmt) {
            return Some(d.format("%Y-%m-%d").to_string());
        }
    }
    // Month + Year (e.g., "May 2024", "Mar 2024")
    let with_day = format!("1 {cleaned}");
    for fmt in ["%e %B %Y", "%e %b %Y"] {
        if let Ok(d) = NaiveDate::parse_from_str(&with_day, fmt)
            && d.year() >= 1000
        {
            return Some(format!("{:04}-{:02}", d.year(), d.month()));
        }
    }
    None
}

fn parse_edelweiss_ship_date(raw: &str) -> Option<String> {
    normalize_edelweiss_date(raw).or_else(|| {
        raw.split_once(':')
            .and_then(|(_, rest)| normalize_edelweiss_date(rest))
    })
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
        let cover = row
            .select(&sel("img[src]"))
            .find_map(|e| e.attr("src"))
            .and_then(|s| url.join(s.split('?').next()?).ok())
            .filter(public_web_url)
            .map(|s| s.to_string())
            .unwrap_or_default();
        self.remember_cover("Edelweiss", sku, isbns.first(), &cover)?;
        let mut url=Url::parse("https://www.edelweiss.plus/GetTreelineControl.aspx?controlName=/uc/product/two_Enhanced.ascx").unwrap();
        url.query_pairs_mut()
            .append_pair("sku", sku)
            .append_pair("idPrefix", &format!("content_1_{sku}"))
            .append_pair("mode", "0");
        let detail = parse_page(&self.get(url)?, "Edelweiss")?;
        m.insert(
            "comments",
            ["summary", "contributorbio", "quotes_reviews"]
                .iter()
                .filter_map(|key| {
                    detail
                        .select(&sel("[id]"))
                        .find(|e| e.attr("id") == Some(&format!("desc_{sku}{key}-content")))
                        .map(text)
                        .filter(|s| !s.is_empty())
                })
                .collect::<Vec<_>>()
                .join("\n"),
        );
        Ok(Some(m))
    }
}

#[cfg(test)]
mod tests {
    use super::{normalize_edelweiss_date, parse_edelweiss_ship_date};

    #[test]
    fn edelweiss_dates_normalize_to_iso() {
        assert_eq!(
            normalize_edelweiss_date("05/14/2024").as_deref(),
            Some("2024-05-14")
        );
        assert_eq!(
            normalize_edelweiss_date("5/4/2024").as_deref(),
            Some("2024-05-04")
        );
        assert_eq!(
            normalize_edelweiss_date("05/14/24").as_deref(),
            Some("2024-05-14")
        );
        assert_eq!(
            normalize_edelweiss_date("May 14, 2024").as_deref(),
            Some("2024-05-14")
        );
        assert_eq!(
            normalize_edelweiss_date("Mar. 5, 2024").as_deref(),
            Some("2024-03-05")
        );
        assert_eq!(
            normalize_edelweiss_date("Sept. 9, 2024").as_deref(),
            Some("2024-09-09")
        );
        assert_eq!(
            normalize_edelweiss_date("May 2024").as_deref(),
            Some("2024-05")
        );
        assert_eq!(
            normalize_edelweiss_date("2024-05-14").as_deref(),
            Some("2024-05-14")
        );
        assert_eq!(
            normalize_edelweiss_date("2024-05").as_deref(),
            Some("2024-05")
        );
        assert_eq!(normalize_edelweiss_date("2024").as_deref(), Some("2024"));
        assert_eq!(
            normalize_edelweiss_date("2024-05-14T00:00:00Z").as_deref(),
            Some("2024-05-14")
        );
        assert_eq!(normalize_edelweiss_date("2024-+5"), None);
        assert_eq!(normalize_edelweiss_date("TBD"), None);
        assert_eq!(normalize_edelweiss_date(""), None);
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
}
