use crate::http::{FetchError, Providers, host_matches, public_web_url};
use crate::listings::{
    AMAZON_DETAIL_SELECTOR, amazon_authors_from_dom, amazon_detail_entry, amazon_series_from_dom,
    amazon_suffix, amazon_title_series, asin, attr, clean_amazon_publisher, dp_asin, first,
    first_of, first_text_of, is_amazon_language_label, is_amazon_pubdate_label,
    is_amazon_publisher_label, parse_page, sel, strip_amazon_series_suffix, text,
    text_excluding_class, xml_child_texts, xml_children,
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
static TITLE_PARENS_KEYWORD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)[({\[](\d{4}|omnibus|anthology|hardcover|audiobook|audio\scd|paperback|turtleback|mass\s*market|edition|ed\.)[\])}]",
    )
    .unwrap()
});
static TITLE_PARENS_EDITION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)[({\[][^)}\]]*?(?:edition|ed\.)[^)}\]]*?[\])}]").unwrap());
static NUMERIC_COMMA_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+),(\d+)").unwrap());
static LEADING_HYPHEN_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:^|\s)-+").unwrap());
static TOKEN_SPLIT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"[:,;!@$%^&*(){}.`~"\s\[\]/《》「」“”]+"#).unwrap());

fn is_query_joiner(token: &str) -> bool {
    matches!(
        token.to_ascii_lowercase().as_str(),
        "a" | "and" | "the" | "&"
    )
}

pub(crate) fn get_title_tokens(title: &str) -> Vec<String> {
    let mut cleaned = TITLE_PARENS_KEYWORD_RE.replace_all(title, "").into_owned();
    cleaned = TITLE_PARENS_EDITION_RE
        .replace_all(&cleaned, "")
        .into_owned();
    loop {
        let next = NUMERIC_COMMA_RE.replace_all(&cleaned, "${1}${2}");
        if next == cleaned {
            break;
        }
        cleaned = next.into_owned();
    }
    let cleaned = LEADING_HYPHEN_RE.replace_all(&cleaned, " ");
    TOKEN_SPLIT_RE
        .split(&cleaned)
        .map(str::trim)
        .filter(|tok| !tok.is_empty() && !is_query_joiner(tok))
        .map(str::to_owned)
        .collect()
}

pub(crate) fn get_author_tokens(authors: &[String], only_first_author: bool) -> Vec<String> {
    let mut out = Vec::new();
    let iter = authors
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|a| !a.is_empty() && !a.eq_ignore_ascii_case("unknown"));
    for author in iter.take(if only_first_author { 1 } else { usize::MAX }) {
        let normalized = normalize_query_author(author);
        let cleaned = LEADING_HYPHEN_RE.replace_all(&normalized, " ");
        let tokens: Vec<String> = TOKEN_SPLIT_RE
            .split(&cleaned)
            .map(str::trim)
            .filter(|tok| !tok.is_empty() && !is_query_joiner(tok))
            .map(str::to_owned)
            .collect();
        let is_ascii_initial = |t: &str| t.len() == 1 && t.as_bytes()[0].is_ascii_alphabetic();
        let has_non_initial = tokens.iter().any(|t| !is_ascii_initial(t));
        for tok in tokens {
            if has_non_initial && is_ascii_initial(&tok) {
                continue;
            }
            out.push(tok);
        }
    }
    out
}

fn parse_amazon_rating(raw: &str) -> Option<String> {
    let slice = raw.split_once("うち").map_or(raw, |(_, after)| after);
    let m = RATING_NUM_RE.captures(slice)?.get(1)?.as_str();
    let val = m.replace(',', ".").parse::<f64>().ok()?;
    (val.is_finite() && val > 0.0 && val <= 5.0).then(|| val.to_string())
}

