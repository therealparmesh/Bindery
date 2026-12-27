use crate::http::{FetchError, Providers, host_matches, public_web_url};
use crate::listings::{
    amazon_suffix, asin, attr, dp_asin, first, parse_page, sel, strip_amazon_series_suffix, text,
};
use regex::Regex;
use roxmltree::{Document, Node};
use rusqlite::{OptionalExtension, params};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    path::Path,
    sync::LazyLock,
    time::Duration,
};
use url::Url;

static RATING_NUM_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+(?:[.,]\d+)?)").unwrap());
static AMAZON_SERIES_WIDGET_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:Book|Part)\s+(\d+(?:\.\d+)?)\s+(?:of\s+\d+\s*(?::|in)?|in)\s*:?\s*(.+)")
        .unwrap()
});
static AMAZON_BOOK_NUM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:Book|Part)\s+(\d+(?:\.\d+)?)").unwrap());
static AMAZON_SERIES_TRAIL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s*\(\d+(?:\s+books?|\s+part\s+series|-book\s+series)\)\s*$").unwrap()
});
static AMAZON_TITLE_SERIES_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(.+?)\s*\(([^()]+?)(?:,\s*|\s+)(?:(?:Book|Vol\.?|Volume)\s+|#)(\d+(?:\.\d+)?)\)\s*$",
    )
    .unwrap()
});

fn parse_amazon_rating(raw: &str) -> Option<String> {
    let slice = raw.split_once("うち").map_or(raw, |(_, after)| after);
    let m = RATING_NUM_RE.captures(slice)?.get(1)?.as_str();
    let val = m.replace(',', ".").parse::<f64>().ok()?;
    (val.is_finite() && val > 0.0 && val <= 5.0).then(|| val.to_string())
}

fn clean_amazon_series(raw: &str) -> String {
    AMAZON_SERIES_TRAIL_RE
        .replace(raw.trim(), "")
        .trim()
        .to_owned()
}

fn parse_series_index(raw: &str) -> Option<String> {
    let val = raw.trim().parse::<f64>().ok()?;
    (val.is_finite() && val >= 0.0).then(|| val.to_string())
}

fn amazon_series_from_dom(root: scraper::ElementRef<'_>) -> (Option<String>, Option<String>) {
    for node in root.select(&sel(
        "#seriesBulletWidget_feature_div, #rpi-attribute-book_details-series",
    )) {
        let full = text(node);
        if let Some(cap) = AMAZON_SERIES_WIDGET_RE.captures(&full) {
            let series = clean_amazon_series(&cap[2]);
            if !series.is_empty() {
                return (Some(series), parse_series_index(&cap[1]));
            }
        }
        let label = first(node, "[class*='rpi-attribute-label']");
        let value = first(node, "[class*='rpi-attribute-value']");
        if !value.is_empty() {
            let series = clean_amazon_series(&value);
            if !series.is_empty() {
                let idx = AMAZON_BOOK_NUM_RE
                    .captures(&label)
                    .and_then(|c| parse_series_index(&c[1]));
                return (Some(series), idx);
            }
        }
        if let Some((_, rest)) = full
            .split_once("Part of:")
            .or_else(|| full.split_once("part of:"))
        {
            let series = clean_amazon_series(rest);
            if !series.is_empty() {
                return (Some(series), None);
            }
        }
    }
    (None, None)
}

fn amazon_tags(root: scraper::ElementRef<'_>) -> String {
    const IGNORED: &[&str] = &[
        "books",
        "kindle store",
        "kindle ebooks",
        "ebooks",
        "subjects",
        "categories",
        "all departments",
        "store",
        "amazon.com",
        "audible books & originals",
        "audible audiobooks",
        "prime reading",
        "new, used & rental textbooks",
        "specialty boutique",
        "buy a kindle",
        "kindle short reads",
    ];
    let mut tags = Vec::new();
    let mut seen = HashSet::new();
    for node in root.select(&sel(
        "#wayfinding-breadcrumbs_feature_div a, #wayfinding-breadcrumbs_container a, #SalesRank .zg_hrsr a, .zg_hrsr a",
    )) {
        let cleaned = text(node).replace(',', ";");
        let trimmed = cleaned
            .trim()
            .trim_end_matches(" (Books)")
            .trim_end_matches(" (Kindle Store)")
            .trim();
        let lower = trimmed.to_lowercase();
        if trimmed.is_empty() || IGNORED.contains(&lower.as_str()) || !seen.insert(lower) {
            continue;
        }
        tags.push(trimmed.to_owned());
    }
    tags.join(", ")
}

pub(crate) fn google_zooms(base: &Url) -> impl Iterator<Item = Url> + '_ {
    ["0", "1"].into_iter().map(|zoom| {
        let mut url = base.clone();
        url.query_pairs_mut().append_pair("zoom", zoom);
        url
    })
}

pub fn usable_google_cover(data: &[u8]) -> bool {
    !data.is_empty()
        && !matches!(
            format!("{:x}", md5::compute(data)).as_str(),
            "0de4383ebad0adad5eeb8975cd796657" | "a64fa89d7ebc97075c1d363fc5fea71f"
        )
}

#[derive(Clone, Debug, Default)]
pub struct Lookup {
    pub title: String,
    pub authors: String,
    pub identifiers: BTreeMap<String, String>,
    /// Empty means use the enabled native providers.
    pub sources: Vec<String>,
}
#[derive(Clone, Debug, Default)]
pub struct BookMetadata {
    pub values: BTreeMap<String, String>,
    pub identifiers: BTreeMap<String, String>,
    pub cover: Option<Vec<u8>>,
    pub kindle_editions: Vec<crate::KindleCover>,
    pub notices: Vec<String>,
}

