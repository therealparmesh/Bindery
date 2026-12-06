//! Edelweiss direct-SKU metadata. Upstream disables its keyword route because it returns unrelated books.
use crate::{
    BookMetadata, Lookup, Providers,
    http::FetchError,
    listings::{parse_page, sel, text},
    metadata::isbn,
};
use scraper::ElementRef;
use url::Url;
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
        let bytes = self.request(url, Some(&body))?;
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
                .collect::<Vec<_>>()
                .join(", "),
        );
        let date = value("[class*=pev_shipDate]");
        if let Some(d) = date.split(':').next_back().map(str::trim) {
            m.insert("pubdate", d.into());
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
            .and_then(|s| Url::parse(s.split('?').next()?).ok())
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
                })
                .collect::<Vec<_>>()
                .join("\n"),
        );
        Ok(Some(m))
    }
}
