//! Edition-specific lookups used by Ebook Metadata Repair.
mod google;
mod retailers;
mod settings;
use crate::http::public_web_url;
use serde::{Deserialize, Serialize};
pub use settings::{google_key_configured, set_google_key};
use std::{
    collections::{HashMap, VecDeque},
    time::Duration,
};
use url::Url;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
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
        "media-amazon.com",
        "images-amazon.com",
        "ssl-images-amazon.com",
    ];
    url.scheme() == "https"
        && public_web_url(url)
        && url.domain().is_some_and(|h| {
            DOMAINS
                .iter()
                .any(|d| h == *d || h.strip_suffix(d).is_some_and(|s| s.ends_with('.')))
        })
}
fn normalize(s: &str) -> Option<String> {
    let s = s.trim().to_uppercase();
    let s = s
        .trim_start_matches("URN:ISBN:")
        .replace(char::is_whitespace, "");
    let id = crate::metadata::isbn(&s)?;
    if id.bytes().all(|c| c == id.as_bytes()[0]) {
        return None;
    }
    if id.len() == 13 {
        return (id.starts_with("978") || id.starts_with("979")).then_some(id);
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
fn language(s: &str) -> String {
    let code = s
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    isolang::Language::from_639_1(&code)
        .or_else(|| isolang::Language::from_639_3(&code))
        .or_else(|| isolang::Language::from_name(s))
        .map(|l| l.to_639_3().into())
        .unwrap_or_default()
}
type CacheKey = (String, String, bool);
#[cfg(test)]
type CapturedHttp = Box<dyn FnMut(&Url, bool) -> ureq::http::Response<ureq::Body> + Send>;
pub struct Batch {
    #[cfg(test)]
    captured_http: Option<CapturedHttp>,
    http: ureq::Agent,
    google_key: String,
    paused: HashMap<String, u16>,
    kindle_pause: Option<String>,
    cache: VecDeque<(CacheKey, Vec<Edition>)>,
}
impl Default for Batch {
    fn default() -> Self {
        let google_key = crate::Providers::new()
            .ok()
            .map(|p| {
                p.prefs(std::path::Path::new(settings::FILE))["google_key"]
                    .as_str()
                    .unwrap_or("")
                    .to_string()
            })
            .unwrap_or_default();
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
            google_key,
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
        for hop in 0..=8 {
            if !trusted(&url) {
                return Err("Unexpected store URL or redirect".to_string().into());
            }
            let host = url.domain().unwrap_or_default().to_owned();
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
                if code == 429
                    || (host == "www.googleapis.com" && matches!(code, 401 | 403))
                    || (code == 503 && res.headers().contains_key("retry-after"))
                {
                    self.paused.insert(host.clone(), code);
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
            "Barnes & Noble" => match self.fetch(
                &format!("https://www.barnesandnoble.com/w/?ean={key}"),
                7_000_000,
            ) {
                Ok(html) => retailers::barnes(&html, key)?,
                Err(e) if e.code == 404 => vec![],
                Err(e) => return Err(e.message),
            },
            "Amazon Kindle" => {
                if let Some(msg) = &self.kindle_pause {
                    return Err(msg.clone());
                }
                self.kindle(key, by_isbn)?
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