impl BookMetadata {
    pub(crate) fn insert(&mut self, key: &str, value: String) {
        if !value.trim().is_empty() {
            self.values.insert(key.into(), value);
        }
    }
}

pub(crate) fn join_authors<I, S>(authors: I) -> String
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    authors
        .into_iter()
        .map(|s| s.as_ref().trim().replace('&', "&&"))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" & ")
}

pub(crate) fn split_authors_escaped(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&' {
            if chars.peek() == Some(&'&') {
                chars.next();
                cur.push('&');
            } else {
                let trimmed = cur.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_owned());
                }
                cur.clear();
            }
        } else {
            cur.push(c);
        }
    }
    let trimmed = cur.trim();
    if !trimmed.is_empty() {
        out.push(trimmed.to_owned());
    }
    out
}

pub(crate) fn image_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    image::ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
        .filter(|&(w, h)| w > 0 && h > 0)
}

fn is_author_suffix(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    let trimmed = lower.trim_end_matches('.');
    matches!(
        trimmed,
        "jr" | "sr"
            | "junior"
            | "senior"
            | "ii"
            | "iii"
            | "iv"
            | "phd"
            | "ph.d"
            | "md"
            | "m.d"
            | "esq"
            | "inc"
    )
}

pub(crate) fn normalize_query_author(author: &str) -> String {
    let trimmed = author.trim();
    let Some((left, right)) = trimmed.split_once(',') else {
        return trimmed.to_owned();
    };
    if right.contains(',') {
        return trimmed.to_owned();
    }
    let left = left.trim();
    let right = right.trim();
    if left.is_empty() || right.is_empty() {
        return trimmed.to_owned();
    }
    if right.split_whitespace().all(is_author_suffix) {
        return trimmed.to_owned();
    }
    format!("{right} {left}")
}

fn search_query_terms(q: &Lookup) -> String {
    let mut parts = Vec::new();
    let title = q.title.trim();
    if !title.is_empty() {
        parts.push(title.to_owned());
    }
    parts.extend(
        split_authors_escaped(&q.authors)
            .into_iter()
            .map(|a| normalize_query_author(&a)),
    );
    parts.join(" ")
}

pub(crate) fn isbn(s: &str) -> Option<String> {
    let digits: Vec<u32> = s
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| {
            if matches!(c, 'x' | 'X') {
                Some(10)
            } else {
                c.to_digit(10)
            }
        })
        .collect::<Option<_>>()?;
    if digits.len() < 10 || digits.windows(2).all(|w| w[0] == w[1]) {
        return None;
    }
    let ok = match digits.len() {
        10 => {
            digits[..9].iter().all(|&d| d < 10)
                && digits
                    .iter()
                    .enumerate()
                    .map(|(i, d)| (10 - i) as u32 * d)
                    .sum::<u32>()
                    % 11
                    == 0
        }
        13 => {
            digits[0] == 9
                && digits[1] == 7
                && matches!(digits[2], 8 | 9)
                && digits.iter().all(|&d| d < 10)
                && digits
                    .iter()
                    .enumerate()
                    .map(|(i, d)| if i % 2 == 0 { *d } else { 3 * d })
                    .sum::<u32>()
                    % 10
                    == 0
        }
        _ => false,
    };
    ok.then(|| {
        s.chars()
            .filter(|c| !c.is_whitespace() && *c != '-')
            .flat_map(char::to_uppercase)
            .collect()
    })
}

pub fn normalize_isbn(raw: &str) -> Option<String> {
    let trimmed = raw.trim().to_ascii_uppercase();
    let stripped = trimmed.strip_prefix("URN:ISBN:").unwrap_or(&trimmed);
    let id = isbn(stripped)?;
    if id.len() == 13 {
        return Some(id);
    }
    let mut out = format!("978{}", &id[..9]);
    let total: u32 = out
        .bytes()
        .enumerate()
        .map(|(i, c)| u32::from(c - b'0') * if i % 2 == 0 { 1 } else { 3 })
        .sum();
    out.push(char::from_digit((10 - total % 10) % 10, 10)?);
    Some(out)
}
fn named<'a>(n: Node<'a, 'a>, key: &str) -> Vec<String> {
    n.children()
        .filter(|x| x.is_element() && x.tag_name().name() == key)
        .filter_map(|x| x.text())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}
fn google_entry(n: Node<'_, '_>) -> (BookMetadata, String, bool) {
    let mut m = BookMetadata::default();
    let dc_titles: Vec<&str> = n
        .children()
        .filter(|x| {
            x.is_element()
                && x.tag_name().name() == "title"
                && x.tag_name().namespace().is_some_and(|ns| {
                    matches!(
                        ns.trim_end_matches('/'),
                        "http://purl.org/dc/terms" | "http://purl.org/dc/elements/1.1"
                    )
                })
        })
        .filter_map(|x| x.text())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let title = if !dc_titles.is_empty() {
        dc_titles.join(": ")
    } else {
        named(n, "title").into_iter().next().unwrap_or_default()
    };
    m.insert("title", title);
    for (field, key) in [
        ("publisher", "publisher"),
        ("comments", "description"),
        ("pubdate", "date"),
        ("languages", "language"),
    ] {
        m.insert(field, named(n, key).join(", "));
    }
    m.insert("authors", join_authors(named(n, "creator")));
    let tags = named(n, "subject")
        .iter()
        .flat_map(|s| s.split('/'))
        .map(|s| s.trim().replace(',', ";"))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    m.insert("tags", tags.join(", "));
    if let Some(id) = named(n, "id").first().and_then(|s| s.rsplit('/').next())
        && !id.is_empty()
    {
        m.identifiers.insert("google".into(), id.to_owned());
    }
    if let Some(id) = named(n, "identifier")
        .iter()
        .filter_map(|s| s.strip_prefix("ISBN:").and_then(isbn))
        .max_by_key(String::len)
    {
        m.identifiers.insert("isbn".into(), id);
    }
    let links = n
        .children()
        .filter(|x| x.is_element() && x.tag_name().name() == "link")
        .collect::<Vec<_>>();
    let detail = links
        .iter()
        .find(|l| l.attribute("rel") == Some("self"))
        .and_then(|l| l.attribute("href"))
        .unwrap_or_default()
        .to_owned();
    let thumb = links.iter().any(|l| {
        l.attribute("rel")
            .is_some_and(|v| v.ends_with("/thumbnail"))
    });
    (m, detail, thumb)
}

