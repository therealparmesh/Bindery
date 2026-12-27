//! Native port of Kindle hi-res covers 0.5.1 by Leonardo Brondani Schenkel (GPL-3.0).
use crate::{
    Lookup, Providers,
    http::{FetchError, public_web_url},
    listings::{asin as parse_asin, parse_page, sel, strict_kindle_asin},
};
use rusqlite::{OptionalExtension, params};
use std::{collections::BTreeSet, path::Path};
use url::Url;

pub const KINDLE_COVERS: &str = "Kindle hi-res covers";
const GOODREADS: &str = "https://www.goodreads.com/";
pub(crate) const CDN: &str = "ec2.images-amazon.com";
const FRESH: f64 = 86400.0;

#[derive(Clone, Debug)]
pub struct KindleCover {
    pub asin: String,
    pub image: Vec<u8>,
    pub dimensions: (u32, u32),
}
#[derive(Debug, Default)]
pub(crate) struct KindleCovers {
    pub editions: Vec<KindleCover>,
    pub notices: Vec<String>,
}

pub(crate) fn image_url(id: &str) -> String {
    format!("https://{CDN}/images/P/{id}.01.MAIN._SCRM_.jpg")
}

pub(crate) fn image_asin(url: &str) -> Option<&str> {
    let id = url.rsplit_once('/')?.1.split_once('.')?.0;
    (strict_kindle_asin(id) && url == image_url(id)).then_some(id)
}

fn goodreads_url(url: &Url) -> bool {
    public_web_url(url)
        && url.scheme() == "https"
        && matches!(url.host_str(), Some("goodreads.com" | "www.goodreads.com"))
        && url.port().is_none()
        && (url.path() == "/search"
            || url.path().starts_with("/book/show/")
            || url.path().starts_with("/work/editions/"))
}
fn edition_url(base: &Url, s: &str, prefix: &str) -> Option<Url> {
    let url = base.join(s).ok()?;
    (goodreads_url(&url) && url.path().starts_with(prefix)).then_some(url)
}
fn edition_ids(bytes: &[u8]) -> Result<BTreeSet<String>, FetchError> {
    let doc = parse_page(bytes, "Goodreads")?;
    Ok(doc
        .select(&sel(".dataValue"))
        .flat_map(|e| e.text())
        .map(str::trim)
        .filter(|s| strict_kindle_asin(s))
        .map(str::to_owned)
        .collect())
}
pub(crate) fn image_size(bytes: &[u8]) -> Option<(u32, u32)> {
    crate::metadata::image_dimensions(bytes).filter(|&(w, h)| w > 1 && h > 1)
}
pub(crate) fn check_image_challenge(bytes: &[u8]) -> Result<(), FetchError> {
    if bytes.iter().copied().find(|v| !v.is_ascii_whitespace()) == Some(b'<') {
        parse_page(bytes, "Amazon Kindle images")?;
    }
    Ok(())
}