fn amazon_dynamic_image(raw: &str, base: &Url) -> Option<Url> {
    let map = serde_json::from_str::<Value>(raw).ok()?;
    map.as_object()?
        .iter()
        .filter_map(|(href, dims)| {
            let url = base.join(href.trim()).ok().filter(public_web_url)?;
            let area = dims
                .as_array()
                .and_then(|arr| {
                    let w = arr.first()?.as_u64()?;
                    let h = arr.get(1)?.as_u64()?;
                    w.checked_mul(h)
                })
                .unwrap_or(0);
            Some((area, url))
        })
        .max_by_key(|(area, _)| *area)
        .map(|(_, url)| url)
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
        && image_dimensions(data).is_some()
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

fn isbn_cache_keys(raw: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let trimmed = raw.trim();
    if !trimmed.is_empty() {
        keys.push(trimmed.to_owned());
    }
    if let Some(clean) = isbn(trimmed)
        && !keys.contains(&clean)
    {
        keys.push(clean);
    }
    if let Some(norm) = normalize_isbn(trimmed)
        && !keys.contains(&norm)
    {
        keys.push(norm);
    }
    keys
}
fn google_entry(n: Node<'_, '_>) -> (BookMetadata, String, bool) {
    let mut m = BookMetadata::default();
    let dc_titles: Vec<&str> = xml_children(n, "title")
        .filter(|x| {
            x.tag_name().namespace().is_some_and(|ns| {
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
        xml_child_texts(n, "title")
            .into_iter()
            .next()
            .unwrap_or_default()
    };
    m.insert("title", title);
    for (field, key) in [
        ("publisher", "publisher"),
        ("comments", "description"),
        ("pubdate", "date"),
        ("languages", "language"),
    ] {
        m.insert(field, xml_child_texts(n, key).join(", "));
    }
    m.insert("authors", join_authors(xml_child_texts(n, "creator")));
    let tags = xml_child_texts(n, "subject")
        .iter()
        .flat_map(|s| s.split('/'))
        .map(|s| s.trim().replace(',', ";"))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    m.insert("tags", tags.join(", "));
    if let Some(id) = xml_child_texts(n, "id")
        .first()
        .and_then(|s| s.rsplit('/').next())
        && !id.is_empty()
    {
        m.identifiers.insert("google".into(), id.to_owned());
    }
    if let Some(id) = xml_child_texts(n, "identifier")
        .iter()
        .filter_map(|s| s.strip_prefix("ISBN:").and_then(isbn))
        .max_by_key(String::len)
    {
        m.identifiers.insert("isbn".into(), id);
    }
    let links = xml_children(n, "link").collect::<Vec<_>>();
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
        let title = get_title_tokens(&q.title)
            .into_iter()
            .map(|v| format!("intitle:{v}"))
            .collect::<Vec<_>>()
            .join(" ");
        let authors = split_authors_escaped(&q.authors);
        let author = get_author_tokens(&authors, true)
            .into_iter()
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
        if let Some(raw_isbn) = isbn {
            for isbn_key in isbn_cache_keys(raw_isbn) {
                tx.execute(
                    "INSERT OR REPLACE INTO provider_isbns VALUES(?1,?2,?3)",
                    params![source, isbn_key, id],
                )
                .map_err(|e| e.to_string())?;
            }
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
            .map(str::trim)
            .filter(|r| amazon_suffix(r).is_some())
            .unwrap_or("com");
        let preferred_key = if configured == "com" {
            "amazon".to_owned()
        } else {
            format!("amazon_{configured}")
        };
        let mut generic_asin: Option<String> = None;
        let mut default_amazon: Option<String> = None;
        let mut other_regional: Option<(String, String)> = None;
        let mut mobi_asin: Option<String> = None;
        for (key, value) in &q.identifiers {
            let Some(id) = asin(value) else { continue };
            let lower = key.to_ascii_lowercase();
            if lower == preferred_key {
                return (configured.into(), Some(id));
            }
            if lower == "asin" {
                generic_asin.get_or_insert(id);
            } else if lower == "amazon" {
                default_amazon.get_or_insert(id);
            } else if let Some(region) = lower.strip_prefix("amazon_")
                && amazon_suffix(region).is_some()
            {
                other_regional.get_or_insert_with(|| (region.into(), id));
            } else if lower == "mobi-asin" {
                mobi_asin.get_or_insert(id);
            }
        }
        if let Some(id) = generic_asin {
            return (configured.into(), Some(id));
        }
        if let Some(id) = default_amazon {
            return ("com".into(), Some(id));
        }
        if let Some((region, id)) = other_regional {
            return (region, Some(id));
        }
        let id = prefs["use_mobi_asin"]
            .as_bool()
            .unwrap_or(false)
            .then_some(mobi_asin)
            .flatten();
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
        let mut title = first_text_of(
            root,
            &["#productTitle", "#ebooksProductTitle", "#btAsinTitle"],
        );
        if title.is_empty() {
            title = root
                .select(&sel("h1#title"))
                .map(|h1| text_excluding_class(h1, "a-color-secondary"))
                .find(|t| !t.is_empty())
                .unwrap_or_default();
        }
        if title.is_empty() {
            return Ok(None);
        }
        let mut m = BookMetadata::default();
        let (mut series, mut series_index) = amazon_series_from_dom(root);
        if let (Some(series_name), Some(idx)) = (&series, series_index) {
            strip_amazon_series_suffix(&mut title, series_name, &idx.to_string());
        } else if series.is_none()
            && let Some((cleaned_title, cleaned_series, idx)) = amazon_title_series(&title)
        {
            title = cleaned_title;
            series = Some(cleaned_series);
            series_index = Some(idx);
        }
        m.insert("title", title);
        if let Some(series_name) = series {
            m.insert("series", series_name);
            if let Some(idx) = series_index {
                m.insert("series_index", idx.to_string());
            }
        }
        m.insert("authors", join_authors(amazon_authors_from_dom(root, true)));
        m.insert(
            "comments",
            first_text_of(
                root,
                &[
                    "#bookDescription_feature_div .a-expander-content",
                    "#bookDescription_feature_div noscript",
                    "#bookDescription_feature_div",
                    "#productDescription",
                ],
            ),
        );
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
            first_text_of(
                root,
                &[
                    "#acrPopover .a-icon-alt",
                    "#averageCustomerReviews .a-icon-alt",
                    "span[data-hook='rating-out-of-text']",
                ],
            ),
            first(
                root,
                "#averageCustomerReviews span.a-size-base.a-color-base",
            ),
        ]
        .into_iter()
        .find_map(|raw| parse_amazon_rating(&raw));
        if let Some(r) = rating {
            m.insert("rating", r);
        }
        m.insert("tags", amazon_tags(root));
        for (label, value) in root
            .select(&sel(AMAZON_DETAIL_SELECTOR))
            .filter_map(amazon_detail_entry)
        {
            if label.starts_with("isbn") {
                if let Some(id) = value.rsplit([':', '：']).next().and_then(isbn)
                    && m.identifiers
                        .get("isbn")
                        .is_none_or(|existing| id.len() > existing.len())
                {
                    m.identifiers.insert("isbn".into(), id);
                }
            } else if is_amazon_pubdate_label(&label) {
                if !m.values.contains_key("pubdate")
                    && let Some(date) = crate::parse_iso_date(&value)
                {
                    m.insert("pubdate", date);
                }
            } else if is_amazon_language_label(&label) {
                if !m.values.contains_key("languages") {
                    m.insert("languages", value);
                }
            } else if is_amazon_publisher_label(&label) {
                let (clean_pub, embedded_date) = clean_amazon_publisher(&value);
                if !m.values.contains_key("pubdate")
                    && let Some(date) = embedded_date
                {
                    m.insert("pubdate", date);
                }
                if !m.values.contains_key("publisher") {
                    m.insert("publisher", clean_pub);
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
        let img = first_of(
            root,
            &[
                "#imgBlkFront",
                "#ebooksImgBlkFront",
                "#main-image",
                "#landingImage",
            ],
        );
        let image = img.and_then(|e| {
            e.attr("data-old-hires")
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .and_then(|s| url.join(s).ok())
                .filter(public_web_url)
                .or_else(|| {
                    e.attr("data-a-dynamic-image")
                        .and_then(|raw| amazon_dynamic_image(raw, &url))
                })
                .or_else(|| {
                    e.attr("src")
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                        .and_then(|s| url.join(s).ok())
                        .filter(public_web_url)
                })
        });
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
            queries.push((s, true));
        }
        if !title.is_empty() && !queries.iter().any(|(existing, _)| existing == &title) {
            queries.push((title, false));
        }
        let mut first_err: Option<FetchError> = None;
        let mut notices: Vec<String> = Vec::new();
        for (term, is_identifier) in queries {
            let mut url = base
                .join("s/")
                .map_err(|e| FetchError::Unavailable(e.to_string()))?;
            let section = if is_identifier {
                "aps"
            } else {
                match region.as_str() {
                    "br" => "digital-text",
                    "nl" => "aps",
                    _ => "stripbooks",
                }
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
                .filter(|id| seen.insert(id.clone()))
                .take(5);
            let mut editions: Vec<BookMetadata> = Vec::new();
            for id in ids {
                let detail_url = base
                    .join(&format!("dp/{id}"))
                    .map_err(|e| FetchError::Unavailable(e.to_string()))?;
                match self.amazon_details(detail_url, &id, &region) {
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
        let mut candidates: Vec<String> = Vec::new();
        let mut push_id = |id: String| {
            if !id.is_empty() && !candidates.contains(&id) {
                candidates.push(id);
            }
        };
        if matches!(source, "Google" | "Edelweiss") {
            let key = source.to_lowercase();
            for (k, v) in identifiers {
                if k.eq_ignore_ascii_case(&key) {
                    push_id(v.trim().to_owned());
                }
            }
        } else {
            for (k, v) in identifiers {
                let lower = k.to_ascii_lowercase();
                if matches!(lower.as_str(), "amazon" | "asin" | "mobi-asin")
                    || lower.starts_with("amazon_")
                {
                    let trimmed = v.trim();
                    if let Some(norm) = asin(trimmed) {
                        push_id(norm);
                    } else if !trimmed.is_empty() {
                        push_id(trimmed.to_owned());
                    }
                }
            }
        }
        if let Some(raw_isbn) = identifiers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("isbn"))
            .map(|(_, v)| v)
        {
            for isbn_key in isbn_cache_keys(raw_isbn) {
                if let Some(mapped) = db
                    .query_row(
                        "SELECT identifier FROM provider_isbns WHERE source=?1 AND isbn=?2",
                        params![source, isbn_key],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?
                {
                    push_id(mapped);
                }
            }
        }
        let mut url = None;
        for id in candidates {
            if let Some(found) = db
                .query_row(
                    "SELECT url FROM provider_covers WHERE source=?1 AND identifier=?2",
                    params![source, id],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(|e| e.to_string())?
            {
                url = Some(found);
                break;
            }
        }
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

    fn ignores_cover(prefs: &Value) -> bool {
        prefs["ignore_fields"].as_array().is_some_and(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .any(|s| s.trim().eq_ignore_ascii_case("cover"))
        })
    }

    fn nook_lookup(&self, link: &str, download_cover: bool) -> Result<BookMetadata, String> {
        let global_prefs = self.prefs(Path::new("metadata_sources/global.json"));
        let fetch_cover = download_cover && !Self::ignores_cover(&global_prefs);
        let mut m = self
            .nook_metadata(link, fetch_cover)
            .map_err(|e| e.to_string())?;
        if global_prefs["txt_comments"] == true
            && let Some(comment) = m.values.get_mut("comments")
        {
            *comment = crate::identify_map::plain_comments(comment);
        }
        crate::identify_map::finish(&mut m, &global_prefs);
        Ok(m)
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
            return self.nook_lookup(link, download_cover);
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
            return self.nook_lookup(link, true).map(|m| vec![m]);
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
        Self::ignores_cover(&self.prefs(Path::new(&format!("metadata_sources/{source}.json"))))
    }

    pub fn finish_edition(
        &self,
        q: &Lookup,
        mut out: BookMetadata,
        download_cover: bool,
    ) -> Result<BookMetadata, String> {
        let enabled = self.enabled_sources(q);
        let prefs = self.prefs(Path::new("metadata_sources/global.json"));
        let download_cover = download_cover && !Self::ignores_cover(&prefs);
        let has_metadata = !out.values.is_empty();
        if !has_metadata && !download_cover {
            return Err(if out.notices.is_empty() {
                "No results found".into()
            } else {
                out.notices.join("\n")
            });
        }
        if download_cover {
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
            let mut cover_lookup = q.clone();
            if cover_lookup.title.trim().is_empty()
                && let Some(title) = out.values.get("title")
            {
                cover_lookup.title = title.clone();
            }
            if cover_lookup.authors.trim().is_empty()
                && let Some(authors) = out.values.get("authors")
            {
                cover_lookup.authors = authors.clone();
            }
            cover_lookup.identifiers = ids;
            if enabled("Google Images") && !self.source_ignores_cover("Google Images") {
                match self.image_cover(&cover_lookup) {
                    Ok(Some(data)) => consider("Google Images", data),
                    Ok(None) => {}
                    Err(err) => out.notices.push(err),
                }
            }
            if enabled(crate::KINDLE_COVERS) && !self.source_ignores_cover(crate::KINDLE_COVERS) {
                match self.kindle_covers(&cover_lookup) {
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
            use std::io::Read as _;
            let Some(id) = node.attr("data-tbnid").or_else(|| node.attr("data-docid")) else {
                continue;
            };
            let needle = format!("{},[", serde_json::to_string(id).unwrap());
            let Some(at) = html.find(&needle) else {
                continue;
            };
            let reader = b"[".chain(html[at..].as_bytes());
            let mut decoder = serde_json::Deserializer::from_reader(reader).into_iter::<Value>();
            let Some(Ok(Value::Array(array))) = decoder.next() else {
                continue;
            };
            if let Some(url) = array
                .iter()
                .filter_map(Value::as_array)
                .filter(|a| a.len() == 3)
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
        let mut last_refused = None;
        for url in urls {
            match self.get(url) {
                Ok(data) if image_dimensions(&data).is_some() => return Ok(Some(data)),
                Err(err @ FetchError::Refused(_)) => last_refused = Some(err.to_string()),
                _ => {}
            }
        }
        if let Some(err) = last_refused {
            return Err(err);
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
    fn google_search_url_tokenizes_title_and_first_author() {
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
            "intitle:Night intitle:Harbor+inauthor:Barnes inauthor:Noble"
        );

        let complex = Lookup {
            title: "The 1,000-Year Catch-22: A & The Guide (2024) [2nd Edition] - 《三体》".into(),
            authors: "Le Guin, Ursula K. & Second Author".into(),
            ..Default::default()
        };
        let complex_url = google_search_url(&complex).unwrap();
        let complex_q = complex_url
            .query_pairs()
            .find(|(k, _)| k == "q")
            .map(|(_, v)| v.into_owned())
            .unwrap();
        assert_eq!(
            complex_q,
            "intitle:1000-Year intitle:Catch-22 intitle:Guide intitle:三体+inauthor:Ursula inauthor:Le inauthor:Guin"
        );

        assert_eq!(
            get_title_tokens("1,000,000 Stories (Hardcover) (Revised ed.)"),
            vec!["1000000", "Stories"]
        );
        assert_eq!(
            get_title_tokens("「吾輩は猫である」 “Classic”"),
            vec!["吾輩は猫である", "Classic"]
        );
        assert_eq!(
            get_author_tokens(&["Unknown".into()], true),
            Vec::<String>::new()
        );
        assert_eq!(
            get_author_tokens(&["J. R. R. Tolkien".into()], true),
            vec!["Tolkien"]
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
        assert_eq!(google_q, "intitle:Talisman+inauthor:Stephen inauthor:King");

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