fn google_entries(bytes: &[u8]) -> Result<Vec<(BookMetadata, String, bool)>, FetchError> {
    let raw = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
    let doc = Document::parse(raw).map_err(|e| format!("Invalid Google Books feed: {e}"))?;
    Ok(doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "entry")
        .map(google_entry)
        .collect())
}
fn google_detail(id: &str) -> Url {
    let mut u = Url::parse("https://www.google.com/books/feeds/volumes").unwrap();
    u.path_segments_mut().unwrap().push(id);
    u
}
fn google_search_url(q: &Lookup) -> Option<Url> {
    let terms = if let Some(id) = q.identifiers.get("isbn").and_then(|s| isbn(s)) {
        format!("isbn:{id}")
    } else {
        let title = q
            .title
            .split_whitespace()
            .map(|v| format!("intitle:{v}"))
            .collect::<Vec<_>>()
            .join(" ");
        let author = split_authors_escaped(&q.authors)
            .into_iter()
            .next()
            .map(|a| normalize_query_author(&a))
            .unwrap_or_default()
            .split_whitespace()
            .map(|v| format!("inauthor:{v}"))
            .collect::<Vec<_>>()
            .join(" ");
        [title, author]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("+")
    };
    if terms.is_empty() {
        return None;
    }
    let mut url = Url::parse("https://books.google.com/books/feeds/volumes").unwrap();
    url.query_pairs_mut()
        .append_pair("q", &terms)
        .append_pair("max-results", "20")
        .append_pair("start-index", "1")
        .append_pair("min-viewability", "none");
    Some(url)
}

impl Providers {
    pub(crate) fn remember_cover(
        &self,
        source: &str,
        id: &str,
        isbn: Option<&String>,
        url: &str,
    ) -> Result<(), FetchError> {
        if id.is_empty() {
            return Ok(());
        }
        let mut db = self.db()?;
        let tx = db.transaction().map_err(|e| e.to_string())?;
        if !url.is_empty() {
            tx.execute(
                "INSERT OR REPLACE INTO provider_covers VALUES(?1,?2,?3)",
                params![source, id, url],
            )
            .map_err(|e| e.to_string())?;
        }
        if let Some(isbn) = isbn {
            tx.execute(
                "INSERT OR REPLACE INTO provider_isbns VALUES(?1,?2,?3)",
                params![source, isbn, id],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string().into())
    }

    fn google(&self, q: &Lookup) -> Result<Vec<BookMetadata>, FetchError> {
        let mut details = Vec::new();
        if let Some(id) = q
            .identifiers
            .get("google")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            details.push(google_detail(id));
        }
        if details.is_empty() {
            let Some(url) = google_search_url(q) else {
                return Ok(vec![]);
            };
            for (m, detail, _) in google_entries(&self.get(url)?)?.into_iter().take(20) {
                if let Ok(mut u) = Url::parse(&detail)
                    && matches!(u.scheme(), "http" | "https")
                    && u.domain().is_some_and(|h| host_matches(h, "google.com"))
                {
                    if u.scheme() == "http" {
                        let _ = u.set_scheme("https");
                    }
                    details.push(u);
                } else if let Some(id) = m.identifiers.get("google") {
                    details.push(google_detail(id));
                }
            }
        }
        if details.is_empty() {
            let isbn = q.identifiers.get("isbn").and_then(|s| isbn(s));
            let terms = isbn.clone().unwrap_or_else(|| search_query_terms(q));
            if !terms.trim().is_empty() {
                let mut search = Url::parse("https://www.google.com/search").unwrap();
                search
                    .query_pairs_mut()
                    .append_pair("q", &format!("{} site:books.google.com", terms.trim()));
                if isbn.is_some() {
                    search.query_pairs_mut().append_pair("nfpr", "1");
                }
                self.pace_search("google")?;
                let page = parse_page(&self.get(search.clone())?, "Google")?;
                let mut seen = HashSet::new();
                for link in page.select(&sel("a[href]")) {
                    let Some(href) = link.attr("href").and_then(|s| search.join(s).ok()) else {
                        continue;
                    };
                    let dest = if href.path() == "/url" {
                        href.query_pairs()
                            .find(|(k, _)| k == "q")
                            .and_then(|(_, v)| Url::parse(&v).ok())
                    } else {
                        Some(href)
                    };
                    let Some(dest) = dest.filter(|u| u.domain() == Some("books.google.com")) else {
                        continue;
                    };
                    if let Some((_, id)) = dest.query_pairs().find(|(k, _)| k == "id")
                        && !id.trim().is_empty()
                        && seen.insert(id.trim().to_string())
                    {
                        details.push(google_detail(id.trim()));
                    }
                }
            }
        }
        let mut editions: Vec<BookMetadata> = Vec::new();
        let mut notices: Vec<String> = Vec::new();
        let mut first_err: Option<FetchError> = None;
        let mut seen = HashSet::new();
        for url in details
            .into_iter()
            .filter(|u| seen.insert(u.clone()))
            .take(20)
        {
            let bytes = match self.get(url) {
                Ok(bytes) => bytes,
                Err(error @ FetchError::Refused(_)) => {
                    if editions.is_empty() {
                        return Err(error);
                    }
                    notices.push(error.to_string());
                    break;
                }
                Err(error) => {
                    notices.push(error.to_string());
                    first_err.get_or_insert(error);
                    continue;
                }
            };
            let parsed = match google_entries(&bytes) {
                Ok(entries) => entries,
                Err(error) => {
                    notices.push(error.to_string());
                    first_err.get_or_insert(error);
                    continue;
                }
            };
            if let Some((m, _, thumb)) = parsed
                .into_iter()
                .find(|(m, _, _)| m.values.contains_key("title"))
            {
                if let Some(id) = m.identifiers.get("google") {
                    let mut cover = Url::parse("https://books.google.com/books").unwrap();
                    cover
                        .query_pairs_mut()
                        .append_pair("id", id)
                        .append_pair("printsec", "frontcover")
                        .append_pair("img", "1");
                    self.remember_cover(
                        "Google",
                        id,
                        m.identifiers.get("isbn"),
                        if thumb { cover.as_str() } else { "" },
                    )?;
                }
                editions.push(m);
            }
        }
        if editions.is_empty()
            && let Some(err) = first_err
        {
            return Err(err);
        }
        if let Some(first) = editions.first_mut() {
            first.notices.extend(notices);
        }
        Ok(editions)
    }

