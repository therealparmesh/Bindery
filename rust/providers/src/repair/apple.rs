use super::{Batch, Edition, language, normalize_isbn, trusted};
use crate::http::host_matches;
use scraper::Html;
use serde_json::Value;
use url::Url;

fn parse_authors(raw: &str) -> Vec<String> {
    raw.split(" & ")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn covers_from(artwork: &str) -> Vec<String> {
    let raw = artwork.trim();
    if raw.is_empty() {
        return Vec::new();
    }
    let raw = raw
        .strip_prefix("http://")
        .map(|rest| format!("https://{rest}"))
        .unwrap_or_else(|| raw.to_owned());
    let candidates = if raw.contains("100x100bb") {
        vec![
            raw.replace("100x100bb", "1400x1400bb"),
            raw.replace("100x100bb", "600x600bb"),
            raw,
        ]
    } else {
        vec![raw]
    };
    let mut covers = Vec::new();
    for url in candidates {
        if Url::parse(&url).is_ok_and(|u| trusted(&u)) && !covers.contains(&url) {
            covers.push(url);
        }
    }
    covers
}

fn books_view_url(raw: &str) -> Option<Url> {
    let url = Url::parse(raw.trim()).ok()?;
    let is_books = url
        .domain()
        .is_some_and(|h| host_matches(h, "books.apple.com"));
    (is_books && trusted(&url)).then_some(url)
}

fn is_book_schema(v: &Value) -> bool {
    let matches_book = |s: &str| {
        s.rsplit('/')
            .next()
            .is_some_and(|t| t.eq_ignore_ascii_case("Book"))
    };
    match &v["@type"] {
        Value::String(s) => matches_book(s),
        Value::Array(arr) => arr.iter().filter_map(Value::as_str).any(matches_book),
        _ => false,
    }
}

fn isbn_matches(value: &Value, expected: &str) -> bool {
    let raw_values: Vec<&str> = match value {
        Value::String(s) => vec![s.as_str()],
        Value::Array(arr) => arr.iter().filter_map(Value::as_str).collect(),
        _ => return true,
    };
    let non_empty: Vec<&str> = raw_values
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if non_empty.is_empty() {
        return true;
    }
    let target = normalize_isbn(expected).unwrap_or_else(|| expected.to_owned());
    non_empty
        .into_iter()
        .all(|raw| normalize_isbn(raw).as_deref() == Some(target.as_str()))
}

fn extract_name(v: &Value) -> Option<&str> {
    v.as_str()
        .or_else(|| v["name"].as_str())
        .or_else(|| {
            v.as_array().and_then(|arr| {
                arr.iter()
                    .find_map(|item| item.as_str().or_else(|| item["name"].as_str()))
            })
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

struct BookDetail {
    publisher: String,
    language: String,
    isbn_ok: bool,
}

fn parse_book_detail(html: &[u8], expected_isbn: &str) -> Option<BookDetail> {
    let doc = Html::parse_document(&String::from_utf8_lossy(html));
    for group in crate::nook::groups(&doc) {
        let items = match group {
            Value::Array(arr) => arr,
            other => vec![other],
        };
        for item in items {
            if !is_book_schema(&item) {
                continue;
            }
            let isbn_ok = isbn_matches(&item["isbn"], expected_isbn);
            let publisher = extract_name(&item["publisher"])
                .unwrap_or_default()
                .to_owned();
            let lang = extract_name(&item["inLanguage"])
                .map(language)
                .unwrap_or_default();
            return Some(BookDetail {
                publisher,
                language: lang,
                isbn_ok,
            });
        }
    }
    None
}

impl Batch {
    pub(super) fn apple(&mut self, key: &str) -> Result<Vec<Edition>, String> {
        let mut url = Url::parse("https://itunes.apple.com/lookup").unwrap();
        url.query_pairs_mut().append_pair("isbn", key);
        let bytes = self.fetch(url.as_str(), 7_000_000).map_err(|e| e.message)?;
        let body: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for entry in body["results"].as_array().into_iter().flatten() {
            if entry["kind"].as_str() != Some("ebook") {
                continue;
            }
            let mut edition = Edition {
                source: "Apple Books".into(),
                title: entry["trackName"].as_str().unwrap_or("").trim().to_owned(),
                authors: entry["artistName"]
                    .as_str()
                    .map(parse_authors)
                    .unwrap_or_default(),
                pubdate: entry["releaseDate"]
                    .as_str()
                    .unwrap_or("")
                    .trim()
                    .chars()
                    .take(10)
                    .collect(),
                covers: entry["artworkUrl100"]
                    .as_str()
                    .map(covers_from)
                    .unwrap_or_default(),
                needs_ebook_evidence: false,
                listed_isbn: key.to_owned(),
                ..Default::default()
            };
            if let Some(view_url) = entry["trackViewUrl"].as_str().and_then(books_view_url)
                && let Ok(html) = self.fetch(view_url.as_str(), 7_000_000)
                && let Some(detail) = parse_book_detail(&html, key)
            {
                if !detail.isbn_ok {
                    continue;
                }
                edition.publisher = detail.publisher;
                edition.language = detail.language;
            }
            out.push(edition);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    #[test]
    fn apple_lookup_extracts_metadata_covers_and_json_ld_details() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let logs = calls.clone();
        let lookup_json = json!({
            "resultCount": 1,
            "results": [{
                "kind": "ebook",
                "trackName": "Cynical Theories",
                "artistName": "Helen Pluckrose & James Lindsay",
                "releaseDate": "2020-08-25T07:00:00Z",
                "artworkUrl100": "https://is1-ssl.mzstatic.com/image/thumb/Publication114/v4/aa/bb/cc/cover.jpg/100x100bb.jpg",
                "trackViewUrl": "https://books.apple.com/us/book/cynical-theories/id1501417974?uo=4"
            }]
        })
        .to_string();
        let detail_html = r#"<html><head><script id="schema:book" type="application/ld+json">{
            "@context": "http://schema.org",
            "@type": "Book",
            "name": "Cynical Theories",
            "isbn": "978-1-63431-203-5",
            "inLanguage": "en-US",
            "publisher": {"@type": "Organization", "name": "Pitchstone Publishing"}
        }</script></head><body></body></html>"#;

        let mut batch = Batch::with_providers(None);
        batch.captured_http = Some(Box::new(move |url, _| {
            logs.lock().unwrap().push(url.to_string());
            let body = if url.domain() == Some("itunes.apple.com") {
                lookup_json.clone()
            } else {
                detail_html.to_owned()
            };
            ureq::http::Response::new(ureq::Body::builder().data(body))
        }));

        let editions = batch.lookup("Apple Books", "9781634312035", true).unwrap();
        assert_eq!(editions.len(), 1);
        assert_eq!(
            editions[0],
            Edition {
                source: "Apple Books".into(),
                title: "Cynical Theories".into(),
                authors: vec!["Helen Pluckrose".into(), "James Lindsay".into()],
                publisher: "Pitchstone Publishing".into(),
                pubdate: "2020-08-25".into(),
                language: "eng".into(),
                series: String::new(),
                number: None,
                covers: vec![
                    "https://is1-ssl.mzstatic.com/image/thumb/Publication114/v4/aa/bb/cc/cover.jpg/1400x1400bb.jpg".into(),
                    "https://is1-ssl.mzstatic.com/image/thumb/Publication114/v4/aa/bb/cc/cover.jpg/600x600bb.jpg".into(),
                    "https://is1-ssl.mzstatic.com/image/thumb/Publication114/v4/aa/bb/cc/cover.jpg/100x100bb.jpg".into(),
                ],
                needs_ebook_evidence: false,
                listed_isbn: "9781634312035".into(),
            }
        );
        assert_eq!(
            *calls.lock().unwrap(),
            vec![
                "https://itunes.apple.com/lookup?isbn=9781634312035",
                "https://books.apple.com/us/book/cynical-theories/id1501417974?uo=4",
            ]
        );

        // Non-ISBN lookup returns empty without network calls.
        assert!(
            batch
                .lookup("Apple Books", "B000000001", false)
                .unwrap()
                .is_empty()
        );
        assert_eq!(calls.lock().unwrap().len(), 2);

        // Comma-formatted "Last, First" author name is preserved intact.
        assert_eq!(parse_authors("Smith, John"), vec!["Smith, John"]);
        // Untrusted cover host is rejected.
        assert!(covers_from("https://evil.example/100x100bb.jpg").is_empty());
    }

    #[test]
    fn apple_filters_non_ebooks_and_rejects_mismatched_json_ld_isbn() {
        let lookup_json = json!({
            "results": [
                {
                    "kind": "audiobook",
                    "trackName": "Audio Edition",
                    "artistName": "Author A"
                },
                {
                    "kind": "ebook",
                    "trackName": "Wrong ISBN Edition",
                    "artistName": "Author B",
                    "trackViewUrl": "https://books.apple.com/us/book/wrong/id1"
                },
                {
                    "kind": "ebook",
                    "trackName": "Right Edition",
                    "artistName": "Author C",
                    "trackViewUrl": "https://books.apple.com/us/book/right/id2"
                }
            ]
        })
        .to_string();

        let mut batch = Batch::with_providers(None);
        batch.captured_http = Some(Box::new(move |url, _| {
            let body = if url.domain() == Some("itunes.apple.com") {
                lookup_json.clone()
            } else if url.path().ends_with("/id1") {
                r#"<script type="application/ld+json">{"@type":"Book","isbn":"9780000000002","publisher":"Wrong Pub"}</script>"#.into()
            } else {
                r#"<script type="application/ld+json">{"@type":"Book","isbn":"0743273567","publisher":"Scribner","inLanguage":"English"}</script>"#.into()
            };
            ureq::http::Response::new(ureq::Body::builder().data(body))
        }));

        let editions = batch.lookup("Apple Books", "9780743273565", true).unwrap();
        assert_eq!(editions.len(), 1);
        assert_eq!(editions[0].title, "Right Edition");
        assert_eq!(editions[0].publisher, "Scribner");
        assert_eq!(editions[0].language, "eng");
    }

    #[test]
    fn apple_gracefully_falls_back_when_json_ld_fetch_fails_or_url_untrusted() {
        let calls = Arc::new(Mutex::new(0usize));
        let c = calls.clone();
        let lookup_json = json!({
            "results": [
                {
                    "kind": "ebook",
                    "trackName": "Fallback Book",
                    "artistName": "Jane Doe",
                    "releaseDate": "2023-04-01T00:00:00Z",
                    "artworkUrl100": "https://is2-ssl.mzstatic.com/img/100x100bb.jpg",
                    "trackViewUrl": "https://books.apple.com/us/book/fallback/id99"
                },
                {
                    "kind": "ebook",
                    "trackName": "Untrusted View URL Book",
                    "artistName": "John Doe",
                    "trackViewUrl": "https://evil.example/us/book/id100"
                }
            ]
        })
        .to_string();

        let mut batch = Batch::with_providers(None);
        batch.captured_http = Some(Box::new(move |url, _| {
            *c.lock().unwrap() += 1;
            if url.domain() == Some("itunes.apple.com") {
                ureq::http::Response::new(ureq::Body::builder().data(lookup_json.clone()))
            } else {
                ureq::http::Response::builder()
                    .status(503)
                    .body(ureq::Body::builder().data(Vec::<u8>::new()))
                    .unwrap()
            }
        }));

        let editions = batch.lookup("Apple Books", "9780743273565", true).unwrap();
        assert_eq!(editions.len(), 2);
        assert_eq!(editions[0].title, "Fallback Book");
        assert_eq!(editions[0].publisher, "");
        assert_eq!(editions[0].pubdate, "2023-04-01");
        assert_eq!(
            editions[0].covers[0],
            "https://is2-ssl.mzstatic.com/img/1400x1400bb.jpg"
        );
        assert_eq!(editions[1].title, "Untrusted View URL Book");
        // Only /lookup and books.apple.com were fetched; evil.example was skipped.
        assert_eq!(*calls.lock().unwrap(), 2);
    }

    #[test]
    fn apple_pauses_itunes_on_http_403_429_and_503() {
        for status in [403u16, 429, 503] {
            let calls = Arc::new(Mutex::new(0usize));
            let c = calls.clone();
            let mut batch = Batch::with_providers(None);
            batch.captured_http = Some(Box::new(move |_, _| {
                *c.lock().unwrap() += 1;
                ureq::http::Response::builder()
                    .status(status)
                    .body(ureq::Body::builder().data(Vec::<u8>::new()))
                    .unwrap()
            }));

            assert!(batch.lookup("Apple Books", "9780743273565", true).is_err());
            let err = batch
                .lookup("Apple Books", "9781634312035", true)
                .unwrap_err();
            assert!(err.contains("paused"), "status {status}: {err}");
            assert_eq!(*calls.lock().unwrap(), 1);
        }
    }
}
