//! Edition-specific lookups used by Ebook Metadata Repair.
mod apple;
mod google;
mod retailers;
mod settings;
use crate::http::{host_matches, is_verification_url, public_web_url};
pub use crate::metadata::{normalize_isbn, usable_google_cover};
use serde::Serialize;
pub use settings::{google_key_configured, set_google_key};
use std::{
    collections::{HashMap, VecDeque},
    env, fs, io,
    path::{Path, PathBuf},
    time::Duration,
};
use url::Url;

/// Open (without locking) an advisory lock file keyed by canonicalized `path`
/// inside Bindery's user-private state `locks/` directory (falling back to temp).
pub fn open_path_lock(prefix: &str, path: &Path) -> io::Result<fs::File> {
    let canon = crate::state::canonicalize_for_lock(path);
    let hash = crate::state::fnv1a64(canon.as_os_str().as_encoded_bytes());
    let filename = format!("{prefix}-{hash:016x}.lock");
    let open_in = |dir: PathBuf| -> io::Result<fs::File> {
        fs::create_dir_all(&dir)?;
        fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join(&filename))
    };
    open_in(crate::state::bindery_state_dir().join("locks"))
        .or_else(|_| open_in(env::temp_dir().join("bindery-locks")))
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Edition {
    pub source: String,
    pub title: String,
    pub authors: Vec<String>,
    pub publisher: String,
    pub pubdate: String,
    pub language: String,
    pub series: String,
    pub number: Option<f64>,
    pub covers: Vec<String>,
    pub needs_ebook_evidence: bool,
    pub listed_isbn: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub incomplete: bool,
}

impl Edition {
    /// Preserve the store response and try the editor's additional Google size
    /// only after the repair planner has verified this volume.
    pub fn cover_urls(&self) -> Vec<String> {
        let mut urls = self.covers.clone();
        if self.source == "Google Books"
            && let Some(base) = urls.first().and_then(|s| s.strip_suffix("&zoom=0"))
            && let Ok(base) = Url::parse(base)
        {
            for url in crate::metadata::google_zooms(&base) {
                let candidate = String::from(url);
                if !urls.contains(&candidate) {
                    urls.push(candidate);
                }
            }
        }
        urls
    }
}