    pub(crate) fn amazon_id(q: &Lookup, prefs: &Value) -> (String, Option<String>) {
        let configured = prefs["domain"]
            .as_str()
            .filter(|r| amazon_suffix(r).is_some())
            .unwrap_or("com");
        for (key, value) in &q.identifiers {
            let Some(id) = asin(value) else { continue };
            let lower = key.to_ascii_lowercase();
            if matches!(lower.as_str(), "amazon" | "asin") {
                return ("com".into(), Some(id.into()));
            }
            if let Some(region) = lower.strip_prefix("amazon_")
                && amazon_suffix(region).is_some()
            {
                return (region.into(), Some(id.into()));
            }
        }
        let id = prefs["use_mobi_asin"]
            .as_bool()
            .unwrap_or(false)
            .then(|| q.identifiers.get("mobi-asin").and_then(|s| asin(s)))
            .flatten()
            .map(str::to_owned);
        (configured.into(), id)
    }

    fn amazon_details(
        &self,
        url: Url,
        id: &str,
        region: &str,
    ) -> Result<Option<BookMetadata>, FetchError> {
        let bytes = self.get(url.clone())?;
        let doc = parse_page(&bytes, url.domain().unwrap_or_default())?;
        let root = doc.root_element();
        let mut title = first(
            root,
            "#productTitle, #ebooksProductTitle, h1#title, #btAsinTitle",
        );
        if title.is_empty() {
            return Ok(None);
        }
        let mut m = BookMetadata::default();
        let (mut series, mut series_index) = amazon_series_from_dom(root);
        if let (Some(series_name), Some(idx)) = (&series, &series_index) {
            strip_amazon_series_suffix(&mut title, series_name, idx);
        } else if series.is_none()
            && let Some(cap) = AMAZON_TITLE_SERIES_RE.captures(&title)
            && let Some(idx) = parse_series_index(&cap[3])
        {
            let cleaned_title = cap[1].trim().to_owned();
            let cleaned_series = clean_amazon_series(&cap[2]);
            if !cleaned_title.is_empty() && !cleaned_series.is_empty() {
                title = cleaned_title;
                series = Some(cleaned_series);
                series_index = Some(idx);
            }
        }
        m.insert("title", title);
        if let Some(series_name) = series {
            m.insert("series", series_name);
            if let Some(idx) = series_index {
                m.insert("series_index", idx);
            }
        }
        let mut seen = HashSet::new();
        let authors = root
            .select(&sel(
                "#byline .author a, #bylineInfo .author a, #bylineInfo > a.a-link-normal",
            ))
            .map(text)
            .filter(|s| !s.is_empty() && seen.insert(s.clone()))
            .collect::<Vec<_>>();
        m.insert("authors", join_authors(authors));
        m.insert("comments",first(root,"#bookDescription_feature_div .a-expander-content, #bookDescription_feature_div, #productDescription"));
        m.insert(
            "publisher",
            first(
                root,
                "#rpi-attribute-book_details-publisher .rpi-attribute-value",
            ),
        );
        let rpi_date = first(
            root,
            "#rpi-attribute-book_details-publication_date .rpi-attribute-value",
        );
        if let Some(date) = crate::parse_iso_date(&rpi_date) {
            m.insert("pubdate", date);
        }
        m.insert(
            "languages",
            first(root, "#rpi-attribute-language .rpi-attribute-value"),
        );
        let rating = [
            attr(root, "#acrPopover", "title"),
            first(
                root,
                "#acrPopover .a-icon-alt, #averageCustomerReviews .a-icon-alt, span[data-hook='rating-out-of-text']",
            ),
            first(root, "#averageCustomerReviews span.a-size-base.a-color-base"),
        ]
        .into_iter()
        .find_map(|raw| parse_amazon_rating(&raw));
        if let Some(r) = rating {
            m.insert("rating", r);
        }
        m.insert("tags", amazon_tags(root));
        for item in root.select(&sel("#detailBullets_feature_div li, #productDetailsTable li, #productDetails_detailBullets_sections1 tr")){
            let s=text(item).replace(['\u{200e}','\u{200f}'],""); let lower=s.to_lowercase();
            if lower.starts_with("isbn")
                && let Some(id) = s.split(':').next_back().and_then(isbn)
                && m.identifiers
                    .get("isbn")
                    .is_none_or(|existing| id.len() > existing.len())
            {
                m.identifiers.insert("isbn".into(), id);
            }
            if lower.starts_with("publication date")
                && !m.values.contains_key("pubdate")
                && let Some((_, v)) = s.split_once(':')
                && let Some(date) = crate::parse_iso_date(v)
            {
                m.insert("pubdate", date);
            }
            if lower.starts_with("language")
                && !m.values.contains_key("languages")
                && let Some((_, v)) = s.split_once(':')
            {
                m.insert("languages", v.trim().to_owned());
            }
            if lower.starts_with("publisher")
                && let Some((_, v)) = s.split_once(':')
            {
                let v = v.trim();
                if !m.values.contains_key("pubdate")
                    && let Some(open) = v.rfind('(')
                    && let Some(close) = v[open + 1..].find(')')
                    && let Some(date) = crate::parse_iso_date(&v[open + 1..open + 1 + close])
                {
                    m.insert("pubdate", date);
                }
                if !m.values.contains_key("publisher") {
                    let clean_pub = v
                        .split(';')
                        .next()
                        .unwrap_or(v)
                        .split('(')
                        .next()
                        .unwrap_or(v)
                        .trim();
                    m.insert(
                        "publisher",
                        if clean_pub.is_empty() {
                            v.to_owned()
                        } else {
                            clean_pub.to_owned()
                        },
                    );
                }
            }
        }
        let source = if region == "com" {
            "amazon".into()
        } else {
            format!("amazon_{region}")
        };
        m.identifiers.insert(source, id.into());
        let cn = attr(root, "link[rel=canonical]", "href");
        if dp_asin(&cn).is_some_and(|found| found != id) {
            return Ok(None);
        }
        let img = root
            .select(&sel(
                "#imgBlkFront,#ebooksImgBlkFront,#main-image,#landingImage",
            ))
            .next();
        let image = img
            .and_then(|e| {
                e.attr("data-old-hires")
                    .filter(|v| !v.is_empty())
                    .or_else(|| e.attr("src"))
            })
            .and_then(|s| url.join(s).ok())
            .filter(public_web_url);
        self.remember_cover(
            "Amazon.com",
            id,
            m.identifiers.get("isbn"),
            image.as_ref().map(Url::as_str).unwrap_or_default(),
        )?;
        Ok(Some(m))
    }

