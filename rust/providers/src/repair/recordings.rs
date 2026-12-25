use super::*;
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

#[test]
fn original_store_contracts() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/repair");
    let cases: HashMap<String, Value> =
        serde_json::from_slice(&std::fs::read(root.join("cases.json")).unwrap()).unwrap();
    for (name, c) in cases {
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
        let expected =
            std::fs::read(root.join("recordings").join(format!("{name}.stdout"))).unwrap();
        assert_eq!(
            out,
            serde_json::from_slice::<Value>(&expected).unwrap(),
            "{name}"
        );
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

struct UnusedWire;
impl crate::http::Wire for UnusedWire {
    fn get(&self, url: &Url) -> Result<crate::http::Reply, String> {
        panic!("unexpected wire get {url}");
    }
    fn form(&self, url: &Url, _: &str) -> Result<crate::http::Reply, String> {
        panic!("unexpected wire form {url}");
    }
}

fn test_providers() -> (
    tempfile::TempDir,
    crate::Providers,
    Arc<Mutex<Vec<Duration>>>,
) {
    let dir = tempfile::tempdir().unwrap();
    let waits = Arc::new(Mutex::new(Vec::new()));
    let w = waits.clone();
    let providers = crate::Providers {
        wire: Arc::new(UnusedWire),
        cache: dir.path().join("cache"),
        config: dir.path().join("config"),
        now: Arc::new(|| std::time::UNIX_EPOCH + Duration::from_secs(1000)),
        sleep: Arc::new(move |d| w.lock().unwrap().push(d)),
    };
    (dir, providers, waits)
}

fn png_bytes(width: u32, height: u32) -> Vec<u8> {
    let img = image::RgbImage::from_pixel(width, height, image::Rgb([12, 34, 56]));
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

fn gif_1x1_bytes() -> Vec<u8> {
    let img = image::RgbImage::from_pixel(1, 1, image::Rgb([0, 0, 0]));
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut out, image::ImageFormat::Gif)
        .unwrap();
    out.into_inner()
}

#[test]
fn kindle_download_returns_ok_for_1x1_gif_placeholder_without_caching() {
    let (_dir, providers, _waits) = test_providers();
    let gif = gif_1x1_bytes();
    let reply_bytes = gif.clone();
    let mut batch = Batch::with_providers(Some(providers.clone()));
    batch.captured_http = Some(Box::new(move |_, _| {
        ureq::http::Response::new(ureq::Body::builder().data(reply_bytes.clone()))
    }));
    let url = crate::kindle_covers::image_url("B000000011");
    let downloaded = batch.download(&url, 12_000_000).unwrap();
    assert_eq!(downloaded, gif);
    assert!(
        providers
            .cached_kindle_image("B000000011")
            .unwrap()
            .is_none()
    );
}

#[test]
fn kindle_download_skips_pace_search_when_cdn_is_paused() {
    // 1. Paused after HTTP 429.
    let (_dir, providers, waits) = test_providers();
    let calls = Arc::new(Mutex::new(0usize));
    let c = calls.clone();
    let mut batch = Batch::with_providers(Some(providers));
    batch.captured_http = Some(Box::new(move |_, _| {
        *c.lock().unwrap() += 1;
        ureq::http::Response::builder()
            .status(429)
            .body(ureq::Body::builder().data(Vec::<u8>::new()))
            .unwrap()
    }));
    let first = crate::kindle_covers::image_url("B000000021");
    let second = crate::kindle_covers::image_url("B000000022");
    assert!(batch.download(&first, 12_000_000).is_err());
    let err = batch.download(&second, 12_000_000).unwrap_err();
    assert!(err.contains("paused"));
    assert_eq!(*calls.lock().unwrap(), 1);
    assert!(waits.lock().unwrap().is_empty());

    // 2. Paused after HTML verification challenge.
    let (_dir, providers, waits) = test_providers();
    let calls = Arc::new(Mutex::new(0usize));
    let c = calls.clone();
    let mut batch = Batch::with_providers(Some(providers));
    batch.captured_http = Some(Box::new(move |_, _| {
        *c.lock().unwrap() += 1;
        ureq::http::Response::new(ureq::Body::builder().data("<form id='captcha-form'></form>"))
    }));
    let err1 = batch.download(&first, 12_000_000).unwrap_err();
    assert!(err1.contains("verification"));
    let err2 = batch.download(&second, 12_000_000).unwrap_err();
    assert!(err2.contains("paused"));
    assert_eq!(*calls.lock().unwrap(), 1);
    assert!(waits.lock().unwrap().is_empty());
}

#[test]
fn kindle_repair_respects_the_shared_queue_limit() {
    let (_dir, providers, waits) = test_providers();
    providers
        .db()
        .unwrap()
        .execute(
            "INSERT INTO provider_pacing VALUES(?1, 5000)",
            [crate::kindle_covers::CDN],
        )
        .unwrap();
    let mut batch = Batch::with_providers(Some(providers));
    batch.captured_http = Some(Box::new(|_, _| panic!("request exceeded the queue limit")));
    let url = crate::kindle_covers::image_url("B000000022");
    assert!(
        batch
            .download(&url, 12_000_000)
            .unwrap_err()
            .contains("too long")
    );
    assert!(waits.lock().unwrap().is_empty());
}

#[test]
fn kindle_download_caches_valid_covers_and_ignores_cache_open_errors() {
    let (_dir, providers, waits) = test_providers();
    let cover = png_bytes(120, 180);
    let reply_bytes = cover.clone();
    let calls = Arc::new(Mutex::new(0usize));
    let c = calls.clone();
    let mut batch = Batch::with_providers(Some(providers.clone()));
    batch.captured_http = Some(Box::new(move |_, _| {
        *c.lock().unwrap() += 1;
        ureq::http::Response::new(ureq::Body::builder().data(reply_bytes.clone()))
    }));
    let url = crate::kindle_covers::image_url("B000000031");
    assert_eq!(batch.download(&url, 12_000_000).unwrap(), cover);
    assert_eq!(batch.download(&url, 12_000_000).unwrap(), cover);
    assert_eq!(*calls.lock().unwrap(), 1);
    assert!(waits.lock().unwrap().is_empty());
    assert_eq!(
        providers
            .cached_kindle_image("B000000031")
            .unwrap()
            .unwrap()
            .image,
        cover
    );

    // Unopenable SQLite cache directory falls back to self.fetch without failing.
    let (dir, mut broken_providers, _) = test_providers();
    let blocker = dir.path().join("not-a-dir");
    std::fs::write(&blocker, b"file").unwrap();
    broken_providers.cache = blocker;
    let reply_bytes = cover.clone();
    let mut batch = Batch::with_providers(Some(broken_providers));
    batch.captured_http = Some(Box::new(move |_, _| {
        ureq::http::Response::new(ureq::Body::builder().data(reply_bytes.clone()))
    }));
    assert_eq!(batch.download(&url, 12_000_000).unwrap(), cover);
}

#[test]
fn language_normalizes_trimmed_case_insensitive_names_and_codes() {
    assert_eq!(language("english"), "eng");
    assert_eq!(language(" English "), "eng");
    assert_eq!(language(" en "), "eng");
    assert_eq!(language(" en-US "), "eng");
    assert_eq!(language("FRENCH"), "fra");
    assert_eq!(language("   "), "");
}

#[test]
fn trusted_rejects_explicit_ports_and_fetch_blocks_verification_redirects() {
    assert!(trusted(
        &Url::parse("https://www.amazon.com/dp/B000000001").unwrap()
    ));
    assert!(!trusted(
        &Url::parse("https://www.amazon.com:8443/dp/B000000001").unwrap()
    ));

    // Amazon redirect to /ap/signin pauses Kindle for the batch.
    let calls = Arc::new(Mutex::new(0usize));
    let c = calls.clone();
    let mut batch = Batch::with_providers(None);
    batch.captured_http = Some(Box::new(move |_, _| {
        *c.lock().unwrap() += 1;
        ureq::http::Response::builder()
            .status(302)
            .header("Location", "https://www.amazon.com/ap/signin?openid=1")
            .body(ureq::Body::builder().data(Vec::<u8>::new()))
            .unwrap()
    }));
    let err1 = batch
        .lookup("Amazon Kindle", "B000000001", false)
        .unwrap_err();
    assert!(err1.contains("verification or sign-in"));
    assert!(batch.lookup("Amazon Kindle", "B000000002", false).is_err());
    assert_eq!(*calls.lock().unwrap(), 1);

    // Google feed redirect to consent.google.com pauses books.google.com.
    let calls = Arc::new(Mutex::new(0usize));
    let c = calls.clone();
    let mut batch = Batch::with_providers(None);
    batch.captured_http = Some(Box::new(move |_, _| {
        *c.lock().unwrap() += 1;
        ureq::http::Response::builder()
            .status(302)
            .header("Location", "https://consent.google.com/m?continue=x")
            .body(ureq::Body::builder().data(Vec::<u8>::new()))
            .unwrap()
    }));
    assert!(
        batch
            .lookup("Google Books", "9780743273565", true)
            .unwrap_err()
            .contains("verification or sign-in")
    );
    assert!(
        batch
            .lookup("Google Books", "9781736110591", true)
            .unwrap_err()
            .contains("paused")
    );
    assert_eq!(*calls.lock().unwrap(), 1);

    // Trailing-dot host shares pause key with normalized host.
    let mut batch = Batch::with_providers(None);
    batch
        .paused
        .insert("www.barnesandnoble.com".to_owned(), 429);
    batch.captured_http = Some(Box::new(|_, _| panic!("paused host must not be fetched")));
    assert!(
        batch
            .download("https://www.barnesandnoble.com./w/?ean=9780743273565", 1024)
            .unwrap_err()
            .contains("paused")
    );
}

#[test]
fn barnes_pauses_on_challenge_and_http_403() {
    // 1. HTTP 200 verification challenge pauses www.barnesandnoble.com.
    let calls = Arc::new(Mutex::new(0usize));
    let c = calls.clone();
    let mut batch = Batch::with_providers(None);
    batch.captured_http = Some(Box::new(move |_, _| {
        *c.lock().unwrap() += 1;
        ureq::http::Response::new(ureq::Body::builder().data("<form id='captcha-form'></form>"))
    }));
    assert!(
        batch
            .lookup("Barnes & Noble", "9780743273565", true)
            .unwrap_err()
            .contains("verification")
    );
    assert!(
        batch
            .lookup("Barnes & Noble", "9781736110591", true)
            .unwrap_err()
            .contains("paused")
    );
    assert_eq!(*calls.lock().unwrap(), 1);

    // 2. HTTP 403 pauses www.barnesandnoble.com.
    let calls = Arc::new(Mutex::new(0usize));
    let c = calls.clone();
    let mut batch = Batch::with_providers(None);
    batch.captured_http = Some(Box::new(move |_, _| {
        *c.lock().unwrap() += 1;
        ureq::http::Response::builder()
            .status(403)
            .body(ureq::Body::builder().data(Vec::<u8>::new()))
            .unwrap()
    }));
    assert!(
        batch
            .lookup("Barnes & Noble", "9780743273565", true)
            .is_err()
    );
    assert!(
        batch
            .lookup("Barnes & Noble", "9781736110591", true)
            .unwrap_err()
            .contains("paused")
    );
    assert_eq!(*calls.lock().unwrap(), 1);
}

#[test]
fn kindle_cdn_pauses_on_http_403_and_503_without_retry_after() {
    for status in [403u16, 503u16] {
        let (_dir, providers, waits) = test_providers();
        let calls = Arc::new(Mutex::new(0usize));
        let c = calls.clone();
        let mut batch = Batch::with_providers(Some(providers));
        batch.captured_http = Some(Box::new(move |_, _| {
            *c.lock().unwrap() += 1;
            ureq::http::Response::builder()
                .status(status)
                .body(ureq::Body::builder().data(Vec::<u8>::new()))
                .unwrap()
        }));
        let first = crate::kindle_covers::image_url("B000000041");
        let second = crate::kindle_covers::image_url("B000000042");
        assert!(batch.download(&first, 12_000_000).is_err());
        let err = batch.download(&second, 12_000_000).unwrap_err();
        assert!(err.contains("paused"), "status {status}: {err}");
        assert_eq!(*calls.lock().unwrap(), 1);
        assert!(waits.lock().unwrap().is_empty());
    }
}

#[test]
fn kindle_dp_404_returns_empty_and_caches_miss() {
    let calls = Arc::new(Mutex::new(0usize));
    let c = calls.clone();
    let mut batch = Batch::with_providers(None);
    batch.captured_http = Some(Box::new(move |_, _| {
        *c.lock().unwrap() += 1;
        ureq::http::Response::builder()
            .status(404)
            .body(ureq::Body::builder().data(Vec::<u8>::new()))
            .unwrap()
    }));
    assert!(
        batch
            .lookup("Amazon Kindle", "B000000099", false)
            .unwrap()
            .is_empty()
    );
    assert!(
        batch
            .lookup("Amazon Kindle", "B000000099", false)
            .unwrap()
            .is_empty()
    );
    assert_eq!(*calls.lock().unwrap(), 1);
}

#[test]
fn google_keyed_only_upgrades_leading_http_scheme() {
    let mut batch = Batch {
        google_key: "fixture".into(),
        ..Batch::with_providers(None)
    };
    let payload = json!({
        "items": [{
            "id": "abc123",
            "saleInfo": { "isEbook": true },
            "volumeInfo": {
                "title": "Night Harbor",
                "authors": ["A. Reader"],
                "industryIdentifiers": [{ "type": "ISBN_13", "identifier": "9780743273565" }],
                "imageLinks": {
                    "large": "https://books.google.com/books/content?id=abc123&next=http://example.com"
                }
            }
        }]
    })
    .to_string();
    batch.captured_http = Some(Box::new(move |_, _| {
        ureq::http::Response::new(ureq::Body::builder().data(payload.clone()))
    }));
    let editions = batch.lookup("Google Books", "9780743273565", true).unwrap();
    assert_eq!(editions.len(), 1);
    assert_eq!(
        editions[0].covers[1],
        "https://books.google.com/books/content?id=abc123&next=http://example.com"
    );
}

#[test]
fn amazon_host_honors_regional_preference_and_strips_series_word_suffix() {
    assert_eq!(amazon_host_from(&json!({})), "www.amazon.com");
    assert_eq!(
        amazon_host_from(&json!({"domain": "uk"})),
        "www.amazon.co.uk"
    );
    assert_eq!(
        amazon_host_from(&json!({"domain": "au"})),
        "www.amazon.com.au"
    );
    assert_eq!(
        amazon_host_from(&json!({"domain": "invalid"})),
        "www.amazon.com"
    );
    assert!(trusted(
        &Url::parse("https://www.amazon.co.uk/dp/B074TWG8V7").unwrap()
    ));

    let html = r##"<html><body>
        <input id="ASIN" value="B074TWG8V7"/>
        <span id="productTitle">The Courage To Be Disliked (Courage To series Book 1)</span>
        <span id="productSubtitle">Kindle Edition</span>
        <div id="bylineInfo"><span class="author"><a href="#">Ichiro Kishimi</a></span></div>
        <div id="seriesBulletWidget_feature_div">Book 1 of 2: Courage To</div>
    </body></html>"##;
    let doc = crate::listings::parse_page(html.as_bytes(), "Amazon Kindle").unwrap();
    let edition = retailers::amazon_detail(&doc, "B074TWG8V7", None).unwrap();
    assert_eq!(edition.title, "The Courage To Be Disliked");
    assert_eq!(edition.series, "Courage To");
    assert_eq!(edition.number, Some(1.0));
}

#[test]
fn google_feed_accepts_delisted_volume_without_buylink_as_needs_ebook_evidence() {
    let search = br#"<feed xmlns="http://www.w3.org/2005/Atom"><entry><id>http://www.google.com/books/feeds/volumes/uVMAEAAAQBAJ</id></entry></feed>"#;
    let detail = br#"<entry xmlns="http://www.w3.org/2005/Atom" xmlns:dc="http://purl.org/dc/terms"><title>Unsettled</title><dc:creator>Steven E. Koonin</dc:creator><dc:publisher>BenBella Books</dc:publisher><dc:date>2021-04-27</dc:date><dc:language>en</dc:language><dc:identifier>ISBN:9781953295248</dc:identifier><dc:identifier>ISBN:195329524X</dc:identifier></entry>"#;
    let mut batch = Batch::with_providers(None);
    batch.captured_http = Some(Box::new(move |url, _| {
        let body: &[u8] = if url.path().ends_with("/uVMAEAAAQBAJ") {
            detail
        } else {
            search
        };
        ureq::http::Response::new(ureq::Body::builder().data(body.to_vec()))
    }));
    let editions = batch.lookup("Google Books", "9781953295248", true).unwrap();
    assert_eq!(editions.len(), 1);
    assert_eq!(editions[0].title, "Unsettled");
    assert_eq!(editions[0].publisher, "BenBella Books");
    assert_eq!(editions[0].pubdate, "2021-04-27");
    assert!(editions[0].needs_ebook_evidence);
}

#[test]
fn google_strips_orm_distributor_suffix_in_keyed_and_feed_detail() {
    let mut keyed_batch = Batch {
        google_key: "fixture".into(),
        ..Batch::with_providers(None)
    };
    let payload = json!({
        "items": [{
            "id": "orm123",
            "saleInfo": { "isEbook": true },
            "volumeInfo": {
                "title": "Rust in Action",
                "authors": ["Tim McNamara"],
                "publisher": "  O'Reilly Media + ORM  ",
                "industryIdentifiers": [{ "type": "ISBN_13", "identifier": "9780743273565" }]
            }
        }]
    })
    .to_string();
    keyed_batch.captured_http = Some(Box::new(move |_, _| {
        ureq::http::Response::new(ureq::Body::builder().data(payload.clone()))
    }));
    let keyed_editions = keyed_batch
        .lookup("Google Books", "9780743273565", true)
        .unwrap();
    assert_eq!(keyed_editions.len(), 1);
    assert_eq!(keyed_editions[0].publisher, "O'Reilly Media");

    let search = br#"<feed xmlns="http://www.w3.org/2005/Atom"><entry><id>http://www.google.com/books/feeds/volumes/orm456</id></entry></feed>"#;
    let detail = "<entry xmlns=\"http://www.w3.org/2005/Atom\" xmlns:dc=\"http://purl.org/dc/terms\"><title>Le Livre</title><dc:creator>A. Author</dc:creator><dc:publisher> Éditions du Seuil + orm </dc:publisher><dc:identifier>ISBN:9781953295248</dc:identifier></entry>".as_bytes();
    let mut feed_batch = Batch::with_providers(None);
    feed_batch.captured_http = Some(Box::new(move |url, _| {
        let body: &[u8] = if url.path().ends_with("/orm456") {
            detail
        } else {
            search
        };
        ureq::http::Response::new(ureq::Body::builder().data(body.to_vec()))
    }));
    let feed_editions = feed_batch
        .lookup("Google Books", "9781953295248", true)
        .unwrap();
    assert_eq!(feed_editions.len(), 1);
    assert_eq!(feed_editions[0].publisher, "Éditions du Seuil");
}

#[test]
fn google_feed_skips_404_entry_and_redirected_store_pause_blocks_origin_host() {
    // 1. A 404 on one Google Atom feed entry does not discard a valid sibling entry.
    let search = br#"<feed xmlns="http://www.w3.org/2005/Atom"><entry><id>http://www.google.com/books/feeds/volumes/missing1</id></entry><entry><id>http://www.google.com/books/feeds/volumes/valid2</id></entry></feed>"#;
    let detail = br#"<entry xmlns="http://www.w3.org/2005/Atom" xmlns:dc="http://purl.org/dc/terms"><title>Night Harbor</title><dc:creator>A. Reader</dc:creator><dc:publisher>Shelf Press</dc:publisher><dc:date>2021-04-27</dc:date><dc:language>en</dc:language><dc:identifier>ISBN:9781953295248</dc:identifier></entry>"#;
    let mut batch = Batch::with_providers(None);
    batch.captured_http = Some(Box::new(move |url, _| {
        if url.path().ends_with("/missing1") {
            ureq::http::Response::builder()
                .status(404)
                .body(ureq::Body::builder().data(Vec::<u8>::new()))
                .unwrap()
        } else if url.path().ends_with("/valid2") {
            ureq::http::Response::new(ureq::Body::builder().data(detail.to_vec()))
        } else {
            ureq::http::Response::new(ureq::Body::builder().data(search.to_vec()))
        }
    }));
    let editions = batch.lookup("Google Books", "9781953295248", true).unwrap();
    assert_eq!(editions.len(), 1);
    assert_eq!(editions[0].title, "Night Harbor");

    // 2. Redirect from www.barnesandnoble.com -> barnesandnoble.com returning 403 pauses both hosts.
    let calls = Arc::new(Mutex::new(0usize));
    let c = calls.clone();
    let mut batch = Batch::with_providers(None);
    batch.captured_http = Some(Box::new(move |url, _| {
        *c.lock().unwrap() += 1;
        if url.domain() == Some("www.barnesandnoble.com") {
            ureq::http::Response::builder()
                .status(302)
                .header(
                    "Location",
                    "https://barnesandnoble.com/w/?ean=9780743273565",
                )
                .body(ureq::Body::builder().data(Vec::<u8>::new()))
                .unwrap()
        } else {
            ureq::http::Response::builder()
                .status(403)
                .body(ureq::Body::builder().data(Vec::<u8>::new()))
                .unwrap()
        }
    }));
    assert!(
        batch
            .lookup("Barnes & Noble", "9780743273565", true)
            .is_err()
    );
    let err = batch
        .lookup("Barnes & Noble", "9781736110591", true)
        .unwrap_err();
    assert!(err.contains("paused"), "{err}");
    assert_eq!(*calls.lock().unwrap(), 2);

    // 3. Redirect from www.barnesandnoble.com -> www.bn.com returning 403 pauses both hosts.
    let calls = Arc::new(Mutex::new(0usize));
    let c = calls.clone();
    let mut batch = Batch::with_providers(None);
    batch.captured_http = Some(Box::new(move |url, _| {
        *c.lock().unwrap() += 1;
        if url.domain() == Some("www.barnesandnoble.com") {
            ureq::http::Response::builder()
                .status(302)
                .header("Location", "https://www.bn.com/w/?ean=9780743273565")
                .body(ureq::Body::builder().data(Vec::<u8>::new()))
                .unwrap()
        } else {
            ureq::http::Response::builder()
                .status(403)
                .body(ureq::Body::builder().data(Vec::<u8>::new()))
                .unwrap()
        }
    }));
    assert!(
        batch
            .lookup("Barnes & Noble", "9780743273565", true)
            .is_err()
    );
    let err = batch
        .lookup("Barnes & Noble", "9781736110591", true)
        .unwrap_err();
    assert!(err.contains("paused"), "{err}");
    assert_eq!(*calls.lock().unwrap(), 2);

    // 4. Redirect from books.google.com -> www.google.com returning 429 pauses both hosts.
    let calls = Arc::new(Mutex::new(0usize));
    let c = calls.clone();
    let mut batch = Batch::with_providers(None);
    batch.captured_http = Some(Box::new(move |url, _| {
        *c.lock().unwrap() += 1;
        if url.domain() == Some("books.google.com") {
            ureq::http::Response::builder()
                .status(302)
                .header("Location", "https://www.google.com/books/feeds/volumes")
                .body(ureq::Body::builder().data(Vec::<u8>::new()))
                .unwrap()
        } else {
            ureq::http::Response::builder()
                .status(429)
                .body(ureq::Body::builder().data(Vec::<u8>::new()))
                .unwrap()
        }
    }));
    assert!(batch.lookup("Google Books", "9780743273565", true).is_err());
    let err = batch
        .lookup("Google Books", "9781736110591", true)
        .unwrap_err();
    assert!(err.contains("paused"), "{err}");
    assert_eq!(*calls.lock().unwrap(), 2);
}

#[test]
fn kindle_cdn_redirected_429_pauses_origin_cdn_and_skips_pacing() {
    // 1. Canonical Kindle cover redirect ec2.images-amazon.com -> m.media-amazon.com (429)
    // pauses ec2.images-amazon.com so later cover downloads skip pace_search and HTTP.
    let (_dir, providers, waits) = test_providers();
    let calls = Arc::new(Mutex::new(0usize));
    let c = calls.clone();
    let mut batch = Batch::with_providers(Some(providers));
    batch.captured_http = Some(Box::new(move |url, _| {
        *c.lock().unwrap() += 1;
        if url.domain() == Some(crate::kindle_covers::CDN) {
            ureq::http::Response::builder()
                .status(302)
                .header(
                    "Location",
                    "https://m.media-amazon.com/images/I/51cover.jpg",
                )
                .body(ureq::Body::builder().data(Vec::<u8>::new()))
                .unwrap()
        } else {
            ureq::http::Response::builder()
                .status(429)
                .body(ureq::Body::builder().data(Vec::<u8>::new()))
                .unwrap()
        }
    }));
    let first = crate::kindle_covers::image_url("B000000051");
    let second = crate::kindle_covers::image_url("B000000052");
    assert!(batch.download(&first, 12_000_000).is_err());
    let err = batch.download(&second, 12_000_000).unwrap_err();
    assert!(err.contains("paused"), "{err}");
    assert_eq!(*calls.lock().unwrap(), 2);
    assert!(waits.lock().unwrap().is_empty());

    // 2. Non-canonical Amazon CDN redirect images-na.ssl-images-amazon.com -> m.media-amazon.com (429)
    // pauses both CDN hosts.
    let calls = Arc::new(Mutex::new(0usize));
    let c = calls.clone();
    let mut batch = Batch::with_providers(None);
    batch.captured_http = Some(Box::new(move |url, _| {
        *c.lock().unwrap() += 1;
        if url.domain() == Some("images-na.ssl-images-amazon.com") {
            ureq::http::Response::builder()
                .status(302)
                .header(
                    "Location",
                    "https://m.media-amazon.com/images/I/51cover.jpg",
                )
                .body(ureq::Body::builder().data(Vec::<u8>::new()))
                .unwrap()
        } else {
            ureq::http::Response::builder()
                .status(429)
                .body(ureq::Body::builder().data(Vec::<u8>::new()))
                .unwrap()
        }
    }));
    assert!(
        batch
            .download(
                "https://images-na.ssl-images-amazon.com/images/I/first.jpg",
                12_000_000,
            )
            .is_err()
    );
    let err = batch
        .download(
            "https://images-na.ssl-images-amazon.com/images/I/second.jpg",
            12_000_000,
        )
        .unwrap_err();
    assert!(err.contains("paused"), "{err}");
    assert_eq!(*calls.lock().unwrap(), 2);
}