impl Providers {
    fn kindle_cache(&self) -> Result<rusqlite::Connection, FetchError> {
        let db = self.db()?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS kindle_editions (query TEXT PRIMARY KEY, ids TEXT NOT NULL, fetched REAL NOT NULL);
            CREATE TABLE IF NOT EXISTS kindle_images (asin TEXT PRIMARY KEY, image BLOB NOT NULL, fetched REAL NOT NULL);").map_err(|e|e.to_string())?;
        Ok(db)
    }
    fn goodreads(&self, url: Url) -> Result<(Url, Vec<u8>), FetchError> {
        self.pace_search("www.goodreads.com")?;
        self.request_final(url, None, Some(goodreads_url))
    }
    fn editions_for_detail(
        &self,
        base: &Url,
        detail: &[u8],
    ) -> Result<BTreeSet<String>, FetchError> {
        let doc = parse_page(detail, "Goodreads")?;
        let link = doc
            .select(&sel(
                ".otherEditionsLink a[href], a[href*='/work/editions/']",
            ))
            .find_map(|a| edition_url(base, a.attr("href")?, "/work/editions/"));
        let Some(mut url) = link else {
            return Ok(BTreeSet::new());
        };
        url.set_query(None);
        url.set_fragment(None);
        url.query_pairs_mut()
            .append_pair("expanded", "true")
            .append_pair("filter_by_format", "Kindle Edition")
            .append_pair("per_page", "100");
        edition_ids(&self.goodreads(url)?.1)
    }
    fn find_editions(&self, q: &Lookup) -> Result<BTreeSet<String>, FetchError> {
        let direct: BTreeSet<_> = q
            .identifiers
            .iter()
            .filter_map(|(k, v)| {
                let lower = k.to_ascii_lowercase();
                (matches!(lower.as_str(), "asin" | "amazon" | "mobi-asin")
                    || lower.starts_with("amazon_"))
                .then(|| parse_asin(v))
                .flatten()
                .filter(|id| id.starts_with('B'))
            })
            .collect();
        if !direct.is_empty() {
            return Ok(direct);
        }
        let base = Url::parse(GOODREADS).unwrap();
        let goodreads = q
            .identifiers
            .get("goodreads")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty());
        let term = if let Some(isbn) = q.identifiers.get("isbn").filter(|s| !s.trim().is_empty()) {
            isbn.trim().to_owned()
        } else if q.title.trim().is_empty() {
            String::new()
        } else {
            let first_author = crate::metadata::split_authors_escaped(&q.authors)
                .into_iter()
                .next()
                .map(|a| crate::metadata::normalize_query_author(&a))
                .unwrap_or_default();
            [q.title.trim(), first_author.trim()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        };
        let key = serde_json::to_string(&(goodreads, &term)).unwrap();
        let db = self.kindle_cache()?;
        let cached: Option<String> = db
            .query_row(
                "SELECT ids FROM kindle_editions WHERE query=? AND fetched>?",
                params![key, self.seconds() - FRESH],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if let Some(raw) = cached
            && let Ok(ids) = serde_json::from_str(&raw)
        {
            return Ok(ids);
        }
        let mut ids = BTreeSet::new();
        if let Some(id) = goodreads {
            let link = if id.bytes().next().is_some_and(|b| b.is_ascii_digit())
                && !id.contains(['/', '\\', '?', '#'])
                && !id.chars().any(char::is_whitespace)
            {
                format!("/book/show/{id}")
            } else {
                id.to_owned()
            };
            if let Some(url) = edition_url(&base, &link, "/book/show/") {
                match self.goodreads(url) {
                    Ok((url, detail)) => ids = self.editions_for_detail(&url, &detail)?,
                    Err(err @ FetchError::Refused(_)) => return Err(err),
                    Err(err) if !err.to_string().contains("HTTP 404") || term.is_empty() => {
                        return Err(err);
                    }
                    Err(_) => {}
                }
            }
        }
        if ids.is_empty() && !term.is_empty() {
            let mut url = base.join("/search").unwrap();
            url.query_pairs_mut().append_pair("q", &term);
            let (url, bytes) = self.goodreads(url)?;
            if url.path().starts_with("/book/show/") {
                ids = self.editions_for_detail(&url, &bytes)?;
            } else {
                let doc = parse_page(&bytes, "Goodreads")?;
                let link=doc.select(&sel("[itemtype='http://schema.org/Book'] [itemprop=url], [itemtype='https://schema.org/Book'] [itemprop=url], a.bookTitle[href]")).find_map(|e|edition_url(&base,e.attr("href")?,"/book/show/"));
                if let Some(link) = link {
                    let (url, detail) = self.goodreads(link)?;
                    ids = self.editions_for_detail(&url, &detail)?;
                }
            }
        }
        if !ids.is_empty() {
            db.execute(
                "INSERT OR REPLACE INTO kindle_editions VALUES(?,?,?)",
                params![key, serde_json::to_string(&ids).unwrap(), self.seconds()],
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(ids)
    }
    pub(crate) fn cached_kindle_image(
        &self,
        asin: &str,
    ) -> Result<Option<KindleCover>, FetchError> {
        let db = self.kindle_cache()?;
        let now = self.seconds();
        let cached: Option<Vec<u8>> = db
            .query_row(
                "SELECT image FROM kindle_images WHERE asin=? AND fetched>?",
                params![asin, now - FRESH],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        Ok(cached.and_then(|bytes| {
            image_size(&bytes).map(|dimensions| KindleCover {
                asin: asin.into(),
                image: bytes,
                dimensions,
            })
        }))
    }
    pub(crate) fn store_kindle_image(&self, asin: &str, bytes: &[u8]) -> Result<(), FetchError> {
        let db = self.kindle_cache()?;
        let now = self.seconds();
        db.execute(
            "INSERT OR REPLACE INTO kindle_images VALUES (?,?,?)",
            params![asin, bytes, now],
        )
        .map_err(|e| e.to_string())?;
        db.execute("DELETE FROM kindle_images WHERE fetched<? OR asin IN (SELECT asin FROM (SELECT asin, SUM(length(image)) OVER (ORDER BY fetched DESC, asin) AS bytes FROM kindle_images) WHERE bytes>67108864)",[now-FRESH]).map_err(|e|e.to_string())?;
        Ok(())
    }
    fn kindle_image(&self, asin: &str) -> Result<Option<KindleCover>, FetchError> {
        if let Some(cover) = self.cached_kindle_image(asin)? {
            return Ok(Some(cover));
        }
        self.pace_search(CDN)?;
        let url = Url::parse(&image_url(asin)).map_err(|e| e.to_string())?;
        let bytes = self.get(url)?;
        let Some(dimensions) = image_size(&bytes) else {
            check_image_challenge(&bytes)?;
            return Ok(None);
        };
        self.store_kindle_image(asin, &bytes)?;
        Ok(Some(KindleCover {
            asin: asin.into(),
            image: bytes,
            dimensions,
        }))
    }
    pub(crate) fn kindle_covers(&self, query: &Lookup) -> Result<KindleCovers, String> {
        let prefs = self.prefs(Path::new("metadata_sources/Kindle hi-res covers.json"));
        let limit = prefs["max_covers"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(usize::MAX);
        let mut result = KindleCovers::default();
        if limit == 0 {
            return Ok(result);
        }
        for id in self.find_editions(query).map_err(|e| e.to_string())? {
            if result.editions.len() >= limit {
                break;
            }
            match self.kindle_image(&id) {
                Ok(Some(image)) => result.editions.push(image),
                Ok(None) => (),
                Err(e @ FetchError::Refused(_)) => {
                    result.notices.push(e.to_string());
                    break;
                }
                Err(e) => result.notices.push(e.to_string()),
            }
        }
        result.editions.sort_by_key(|v| {
            std::cmp::Reverse(u64::from(v.dimensions.0) * u64::from(v.dimensions.1))
        });
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asin_rejects_lowercase_words_and_accepts_uppercase_asins() {
        assert!(strict_kindle_asin("B008474UT8"));
        assert!(strict_kindle_asin("B012345678"));
        assert!(!strict_kindle_asin("Bloomsbury"));
        assert!(!strict_kindle_asin("Blackstone"));
        assert!(!strict_kindle_asin("Belarusian"));
        assert!(!strict_kindle_asin("b008474ut8"));
        assert!(!strict_kindle_asin("A008474UT8"));
        assert!(!strict_kindle_asin("B008474UT"));

        let html = br#"<html><body>
            <div class="dataValue">Bloomsbury</div>
            <div class="dataValue">Blackstone</div>
            <div class="dataValue">Belarusian</div>
            <div class="dataValue">  B008474UT8  </div>
        </body></html>"#;
        let ids = edition_ids(html).unwrap();
        assert_eq!(ids, BTreeSet::from(["B008474UT8".to_owned()]));
    }
}