    fn amazon(&self, q: &Lookup) -> Result<Vec<BookMetadata>, FetchError> {
        let prefs = self.prefs(Path::new("metadata_sources/Amazon.com.json"));
        let (region, id) = Self::amazon_id(q, &prefs);
        let Some(suffix) = amazon_suffix(&region) else {
            return Err(FetchError::Unavailable(format!(
                "Unsupported Amazon region: {region}"
            )));
        };
        let base = Url::parse(&format!("https://www.amazon.{suffix}/"))
            .map_err(|e| FetchError::Unavailable(e.to_string()))?;
        if let Some(id) = &id {
            let detail_url = base
                .join(&format!("dp/{id}"))
                .map_err(|e| FetchError::Unavailable(e.to_string()))?;
            match self.amazon_details(detail_url, id, &region) {
                Ok(Some(m)) => return Ok(vec![m]),
                Err(err @ FetchError::Refused(_)) => return Err(err),
                Err(err) if !err.to_string().contains("HTTP 404") => return Err(err),
                _ => {}
            }
        }
        let title = search_query_terms(q);
        let terms = id.or_else(|| q.identifiers.get("isbn").and_then(|s| isbn(s)));
        let mut queries = Vec::new();
        if let Some(s) = terms {
            queries.push(s);
        }
        if !title.is_empty() && !queries.contains(&title) {
            queries.push(title);
        }
        let mut first_err: Option<FetchError> = None;
        let mut notices: Vec<String> = Vec::new();
        for term in queries {
            let mut url = base
                .join("s/")
                .map_err(|e| FetchError::Unavailable(e.to_string()))?;
            let section = match region.as_str() {
                "br" => "digital-text",
                "nl" => "aps",
                _ => "stripbooks",
            };
            url.query_pairs_mut()
                .append_pair("i", section)
                .append_pair("k", &term);
            let domain = base.domain().unwrap_or("www.amazon.com");
            let page = parse_page(&self.get(url)?, domain)?;
            let mut seen = HashSet::new();
            let selector = sel("[data-component-type='s-search-result'][data-asin]");
            let ids = page
                .select(&selector)
                .filter_map(|row| asin(row.attr("data-asin")?))
                .filter(|id| seen.insert(*id))
                .take(5);
            let mut editions: Vec<BookMetadata> = Vec::new();
            for id in ids {
                let detail_url = base
                    .join(&format!("dp/{id}"))
                    .map_err(|e| FetchError::Unavailable(e.to_string()))?;
                match self.amazon_details(detail_url, id, &region) {
                    Ok(Some(m)) => editions.push(m),
                    Ok(None) => (),
                    Err(error @ FetchError::Refused(_)) => {
                        if editions.is_empty() {
                            return Err(error);
                        }
                        notices.push(error.to_string());
                        break;
                    }
                    Err(error) => {
                        notices.push(error.to_string());
                        first_err.get_or_insert(error);
                    }
                }
            }
            if !editions.is_empty() {
                editions[0].notices.extend(notices);
                return Ok(editions);
            }
        }
        if let Some(err) = first_err {
            return Err(err);
        }
        Ok(vec![])
    }

