use super::*;
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

#[test]
fn original_store_contracts() {
    let root = std::env::var_os("PROVIDER_CASE_ROOT")
        .filter(|_| std::env::var_os("PROVIDER_REPLAY_CASE").is_some())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/repair"));
    let cases: HashMap<String, Value> =
        serde_json::from_slice(&std::fs::read(root.join("cases.json")).unwrap()).unwrap();
    let selected = std::env::var("PROVIDER_REPLAY_CASE").ok();
    for (name, c) in cases {
        if selected.as_ref().is_some_and(|s| s != &name) {
            continue;
        }
        let calls = Arc::new(Mutex::new(vec![]));
        let mut results = vec![];
        if let Some(file) = c["amazon"].as_str() {
            let bytes = std::fs::read(root.join(file)).unwrap();
            let doc = crate::listings::parse_page(&bytes, "Amazon").unwrap();
            let expected = c["expected"].as_str().filter(|s| !s.is_empty());
            results.push(json!(
                retailers::amazon_detail(&doc, c["asin"].as_str().unwrap(), expected)
                    .into_iter()
                    .collect::<Vec<_>>()
            ));
        } else {
            let data = c["http"].clone();
            let calls = calls.clone();
            let path = root.clone();
            let mut b = Batch {
                google_key: if c["google_key"] == true {
                    "fixture".into()
                } else {
                    String::new()
                },
                ..Default::default()
            };
            b.captured_http = Some(Box::new(move |url, key| {
                calls.lock().unwrap().push(json!([url.as_str(), key]));
                let reply = &data[url.as_str()];
                assert!(!reply.is_null(), "Unrecorded request {url}");
                let mut builder = ureq::http::Response::builder()
                    .status(reply["status"].as_u64().unwrap_or(200) as u16);
                if let Some(v) = reply["retry_after"].as_str() {
                    builder = builder.header("Retry-After", v)
                }
                let body = if let Some(f) = reply["file"].as_str() {
                    std::fs::read(path.join(f)).unwrap()
                } else {
                    reply["body"].as_str().unwrap_or("").as_bytes().to_vec()
                };
                builder.body(ureq::Body::builder().data(body)).unwrap()
            }));
            for op in c["lookups"].as_array().unwrap() {
                let result = match b.lookup(
                    op[0].as_str().unwrap(),
                    op[1].as_str().unwrap(),
                    op[2].as_bool().unwrap(),
                ) {
                    Ok(records) => json!(records),
                    Err(e) => {
                        let code = e
                            .split(|c: char| !c.is_ascii_digit())
                            .find(|s| s.len() == 3)
                            .unwrap_or_else(|| panic!("{e}"))
                            .parse::<u16>()
                            .unwrap();
                        json!({"http":code})
                    }
                };
                results.push(result);
            }
        }
        let out = json!({"requests":*calls.lock().unwrap(),"results":results});
        if selected.is_some() {
            println!("PROVIDER_RESULT {out}");
        } else {
            let expected =
                std::fs::read(root.join("recordings").join(format!("{name}.stdout"))).unwrap();
            assert_eq!(
                out,
                serde_json::from_slice::<Value>(&expected).unwrap(),
                "{name}"
            );
        }
    }
}

#[test]
fn native_kindle_search_limits_detail_requests_and_pauses_after_challenge() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/repair");
    let originals = std::fs::read_to_string(root.join("kindle.html")).unwrap();
    let ids = ["B000000001", "B000000002", "B000000003", "B000000004"];
    let calls = Arc::new(Mutex::new(vec![]));
    let logs = calls.clone();
    let mut batch = Batch {
        captured_http: Some(Box::new(move |url, _| {
            logs.lock().unwrap().push(url.to_string());
            let html = if url.path() == "/s" {
                ids.iter()
                    .map(|k| format!(r#"<div data-asin="{k}"></div>"#))
                    .collect::<String>()
            } else {
                let id = url.path().rsplit('/').next().unwrap();
                originals.replace(ids[0], id)
            };
            ureq::http::Response::new(ureq::Body::builder().data(html))
        })),
        ..Default::default()
    };
    assert_eq!(
        batch
            .lookup("Amazon Kindle", "9780743273565", true)
            .unwrap()
            .len(),
        3
    );
    let expected = [
        "https://www.amazon.com/s?i=digital-text&k=9780743273565",
        "https://www.amazon.com/dp/B000000001",
        "https://www.amazon.com/dp/B000000002",
        "https://www.amazon.com/dp/B000000003",
    ];
    assert_eq!(*calls.lock().unwrap(), expected);
    batch
        .lookup("Amazon Kindle", "9780743273565", true)
        .unwrap();
    assert_eq!(calls.lock().unwrap().len(), 4);
    let count = Arc::new(Mutex::new(0));
    let received = count.clone();
    batch.captured_http = Some(Box::new(move |_, _| {
        *received.lock().unwrap() += 1;
        ureq::http::Response::new(ureq::Body::builder().data("<form id='captcha-form'></form>"))
    }));
    for asin in ["B000000009", "B000000008"] {
        assert!(batch.lookup("Amazon Kindle", asin, false).is_err());
    }
    assert_eq!(*count.lock().unwrap(), 1);
}

#[test]
fn google_key_from_trims_whitespace_and_ignores_blank_keys() {
    assert_eq!(google_key_from(&json!({})), "");
    assert_eq!(google_key_from(&json!({"google_key": "   \t\n "})), "");
    assert_eq!(
        google_key_from(&json!({"google_key": "  my-api-key \n"})),
        "my-api-key"
    );
}

#[test]
fn verified_google_volumes_include_editor_sizes_without_duplicate_requests() {
    let base = "https://books.google.com/books/content?id=verified&printsec=frontcover&img=1";
    let mut edition = Edition {
        source: "Google Books".into(),
        covers: vec![format!("{base}&zoom=0"), format!("{base}&zoom=3")],
        ..Default::default()
    };
    let urls = edition.cover_urls();
    assert_eq!(urls.len(), 3);
    assert_eq!(urls[2], format!("{base}&zoom=1"));
    edition.covers = urls.clone();
    assert_eq!(edition.cover_urls(), urls);
}

#[test]
fn nook_and_repair_share_ebook_variant_and_image_selection() {
    let link = "https://www.barnesandnoble.com/w/book/123?ean=9780743273565";
    let html = format!(
        r#"<script type="application/ld+json">{{"hasVariant":[
        {{"sku":"9780743273565","bookFormat":"Hardcover","image":"print.jpg"}},
        {{"sku":"9780743273565","url":"{link}","bookFormat":"ebook","name":"Night Harbor","image":["https://example.org/wrong.jpg",{{"contentUrl":"//cdn.shopify.com/book.jpg"}}]}}
    ]}}</script>"#
    );
    let editions = retailers::barnes(html.as_bytes(), "9780743273565").unwrap();
    assert_eq!(editions[0].covers, ["https://cdn.shopify.com/book.jpg"]);
}