fn trusted(url: &Url) -> bool {
    const DOMAINS: &[&str] = &[
        "barnesandnoble.com",
        "bn.com",
        "shopify.com",
        "googleapis.com",
        "google.com",
        "googleusercontent.com",
        "amazon.com",
        "amazon.co.uk",
        "amazon.de",
        "amazon.fr",
        "amazon.es",
        "amazon.it",
        "amazon.ca",
        "amazon.com.au",
        "amazon.co.jp",
        "amazon.in",
        "amazon.com.br",
        "amazon.com.mx",
        "amazon.nl",
        "amazon.cn",
        "amazon.se",
        "media-amazon.com",
        "images-amazon.com",
        "ssl-images-amazon.com",
        "itunes.apple.com",
        "books.apple.com",
        "mzstatic.com",
    ];
    url.scheme() == "https"
        && url.port().is_none()
        && public_web_url(url)
        && url
            .domain()
            .is_some_and(|h| DOMAINS.iter().any(|d| host_matches(h, d)))
}
fn language(s: &str) -> String {
    crate::canonical_language(s, &['-', '_'])
        .unwrap_or_default()
        .to_owned()
}
type CacheKey = (String, String, bool);
#[cfg(test)]
type CapturedHttp = Box<dyn FnMut(&Url, bool) -> ureq::http::Response<ureq::Body> + Send>;
pub struct Batch {
    #[cfg(test)]
    captured_http: Option<CapturedHttp>,
    providers: Option<crate::Providers>,
    http: ureq::Agent,
    google_key: String,
    amazon_host: String,
    paused: HashMap<String, u16>,
    kindle_pause: Option<String>,
    cache: VecDeque<(CacheKey, Vec<Edition>)>,
}
fn google_key_from(prefs: &serde_json::Value) -> String {
    prefs["google_key"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string()
}
fn amazon_host_from(prefs: &serde_json::Value) -> String {
    let suffix = prefs["domain"]
        .as_str()
        .map(str::trim)
        .and_then(crate::listings::amazon_suffix)
        .unwrap_or("com");
    format!("www.amazon.{suffix}")
}

impl Default for Batch {
    fn default() -> Self {
        Self::with_providers(crate::Providers::new().ok())
    }
}
impl Batch {
    pub(crate) fn with_providers(providers: Option<crate::Providers>) -> Self {
        let google_key = providers
            .as_ref()
            .map(|p| google_key_from(&p.prefs(std::path::Path::new(settings::FILE))))
            .unwrap_or_default();
        let amazon_host = providers
            .as_ref()
            .map(|p| {
                amazon_host_from(&p.prefs(std::path::Path::new("metadata_sources/Amazon.com.json")))
            })
            .unwrap_or_else(|| "www.amazon.com".into());
        Self {
            #[cfg(test)]
            captured_http: None,
            http: ureq::Agent::config_builder()
                .timeout_global(Some(Duration::from_secs(10)))
                .max_redirects(0)
                .http_status_as_error(false)
                .user_agent("Mozilla/5.0 (compatible; calibre ebook metadata repair)")
                .build()
                .into(),
            providers,
            google_key,
            amazon_host,
            paused: HashMap::new(),
            kindle_pause: None,
            cache: VecDeque::new(),
        }
    }
}
#[derive(Debug)]
struct Failure {
    code: u16,
    message: String,
}
impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self { code: 0, message }
    }
}
impl Batch {
    fn fetch(&mut self, raw: &str, limit: usize) -> Result<Vec<u8>, Failure> {
        let mut url = Url::parse(raw).map_err(|e| e.to_string())?;
        let mut first_host = None::<String>;
        for hop in 0..=8 {
            if !trusted(&url) {
                return Err("Unexpected store URL or redirect".to_string().into());
            }
            let host = url
                .domain()
                .unwrap_or_default()
                .trim_end_matches('.')
                .to_owned();
            let origin_host = first_host.get_or_insert_with(|| host.clone());
            if is_verification_url(&url, &host) {
                self.paused.insert(host.clone(), 403);
                if origin_host != &host {
                    self.paused.insert(origin_host.clone(), 403);
                }
                return Err(Failure {
                    code: 403,
                    message: format!("{host} requested verification or sign-in."),
                });
            }
            if let Some(&code) = self.paused.get(&host) {
                return Err(Failure {
                    code,
                    message: format!("{host} requests paused for this batch (HTTP {code})"),
                });
            }
            let mut req = self
                .http
                .get(url.as_str())
                .header("Accept-Language", "en-US,en;q=0.8");
            if hop == 0
                && url
                    .as_str()
                    .starts_with("https://www.googleapis.com/books/v1/")
                && !self.google_key.is_empty()
            {
                req = req.header("X-Goog-Api-Key", &self.google_key)
            }
            #[cfg(test)]
            let mut res = match self.captured_http.as_mut() {
                Some(captured) => captured(
                    &url,
                    req.headers_ref()
                        .is_some_and(|h| h.contains_key("X-Goog-Api-Key")),
                ),
                None => req.call().map_err(|e| e.to_string())?,
            };
            #[cfg(not(test))]
            let mut res = req.call().map_err(|e| e.to_string())?;
            let code = res.status().as_u16();
            if matches!(code, 301 | 302 | 303 | 307 | 308) {
                let next = res
                    .headers()
                    .get("location")
                    .and_then(|s| s.to_str().ok())
                    .ok_or_else(|| "Missing redirect location".to_string())?;
                url = url.join(next).map_err(|e| e.to_string())?;
                continue;
            }
            if !(200..300).contains(&code) {
                let is_bn =
                    |h: &str| host_matches(h, "barnesandnoble.com") || host_matches(h, "bn.com");
                let pause = code == 429
                    || (host == "www.googleapis.com" && matches!(code, 401 | 403))
                    || (is_bn(&host) && code == 403)
                    || ((host == "itunes.apple.com" || host_matches(&host, "books.apple.com"))
                        && matches!(code, 403 | 503))
                    || (code == 503 && res.headers().contains_key("retry-after"));
                if pause {
                    self.paused.insert(host.clone(), code);
                    let is_amazon_cdn = |h: &str| {
                        host_matches(h, "images-amazon.com")
                            || host_matches(h, "media-amazon.com")
                            || host_matches(h, "ssl-images-amazon.com")
                    };
                    let same_store = (host_matches(origin_host, "books.apple.com")
                        && host_matches(&host, "books.apple.com"))
                        || (is_bn(origin_host) && is_bn(&host))
                        || (host_matches(origin_host, "google.com")
                            && host_matches(&host, "google.com"))
                        || ((origin_host.starts_with("amazon.")
                            || origin_host.contains(".amazon."))
                            && (host.starts_with("amazon.") || host.contains(".amazon.")))
                        || (is_amazon_cdn(origin_host) && is_amazon_cdn(&host));
                    if origin_host != &host && same_store {
                        self.paused.insert(origin_host.clone(), code);
                    }
                }
                return Err(Failure {
                    code,
                    message: format!("{host} returned HTTP {code}"),
                });
            }
            return res
                .body_mut()
                .with_config()
                .limit(limit as u64)
                .read_to_vec()
                .map_err(|e| e.to_string().into());
        }
        Err("Too many store redirects".to_owned().into())
    }
    pub fn download(&mut self, url: &str, limit: usize) -> Result<Vec<u8>, String> {
        // Share the editor's hi-res cache only for canonical, edition-bound
        // Kindle URLs. Keep repair's host, redirect and byte limits on misses.
        if let Some(id) = crate::kindle_covers::image_asin(url) {
            if let Some(providers) = &self.providers
                && let Ok(Some(cover)) = providers.cached_kindle_image(id)
            {
                if cover.image.len() > limit {
                    return Err("Kindle cover exceeds the download limit".into());
                }
                return Ok(cover.image);
            }
            let cdn = crate::kindle_covers::CDN;
            if let Some(&code) = self.paused.get(cdn) {
                return Err(format!(
                    "{cdn} requests paused for this batch (HTTP {code})"
                ));
            }
            if let Some(providers) = &self.providers
                && let Err(crate::http::FetchError::Refused(reason)) = providers.pace_search(cdn)
            {
                return Err(reason);
            }
            let bytes = self.fetch(url, limit).map_err(|e| {
                if matches!(e.code, 403 | 429 | 503) {
                    self.paused.insert(cdn.to_owned(), e.code);
                }
                e.message
            })?;
            if crate::kindle_covers::image_size(&bytes).is_some() {
                if let Some(providers) = &self.providers {
                    let _ = providers.store_kindle_image(id, &bytes);
                }
                return Ok(bytes);
            }
            if let Err(err) = crate::kindle_covers::check_image_challenge(&bytes) {
                self.paused.insert(cdn.to_owned(), 403);
                return Err(err.to_string());
            }
            return Ok(bytes);
        }
        self.fetch(url, limit).map_err(|e| e.message)
    }
    pub fn lookup(
        &mut self,
        source: &str,
        key: &str,
        by_isbn: bool,
    ) -> Result<Vec<Edition>, String> {
        let cache_key = (source.to_string(), key.to_string(), by_isbn);
        if let Some(index) = self.cache.iter().position(|(k, _)| k == &cache_key) {
            let hit = self.cache.remove(index).unwrap();
            let result = hit.1.clone();
            self.cache.push_back(hit);
            return Ok(result);
        }
        let result = match source {
            "Google Books" => self.google(key)?,
            "Barnes & Noble" => {
                let mut url = Url::parse("https://www.barnesandnoble.com/w/").unwrap();
                url.query_pairs_mut().append_pair("ean", key);
                match self.fetch(url.as_str(), 7_000_000) {
                    Ok(html) => match retailers::barnes(&html, key) {
                        Ok(editions) => editions,
                        Err(crate::http::FetchError::Refused(msg)) => {
                            self.paused.insert("www.barnesandnoble.com".into(), 403);
                            return Err(msg);
                        }
                        Err(crate::http::FetchError::Unavailable(msg)) => return Err(msg),
                    },
                    Err(e) if e.code == 404 => vec![],
                    Err(e) => return Err(e.message),
                }
            }
            "Amazon Kindle" => {
                if let Some(msg) = &self.kindle_pause {
                    return Err(msg.clone());
                }
                self.kindle(key, by_isbn)?
            }
            "Apple Books" => {
                if by_isbn {
                    self.apple(key)?
                } else {
                    vec![]
                }
            }
            _ => return Err(format!("Unknown edition source {source}")),
        };
        if self.cache.len() == 128 {
            self.cache.pop_front();
        }
        self.cache.push_back((cache_key, result.clone()));
        Ok(result)
    }
}

#[cfg(test)]
mod recordings;