    fn has_identified_cover(&self, source: &str, ids: &BTreeMap<String, String>) -> bool {
        if source == "Google" {
            return false;
        }
        let id = if source == "Edelweiss" {
            ids.get("edelweiss")
        } else {
            ids.iter()
                .find(|(k, _)| k.as_str() == "amazon" || k.starts_with("amazon_"))
                .map(|(_, v)| v)
        };
        id.and_then(|id|self.db().ok()?.query_row("SELECT EXISTS(SELECT 1 FROM provider_covers WHERE source=?1 AND identifier=?2)",params![source,id],|row|row.get::<_,bool>(0)).ok()).unwrap_or(false)
    }

    pub(crate) fn cached_cover(
        &self,
        source: &str,
        identifiers: &BTreeMap<String, String>,
    ) -> Result<Option<Vec<u8>>, FetchError> {
        let db = self.db()?;
        let id = if matches!(source, "Google" | "Edelweiss") {
            identifiers
                .get(&source.to_lowercase())
                .map(|v| v.trim())
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        } else {
            identifiers
                .iter()
                .find_map(|(k, v)| {
                    (k.as_str() == "amazon" || k.as_str() == "asin" || k.starts_with("amazon_"))
                        .then(|| v.trim())
                        .filter(|v| !v.is_empty())
                })
                .map(str::to_owned)
        };
        let id = match (id, identifiers.get("isbn").and_then(|s| isbn(s))) {
            (Some(id), _) => Some(id),
            (None, Some(isbn)) => db
                .query_row(
                    "SELECT identifier FROM provider_isbns WHERE source=?1 AND isbn=?2",
                    params![source, isbn],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?,
            _ => None,
        };
        let Some(id) = id else { return Ok(None) };
        let url: Option<String> = db
            .query_row(
                "SELECT url FROM provider_covers WHERE source=?1 AND identifier=?2",
                params![source, id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some(url) = url else { return Ok(None) };
        let url = Url::parse(&url).map_err(|e| e.to_string())?;
        if source == "Edelweiss" {
            let data = self.get(url)?;
            return Ok((!data.is_empty()).then_some(data));
        }
        if source == "Amazon.com" {
            (self.sleep)(Duration::from_secs(1));
            let data = self.get(url)?;
            return Ok((!data.is_empty()).then_some(data));
        }
        let mut last_err = None;
        let mut any_ok = false;
        for candidate in google_zooms(&url) {
            let data = match self.get(candidate) {
                Ok(data) => {
                    any_ok = true;
                    data
                }
                Err(err @ FetchError::Refused(_)) => return Err(err),
                Err(err) => {
                    last_err = Some(err);
                    continue;
                }
            };
            if usable_google_cover(&data) {
                return Ok(Some(data));
            }
        }
        if !any_ok && let Some(err) = last_err {
            return Err(err);
        }
        Ok(None)
    }

    #[cfg(test)]
    pub(crate) fn lookup(&self, q: &Lookup) -> Result<BookMetadata, String> {
        self.lookup_with_cover(q, true)
    }

    #[cfg(test)]
    pub(crate) fn lookup_with_cover(
        &self,
        q: &Lookup,
        download_cover: bool,
    ) -> Result<BookMetadata, String> {
        if let Some(link) = q.identifiers.get("nook")
            && (q.sources.is_empty() || q.sources.iter().any(|n| n == "Barnes and Noble"))
        {
            return self
                .nook_metadata(link, download_cover)
                .map_err(|e| e.to_string());
        }
        let best = self
            .identify_candidates(q)
            .into_iter()
            .next()
            .unwrap_or_default();
        self.finish_edition(q, best, download_cover)
    }

    fn enabled_sources<'a>(&self, q: &'a Lookup) -> impl Fn(&str) -> bool + 'a {
        let config = self.prefs(Path::new("customize.py.json"));
        move |name: &str| {
            (q.sources.is_empty() || q.sources.iter().any(|s| s == name))
                && crate::preferences::is_plugin_enabled(&config, name)
        }
    }

    /// Identify first; resolve a selected edition's cover only once.
    pub fn desktop_editions(&self, q: &Lookup) -> Result<Vec<BookMetadata>, String> {
        if let Some(link) = q.identifiers.get("nook")
            && (q.sources.is_empty() || q.sources.iter().any(|s| s == "Barnes and Noble"))
        {
            return self
                .nook_metadata(link, true)
                .map(|m| vec![m])
                .map_err(|e| e.to_string());
        }
        let mut editions = self.identify_candidates(q);
        if editions.len() == 1 {
            let first = editions.remove(0);
            editions.push(self.finish_edition(q, first, true)?);
        }
        Ok(editions)
    }

    fn identify_candidates(&self, q: &Lookup) -> Vec<BookMetadata> {
        let enabled = self.enabled_sources(q);
        let mut notices = Vec::new();
        let mut collected = Vec::new();
        for source in ["Google", "Amazon.com", "Edelweiss"] {
            if !enabled(source) {
                continue;
            }
            let result = if source == "Google" {
                self.google(q)
            } else if source == "Edelweiss" {
                self.edelweiss(q).map(|m| m.into_iter().collect())
            } else {
                self.amazon(q)
            };
            match result {
                Ok(results) => {
                    let mut candidates = Vec::new();
                    for mut book in results {
                        notices.append(&mut book.notices);
                        let cached_cover = self.has_identified_cover(source, &book.identifiers);
                        candidates.push(crate::identify::Candidate { book, cached_cover });
                    }
                    collected.push((source.to_owned(), candidates));
                }
                Err(err) => notices.push(format!("{source}: {err}")),
            }
        }
        let mut editions =
            crate::identify::identify_editions(q, collected, &self.identify_preferences());
        if editions.is_empty() {
            editions.push(BookMetadata::default());
        }
        for edition in &mut editions {
            edition.notices = notices.clone();
        }
        editions
    }

    fn source_ignores_cover(&self, source: &str) -> bool {
        self.prefs(Path::new(&format!("metadata_sources/{source}.json")))["ignore_fields"]
            .as_array()
            .is_some_and(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .any(|s| s.trim().eq_ignore_ascii_case("cover"))
            })
    }

