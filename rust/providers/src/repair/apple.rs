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

#[derive(Debug, PartialEq, Eq)]
enum IsbnMatch {
    Confirmed,
    Mismatch,
    Absent,
}

fn classify_isbn(value: &Value, expected: &str) -> IsbnMatch {
    let raw_values: Vec<&str> = match value {
        Value::String(s) => vec![s.as_str()],
        Value::Array(arr) => arr.iter().filter_map(Value::as_str).collect(),
        _ => return IsbnMatch::Absent,
    };
    let non_empty: Vec<&str> = raw_values
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if non_empty.is_empty() {
        return IsbnMatch::Absent;
    }
    let target = normalize_isbn(expected).unwrap_or_else(|| expected.to_owned());
    if non_empty
        .into_iter()
        .all(|raw| normalize_isbn(raw).as_deref() == Some(target.as_str()))
    {
        IsbnMatch::Confirmed
    } else {
        IsbnMatch::Mismatch
    }
}

fn extract_name(v: &Value) -> Option<&str> {
    fn single(node: &Value) -> Option<&str> {
        node.as_str()
            .or_else(|| node["name"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
    single(v).or_else(|| v.as_array().and_then(|arr| arr.iter().find_map(single)))
}

fn extract_authors(v: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_raw = |raw: &str| {
        for author in parse_authors(raw) {
            if !out.contains(&author) {
                out.push(author);
            }
        }
    };
    match v {
        Value::String(s) => push_raw(s),
        Value::Object(_) => {
            if let Some(name) = v["name"].as_str() {
                push_raw(name);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                if let Some(raw) = item.as_str().or_else(|| item["name"].as_str()) {
                    push_raw(raw);
                }
            }
        }
        _ => {}
    }
    out
}

fn collect_book_nodes<'a>(v: &'a Value, out: &mut Vec<&'a Value>) {
    match v {
        Value::Array(arr) => {
            for item in arr {
                collect_book_nodes(item, out);
            }
        }
        Value::Object(_) => {
            if is_book_schema(v) {
                out.push(v);
            }
            if let Some(graph) = v.get("@graph") {
                collect_book_nodes(graph, out);
            }
        }
        _ => {}
    }
}

fn resolve_single_value<I>(values: I) -> (String, bool)
where
    I: IntoIterator<Item = String>,
{
    let mut chosen: Option<String> = None;
    for value in values {
        if value.is_empty() {
            continue;
        }
        match &chosen {
            None => chosen = Some(value),
            Some(existing) if existing.eq_ignore_ascii_case(&value) => {}
            Some(_) => return (String::new(), true),
        }
    }
    (chosen.unwrap_or_default(), false)
}

struct BookDetail {
    publisher: String,
    language: String,
    authors: Vec<String>,
    isbn: IsbnMatch,
    incomplete: bool,
}

fn parse_book_detail(html: &[u8], expected_isbn: &str) -> Option<BookDetail> {
    let doc = Html::parse_document(&String::from_utf8_lossy(html));
    let groups = crate::nook::groups(&doc);
    let mut books = Vec::new();
    for group in &groups {
        collect_book_nodes(group, &mut books);
    }
    if books.is_empty() {
        return None;
    }

    let mut confirmed = Vec::new();
    let mut has_mismatch = false;
    for node in &books {
        match classify_isbn(&node["isbn"], expected_isbn) {
            IsbnMatch::Confirmed => confirmed.push(*node),
            IsbnMatch::Mismatch => has_mismatch = true,
            IsbnMatch::Absent => {}
        }
    }

    if !confirmed.is_empty() {
        let (publisher, pub_conflict) = resolve_single_value(
            confirmed
                .iter()
                .filter_map(|n| extract_name(&n["publisher"]).map(str::to_owned)),
        );
        let (lang, lang_conflict) = resolve_single_value(
            confirmed
                .iter()
                .filter_map(|n| extract_name(&n["inLanguage"]).map(language)),
        );
        let mut authors: Option<Vec<String>> = None;
        for node in &confirmed {
            let list = extract_authors(&node["author"]);
            if list.is_empty() {
                continue;
            }
            match &authors {
                None => authors = Some(list),
                Some(existing) if *existing == list => {}
                Some(_) => {
                    authors = Some(Vec::new());
                    break;
                }
            }
        }
        return Some(BookDetail {
            publisher,
            language: lang,
            authors: authors.unwrap_or_default(),
            isbn: IsbnMatch::Confirmed,
            incomplete: pub_conflict || lang_conflict,
        });
    }

    if has_mismatch {
        return Some(BookDetail {
            publisher: String::new(),
            language: String::new(),
            authors: Vec::new(),
            isbn: IsbnMatch::Mismatch,
            incomplete: false,
        });
    }

    // All Book nodes lacked an ISBN.
    let (publisher, lang) = if books.len() == 1 {
        let node = books[0];
        (
            extract_name(&node["publisher"])
                .unwrap_or_default()
                .to_owned(),
            extract_name(&node["inLanguage"])
                .map(language)
                .unwrap_or_default(),
        )
    } else {
        (String::new(), String::new())
    };
    Some(BookDetail {
        publisher,
        language: lang,
        authors: Vec::new(),
        isbn: IsbnMatch::Absent,
        incomplete: true,
    })
}

impl Batch {
    pub(super) fn apple(&mut self, key: &str) -> Result<Vec<Edition>, String> {
        let mut url = Url::parse("https://itunes.apple.com/lookup").unwrap();
        url.query_pairs_mut().append_pair("isbn", key);
        let bytes = self.fetch(url.as_str(), 7_000_000).map_err(|e| e.message)?;
        let body: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        let ebooks: Vec<&Value> = body["results"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|entry| entry["kind"].as_str() == Some("ebook"))
            .collect();
        let ambiguous = ebooks.len() > 1;
        let mut out = Vec::new();
        let mut fetch_error: Option<String> = None;
        for entry in ebooks {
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
                needs_ebook_evidence: true,
                listed_isbn: String::new(),
                ..Default::default()
            };
            let detail = match entry["trackViewUrl"].as_str().and_then(books_view_url) {
                Some(view_url) => match self.fetch(view_url.as_str(), 7_000_000) {
                    Ok(html) => parse_book_detail(&html, key),
                    Err(e) => {
                        fetch_error.get_or_insert(e.message);
                        None
                    }
                },
                None => None,
            };
            match detail {
                Some(detail) if detail.isbn == IsbnMatch::Mismatch => continue,
                Some(detail) if detail.isbn == IsbnMatch::Confirmed => {
                    edition.listed_isbn = key.to_owned();
                    edition.needs_ebook_evidence = false;
                    edition.publisher = detail.publisher;
                    edition.language = detail.language;
                    edition.incomplete = detail.incomplete;
                    if edition.authors.is_empty() {
                        edition.authors = detail.authors;
                    }
                    out.push(edition);
                }
                other => {
                    if ambiguous {
                        continue;
                    }
                    if let Some(detail) = other {
                        edition.publisher = detail.publisher;
                        edition.language = detail.language;
                    }
                    edition.listed_isbn.clear();
                    edition.needs_ebook_evidence = true;
                    edition.incomplete = true;
                    out.push(edition);
                }
            }
        }
        if ambiguous
            && out.is_empty()
            && let Some(err) = fetch_error
        {
            return Err(err);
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
                incomplete: false,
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
    fn apple_degrades_single_unverified_result_and_drops_ambiguous_ones() {
        // 1. Single ebook with books.apple.com 503 -> degraded fallback + books.apple.com paused.
        let calls = Arc::new(Mutex::new(Vec::new()));
        let c = calls.clone();
        let single_lookup = json!({
            "results": [{
                "kind": "ebook",
                "trackName": "Fallback Book",
                "artistName": "Jane Doe",
                "releaseDate": "2023-04-01T00:00:00Z",
                "artworkUrl100": "https://is2-ssl.mzstatic.com/img/100x100bb.jpg",
                "trackViewUrl": "https://books.apple.com/us/book/fallback/id99"
            }]
        })
        .to_string();

        let mut batch = Batch::with_providers(None);
        batch.captured_http = Some(Box::new(move |url, _| {
            c.lock().unwrap().push(url.to_string());
            if url.domain() == Some("itunes.apple.com") {
                ureq::http::Response::new(ureq::Body::builder().data(single_lookup.clone()))
            } else {
                ureq::http::Response::builder()
                    .status(503)
                    .body(ureq::Body::builder().data(Vec::<u8>::new()))
                    .unwrap()
            }
        }));

        let editions = batch.lookup("Apple Books", "9780743273565", true).unwrap();
        assert_eq!(editions.len(), 1);
        assert_eq!(editions[0].title, "Fallback Book");
        assert_eq!(editions[0].publisher, "");
        assert_eq!(editions[0].pubdate, "2023-04-01");
        assert_eq!(editions[0].listed_isbn, "");
        assert!(editions[0].needs_ebook_evidence);
        assert!(editions[0].incomplete);
        assert_eq!(
            editions[0].covers[0],
            "https://is2-ssl.mzstatic.com/img/1400x1400bb.jpg"
        );
        // Second ISBN lookup must not hit books.apple.com again (paused on 503).
        let editions2 = batch.lookup("Apple Books", "9781634312035", true).unwrap();
        assert_eq!(editions2.len(), 1);
        assert!(editions2[0].incomplete);
        assert!(editions2[0].needs_ebook_evidence);
        assert_eq!(
            calls
                .lock()
                .unwrap()
                .iter()
                .filter(|u| u.contains("books.apple.com"))
                .count(),
            1
        );

        // 2. Single ebook with untrusted trackViewUrl -> degraded fallback, untrusted host skipped.
        let untrusted_calls = Arc::new(Mutex::new(0usize));
        let uc = untrusted_calls.clone();
        let untrusted_lookup = json!({
            "results": [{
                "kind": "ebook",
                "trackName": "Untrusted View URL Book",
                "artistName": "John Doe",
                "trackViewUrl": "https://evil.example/us/book/id100"
            }]
        })
        .to_string();
        let mut batch = Batch::with_providers(None);
        batch.captured_http = Some(Box::new(move |_, _| {
            *uc.lock().unwrap() += 1;
            ureq::http::Response::new(ureq::Body::builder().data(untrusted_lookup.clone()))
        }));
        let editions = batch.lookup("Apple Books", "9780743273565", true).unwrap();
        assert_eq!(editions.len(), 1);
        assert_eq!(editions[0].listed_isbn, "");
        assert!(editions[0].needs_ebook_evidence);
        assert!(editions[0].incomplete);
        assert_eq!(*untrusted_calls.lock().unwrap(), 1);

        // 3. Ambiguous (>1 ebook results) with unverified/failed detail -> dropped completely.
        let ambiguous_lookup = json!({
            "results": [
                {
                    "kind": "ebook",
                    "trackName": "Candidate A",
                    "artistName": "Jane Doe",
                    "trackViewUrl": "https://books.apple.com/us/book/a/id1"
                },
                {
                    "kind": "ebook",
                    "trackName": "Candidate B",
                    "artistName": "John Doe",
                    "trackViewUrl": "https://evil.example/us/book/id2"
                }
            ]
        })
        .to_string();
        let mut batch = Batch::with_providers(None);
        batch.captured_http = Some(Box::new(move |url, _| {
            if url.domain() == Some("itunes.apple.com") {
                ureq::http::Response::new(ureq::Body::builder().data(ambiguous_lookup.clone()))
            } else {
                ureq::http::Response::new(ureq::Body::builder().data(
                    r#"<script type="application/ld+json">{"@type":"Book","name":"Candidate A","publisher":"Pub A"}</script>"#,
                ))
            }
        }));
        let editions = batch.lookup("Apple Books", "9780743273565", true).unwrap();
        assert!(editions.is_empty());
    }

    #[test]
    fn apple_handles_multiple_and_conflicting_json_ld_book_nodes() {
        // 1. First Book node mismatches, second in @graph matches -> selects matching node.
        let html = br#"<script type="application/ld+json">{"@graph":[
            {"@type":"Book","isbn":"9780000000002","publisher":"Wrong Pub","inLanguage":"fr"},
            {"@type":"Book","isbn":"9780743273565","publisher":"Scribner","inLanguage":"en-US"}
        ]}</script>"#;
        let detail = parse_book_detail(html, "9780743273565").unwrap();
        assert_eq!(detail.isbn, IsbnMatch::Confirmed);
        assert_eq!(detail.publisher, "Scribner");
        assert_eq!(detail.language, "eng");
        assert!(!detail.incomplete);

        // 2. Two matching Book nodes disagree on publisher -> publisher cleared, incomplete = true.
        let html = br#"<script type="application/ld+json">[
            {"@type":"Book","isbn":"9780743273565","publisher":"Pub A","inLanguage":"en-US"},
            {"@type":"Book","isbn":"0743273567","publisher":"Pub B","inLanguage":"English"}
        ]</script>"#;
        let detail = parse_book_detail(html, "9780743273565").unwrap();
        assert_eq!(detail.isbn, IsbnMatch::Confirmed);
        assert_eq!(detail.publisher, "");
        assert_eq!(detail.language, "eng");
        assert!(detail.incomplete);

        // 3. No matching Book node and one has mismatched ISBN -> Mismatch.
        let html = br#"<script type="application/ld+json">[
            {"@type":"Book","publisher":"No ISBN Pub"},
            {"@type":"Book","isbn":"9780000000002","publisher":"Wrong Pub"}
        ]</script>"#;
        let detail = parse_book_detail(html, "9780743273565").unwrap();
        assert_eq!(detail.isbn, IsbnMatch::Mismatch);

        // 4. Multiple Book nodes all lacking ISBN -> Absent, no arbitrary publisher/language picked.
        let html = br#"<script type="application/ld+json">[
            {"@type":"Book","publisher":"Pub A","inLanguage":"en"},
            {"@type":"Book","publisher":"Pub B","inLanguage":"fr"}
        ]</script>"#;
        let detail = parse_book_detail(html, "9780743273565").unwrap();
        assert_eq!(detail.isbn, IsbnMatch::Absent);
        assert_eq!(detail.publisher, "");
        assert_eq!(detail.language, "");
        assert!(detail.incomplete);
    }

    #[test]
    fn apple_falls_back_to_verified_json_ld_author_when_artist_name_empty() {
        for (author_json, expected) in [
            (r#""Helen Pluckrose""#, vec!["Helen Pluckrose"]),
            (
                r#"{"@type":"Person","name":"Helen Pluckrose"}"#,
                vec!["Helen Pluckrose"],
            ),
            (
                r#"[{"@type":"Person","name":"Helen Pluckrose"},"James Lindsay"]"#,
                vec!["Helen Pluckrose", "James Lindsay"],
            ),
        ] {
            let lookup_json = json!({
                "results": [{
                    "kind": "ebook",
                    "trackName": "Cynical Theories",
                    "artistName": "",
                    "trackViewUrl": "https://books.apple.com/us/book/cynical/id1"
                }]
            })
            .to_string();
            let detail_html = format!(
                r#"<script type="application/ld+json">{{"@type":"Book","isbn":"9781634312035","author":{author_json},"publisher":"Pitchstone"}}</script>"#
            );
            let mut batch = Batch::with_providers(None);
            batch.captured_http = Some(Box::new(move |url, _| {
                let body = if url.domain() == Some("itunes.apple.com") {
                    lookup_json.clone()
                } else {
                    detail_html.clone()
                };
                ureq::http::Response::new(ureq::Body::builder().data(body))
            }));
            let editions = batch.lookup("Apple Books", "9781634312035", true).unwrap();
            assert_eq!(editions.len(), 1);
            assert_eq!(editions[0].authors, expected);
            assert_eq!(editions[0].listed_isbn, "9781634312035");
            assert!(!editions[0].needs_ebook_evidence);
        }

        // Unverified (Absent ISBN) JSON-LD author is NOT used as fallback.
        let lookup_json = json!({
            "results": [{
                "kind": "ebook",
                "trackName": "Cynical Theories",
                "artistName": "",
                "trackViewUrl": "https://books.apple.com/us/book/cynical/id1"
            }]
        })
        .to_string();
        let mut batch = Batch::with_providers(None);
        batch.captured_http = Some(Box::new(move |url, _| {
            let body = if url.domain() == Some("itunes.apple.com") {
                lookup_json.clone()
            } else {
                r#"<script type="application/ld+json">{"@type":"Book","author":"Unverified Author"}</script>"#.into()
            };
            ureq::http::Response::new(ureq::Body::builder().data(body))
        }));
        let editions = batch.lookup("Apple Books", "9781634312035", true).unwrap();
        assert_eq!(editions.len(), 1);
        assert!(editions[0].authors.is_empty());
        assert!(editions[0].incomplete);
    }

    #[test]
    fn apple_pauses_books_apple_com_on_http_403_and_503() {
        for status in [403u16, 503] {
            let book_calls = Arc::new(Mutex::new(0usize));
            let bc = book_calls.clone();
            let lookup_json = json!({
                "results": [{
                    "kind": "ebook",
                    "trackName": "Test Book",
                    "artistName": "Jane Doe",
                    "trackViewUrl": "https://books.apple.com/us/book/test/id1"
                }]
            })
            .to_string();
            let mut batch = Batch::with_providers(None);
            batch.captured_http = Some(Box::new(move |url, _| {
                if url.domain() == Some("itunes.apple.com") {
                    ureq::http::Response::new(ureq::Body::builder().data(lookup_json.clone()))
                } else {
                    *bc.lock().unwrap() += 1;
                    ureq::http::Response::builder()
                        .status(status)
                        .body(ureq::Body::builder().data(Vec::<u8>::new()))
                        .unwrap()
                }
            }));

            let _ = batch.lookup("Apple Books", "9780743273565", true).unwrap();
            let _ = batch.lookup("Apple Books", "9781634312035", true).unwrap();
            assert_eq!(
                *book_calls.lock().unwrap(),
                1,
                "books.apple.com should pause after HTTP {status}"
            );
        }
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

    #[test]
    fn apple_ambiguous_detail_outage_returns_error_instead_of_cached_miss() {
        let calls = Arc::new(Mutex::new(0usize));
        let c = calls.clone();
        let lookup_json = json!({
            "results": [
                {
                    "kind": "ebook",
                    "trackName": "Candidate A",
                    "artistName": "Jane Doe",
                    "trackViewUrl": "https://books.apple.com/us/book/a/id1"
                },
                {
                    "kind": "ebook",
                    "trackName": "Candidate B",
                    "artistName": "Jane Doe",
                    "trackViewUrl": "https://books.apple.com/us/book/b/id2"
                }
            ]
        })
        .to_string();
        let mut batch = Batch::with_providers(None);
        batch.captured_http = Some(Box::new(move |url, _| {
            if url.domain() == Some("itunes.apple.com") {
                ureq::http::Response::new(ureq::Body::builder().data(lookup_json.clone()))
            } else {
                *c.lock().unwrap() += 1;
                ureq::http::Response::builder()
                    .status(503)
                    .body(ureq::Body::builder().data(Vec::<u8>::new()))
                    .unwrap()
            }
        }));
        let err = batch
            .lookup("Apple Books", "9780743273565", true)
            .unwrap_err();
        assert!(err.contains("503"), "{err}");
        // Not cached as empty miss; second call still sees books.apple.com paused and errors.
        let err2 = batch
            .lookup("Apple Books", "9780743273565", true)
            .unwrap_err();
        assert!(err2.contains("paused"), "{err2}");
        assert_eq!(*calls.lock().unwrap(), 1);
    }
}