    pub fn finish_edition(
        &self,
        q: &Lookup,
        mut out: BookMetadata,
        download_cover: bool,
    ) -> Result<BookMetadata, String> {
        let enabled = self.enabled_sources(q);
        let has_metadata = !out.values.is_empty();
        if !has_metadata && !download_cover {
            return Err(if out.notices.is_empty() {
                "No results found".into()
            } else {
                out.notices.join("\n")
            });
        }
        if download_cover {
            let prefs = self.prefs(Path::new("metadata_sources/global.json"));
            let mut selected: Option<(i64, std::cmp::Reverse<u64>, Vec<u8>)> = None;
            let mut consider = |source: &str, data: Vec<u8>| {
                if data.is_empty() {
                    return;
                }
                let Some((w, h)) = image_dimensions(&data) else {
                    return;
                };
                let priority = prefs["cover_priorities"][source]
                    .as_i64()
                    .unwrap_or(match source {
                        "Google" | "Google Images" | "Big Book Search" => 2,
                        _ => 1,
                    });
                let area = u64::from(w) * u64::from(h);
                let rank = (priority, std::cmp::Reverse(area));
                if selected.as_ref().is_none_or(|(p, a, _)| rank < (*p, *a)) {
                    selected = Some((rank.0, rank.1, data));
                }
            };
            // The cover phase receives only the chosen edition's identifiers.
            let ids = if has_metadata {
                out.identifiers.clone()
            } else {
                q.identifiers.clone()
            };
            for source in ["Amazon.com", "Google", "Edelweiss"] {
                if enabled(source) && !self.source_ignores_cover(source) {
                    match self.cached_cover(source, &ids) {
                        Ok(Some(data)) => consider(source, data),
                        Err(err) => out.notices.push(err.to_string()),
                        _ => {}
                    }
                }
            }
            if enabled("Open Library")
                && !self.source_ignores_cover("Open Library")
                && let Some(isbn) = ids.get("isbn").and_then(|s| isbn(s))
            {
                let url = Url::parse(&format!(
                    "https://covers.openlibrary.org/b/isbn/{isbn}-L.jpg?default=false"
                ))
                .unwrap();
                match self.get(url) {
                    Ok(data) => consider("Open Library", data),
                    Err(err) => out.notices.push(err.to_string()),
                }
            }
            if enabled("Google Images") && !self.source_ignores_cover("Google Images") {
                match self.image_cover(q) {
                    Ok(Some(data)) => consider("Google Images", data),
                    Ok(None) => {}
                    Err(err) => out.notices.push(err),
                }
            }
            if enabled(crate::KINDLE_COVERS) && !self.source_ignores_cover(crate::KINDLE_COVERS) {
                let mut lookup = q.clone();
                if lookup.title.trim().is_empty()
                    && let Some(title) = out.values.get("title")
                {
                    lookup.title = title.clone();
                }
                if lookup.authors.trim().is_empty()
                    && let Some(authors) = out.values.get("authors")
                {
                    lookup.authors = authors.clone();
                }
                lookup.identifiers = ids;
                match self.kindle_covers(&lookup) {
                    Ok(found) => {
                        for candidate in &found.editions {
                            consider(crate::KINDLE_COVERS, candidate.image.clone());
                        }
                        out.kindle_editions = found.editions;
                        out.notices.extend(found.notices);
                    }
                    Err(e) => out.notices.push(e),
                }
            }
            out.cover = selected.map(|(_, _, data)| data);
        }
        if !has_metadata {
            if out.cover.is_none() {
                return Err(if out.notices.is_empty() {
                    "No results found".into()
                } else {
                    out.notices.join("\n")
                });
            }
            out.insert("title", q.title.clone());
            out.insert("authors", q.authors.clone());
            out.identifiers = q.identifiers.clone();
        }
        out.insert(
            "identifiers",
            out.identifiers
                .iter()
                .map(|(k, v)| format!("{k}:{v}"))
                .collect::<Vec<_>>()
                .join(", "),
        );
        Ok(out)
    }

    pub(crate) fn image_cover(&self, q: &Lookup) -> Result<Option<Vec<u8>>, String> {
        let terms = search_query_terms(q);
        if terms.is_empty() {
            return Ok(None);
        }
        let prefs = self.prefs(Path::new("metadata_sources/Google Images.json"));
        let size = prefs["size"].as_str().unwrap_or("svga");
        let mut url = Url::parse("https://www.google.com/search").unwrap();
        {
            let mut pairs = url.query_pairs_mut();
            pairs
                .append_pair("as_st", "y")
                .append_pair("udm", "2")
                .append_pair("as_q", &terms)
                .append_pair("safe", "images")
                .append_pair("imgar", "t|xt");
            if size != "any" {
                pairs.append_pair("imgsz", size);
            }
        }
        self.pace_search("google").map_err(|e| e.to_string())?;
        let raw = self.get(url).map_err(|e| e.to_string())?;
        let doc = parse_page(&raw, "Google Images").map_err(|e| e.to_string())?;
        let html = String::from_utf8_lossy(&raw);
        let mut urls = Vec::new();
        for node in doc.select(&sel("[data-tbnid], [data-docid]")) {
            let Some(id) = node.attr("data-tbnid").or_else(|| node.attr("data-docid")) else {
                continue;
            };
            let needle = format!("[{},", serde_json::to_string(id).unwrap());
            let Some(at) = html.find(&needle) else {
                continue;
            };
            let mut decoder = serde_json::Deserializer::from_str(&html[at..]).into_iter::<Value>();
            let Some(Ok(Value::Array(array))) = decoder.next() else {
                continue;
            };
            if let Some(url) = array
                .iter()
                .filter_map(|v| v.as_array())
                .filter_map(|a| a.first()?.as_str())
                .filter_map(|s| Url::parse(s).ok())
                .filter(public_web_url)
                .nth(1)
                && ![
                    "instagram.com",
                    "cdninstagram.com",
                    "facebook.com",
                    "fbsbx.com",
                    "fbcdn.net",
                ]
                .iter()
                .any(|h| url.domain().is_some_and(|d| host_matches(d, h)))
                && !urls.contains(&url)
            {
                urls.push(url);
            }
        }
        for url in urls {
            match self.get(url) {
                Ok(data) if image_dimensions(&data).is_some() => return Ok(Some(data)),
                Err(err @ FetchError::Refused(_)) => return Err(err.to_string()),
                _ => {}
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isbn_rejects_degenerate_and_non_isbn13_and_normalizes_isbn10() {
        assert_eq!(isbn("0000000000"), None);
        assert_eq!(isbn("5555555555"), None);
        assert_eq!(isbn("0000000000000"), None);
        assert_eq!(isbn("1234567890128"), None);
        assert_eq!(isbn("978-0-7432-7356-5").as_deref(), Some("9780743273565"));
        assert_eq!(
            normalize_isbn("urn:isbn:0-306-40615-2").as_deref(),
            Some("9780306406157")
        );
        assert_eq!(
            normalize_isbn("0-15-603030-6").as_deref(),
            Some("9780156030304")
        );
    }

    #[test]
    fn google_search_url_unescapes_ampersands_in_first_author() {
        let q = Lookup {
            title: "Night Harbor".into(),
            authors: "Barnes && Noble & Second Author".into(),
            ..Default::default()
        };
        let url = google_search_url(&q).unwrap();
        let query = url
            .query_pairs()
            .find(|(k, _)| k == "q")
            .map(|(_, v)| v.into_owned())
            .unwrap();
        assert_eq!(
            query,
            "intitle:Night intitle:Harbor+inauthor:Barnes inauthor:& inauthor:Noble"
        );
    }

    #[test]
    fn search_query_swaps_last_first_authors_while_preserving_suffixes() {
        assert_eq!(normalize_query_author("King, Stephen"), "Stephen King");
        assert_eq!(
            normalize_query_author("Le Guin, Ursula K."),
            "Ursula K. Le Guin"
        );
        assert_eq!(normalize_query_author("Asimov, I."), "I. Asimov");
        assert_eq!(normalize_query_author("Woolf, V."), "V. Woolf");
        for preserved in [
            "Martin Luther King, Jr.",
            "Robert Woodson, Sr.",
            "John Smith, II",
            "John Smith, III",
            "Jane Doe, PhD",
            "Jane Doe, Ph.D.",
            "Jane Doe, M.D.",
            "Jane Doe, MD",
            "King, Jr., Stephen",
            "Stephen King",
        ] {
            assert_eq!(normalize_query_author(preserved), preserved);
        }

        let q = Lookup {
            title: "The Talisman".into(),
            authors: "King, Stephen & Straub, Peter".into(),
            ..Default::default()
        };
        assert_eq!(
            search_query_terms(&q),
            "The Talisman Stephen King Peter Straub"
        );
        let url = google_search_url(&q).unwrap();
        let google_q = url
            .query_pairs()
            .find(|(k, _)| k == "q")
            .map(|(_, v)| v.into_owned())
            .unwrap();
        assert_eq!(
            google_q,
            "intitle:The intitle:Talisman+inauthor:Stephen inauthor:King"
        );

        let suffix_q = Lookup {
            title: "Stride Toward Freedom".into(),
            authors: "Martin Luther King, Jr.".into(),
            ..Default::default()
        };
        assert_eq!(
            search_query_terms(&suffix_q),
            "Stride Toward Freedom Martin Luther King, Jr."
        );
    }

    #[test]
    fn google_entry_prefers_dc_titles_without_doubling_atom_title() {
        let single =
            br#"<entry xmlns="http://www.w3.org/2005/Atom" xmlns:dc="http://purl.org/dc/terms">
            <title type="text">Night Harbor</title>
            <dc:title>Night Harbor</dc:title>
        </entry>"#;
        let parsed = google_entries(single).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].0.values["title"], "Night Harbor");

        let with_subtitle =
            br#"<entry xmlns="http://www.w3.org/2005/Atom" xmlns:dc="http://purl.org/dc/terms/">
            <title type="text">Night Harbor</title>
            <dc:title>Night Harbor</dc:title>
            <dc:title>A Novel</dc:title>
        </entry>"#;
        let parsed = google_entries(with_subtitle).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].0.values["title"], "Night Harbor: A Novel");

        let atom_only = br#"<entry xmlns="http://www.w3.org/2005/Atom">
            <title type="text">Night Harbor</title>
        </entry>"#;
        let parsed = google_entries(atom_only).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].0.values["title"], "Night Harbor");
    }
}
