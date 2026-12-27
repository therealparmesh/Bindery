// Matrix of real request builders, response parsers, source selection and persistent transport limits.
use super::http::{Reply, Wire};
use super::*;
use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, UNIX_EPOCH},
};
use tempfile::TempDir;
use url::Url;

type Calls = Arc<Mutex<Vec<Url>>>;
struct Fake {
    responses: Mutex<VecDeque<Reply>>,
    calls: Calls,
}
impl Wire for Fake {
    fn form(&self, url: &Url, body: &str) -> Result<Reply, String> {
        assert!(body.contains("skus=SKU123"));
        self.get(url)
    }
    fn get(&self, url: &Url) -> Result<Reply, String> {
        self.calls.lock().unwrap().push(url.clone());
        Ok(self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| panic!("unrecorded request {url}")))
    }
}
fn response(status: u16, data: &[u8], retry: Option<&str>) -> Reply {
    Reply {
        status,
        retry_after: retry.map(str::to_owned),
        location: None,
        bytes: data.to_vec(),
    }
}
fn ok(data: &[u8]) -> Reply {
    response(200, data, None)
}
fn fixture(path: &str) -> Vec<u8> {
    fs::read(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(path),
    )
    .unwrap()
}
struct Run {
    api: Providers,
    calls: Calls,
    clock: Arc<AtomicU64>,
    waits: Arc<Mutex<Vec<Duration>>>,
    _dir: TempDir,
}
fn run(replies: Vec<Reply>) -> Run {
    let dir = tempfile::tempdir().unwrap();
    let calls = Calls::default();
    let clock = Arc::new(AtomicU64::new(1000));
    let waits = Arc::new(Mutex::new(Vec::new()));
    let api = Providers {
        wire: Arc::new(Fake {
            responses: Mutex::new(replies.into()),
            calls: calls.clone(),
        }),
        cache: dir.path().join("cache"),
        config: dir.path().join("config"),
        now: {
            let c = clock.clone();
            Arc::new(move || UNIX_EPOCH + Duration::from_secs(c.load(Ordering::Relaxed)))
        },
        sleep: {
            let w = waits.clone();
            Arc::new(move |d| w.lock().unwrap().push(d))
        },
    };
    Run {
        api,
        calls,
        clock,
        waits,
        _dir: dir,
    }
}
#[test]
fn provider_recreates_its_database_after_cache_cleanup() {
    let r = run(vec![]);
    r.api.pace_search("google").unwrap();
    fs::remove_dir_all(&r.api.cache).unwrap();
    r.api.pace_search("google").unwrap();
}

fn query(source: &str, ids: &[(&str, &str)]) -> Lookup {
    Lookup {
        title: "Night Harbor".into(),
        authors: "A. Reader".into(),
        identifiers: ids
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        sources: vec![source.into()],
    }
}
#[test]
fn google_identification_and_cover_workers() {
    let cover = png_bytes(120, 180);
    let r = run(vec![
        ok(&fixture("google.xml")),
        ok(&fixture("google.xml")),
        ok(&cover),
    ]);
    let m = r
        .api
        .lookup(&query("Google", &[("isbn", "9780743273565")]))
        .unwrap();
    assert_eq!(m.values["title"], "Night Harbor");
    assert_eq!(m.values["authors"], "A. Reader");
    assert_eq!(m.values["tags"], "Ships, Fiction");
    assert_eq!(m.identifiers["google"], "harbor123");
    assert_eq!(m.cover.as_deref(), Some(cover.as_slice()));
    let calls = r.calls.lock().unwrap();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0].domain(), Some("books.google.com"));
    assert_eq!(
        calls[0].query_pairs().collect::<BTreeMap<_, _>>()["q"],
        "isbn:9780743273565"
    );
    assert_eq!(
        calls[1].as_str(),
        "https://www.google.com/books/feeds/volumes/harbor123"
    );
    assert_eq!(
        calls[2].as_str(),
        "https://books.google.com/books?id=harbor123&printsec=frontcover&img=1&zoom=0"
    );
}
#[test]
fn direct_google_id_and_terminal_status() {
    let cover = png_bytes(80, 120);
    for status in [200, 403, 429, 503] {
        let mut replies = vec![response(status, &fixture("google.xml"), None)];
        if status == 200 {
            replies.push(ok(&cover));
        }
        let r = run(replies);
        let result = r.api.lookup(&query("Google", &[("google", "harbor123")]));
        assert_eq!(result.is_ok(), status == 200);
        assert_eq!(
            r.calls.lock().unwrap().len(),
            if status == 200 { 2 } else { 1 }
        );
        assert!(r.waits.lock().unwrap().is_empty());
    }
}
#[test]
fn amazon_regions_and_mobi_id() {
    let prefs = serde_json::json!({"domain":"uk","use_mobi_asin":true});
    for (region, suffix) in [
        ("com", "com"),
        ("fr", "fr"),
        ("de", "de"),
        ("uk", "co.uk"),
        ("au", "com.au"),
        ("it", "it"),
        ("jp", "co.jp"),
        ("es", "es"),
        ("br", "com.br"),
        ("in", "in"),
        ("nl", "nl"),
        ("cn", "cn"),
        ("ca", "ca"),
        ("mx", "com.mx"),
        ("se", "se"),
    ] {
        let r = run(vec![response(429, b"", None)]);
        let q = query(
            "Amazon.com",
            &[
                (&format!("amazon_{region}"), "B012345678"),
                ("mobi-asin", "B000000001"),
            ],
        );
        assert!(r.api.lookup(&q).is_err());
        assert_eq!(
            r.calls
                .lock()
                .unwrap()
                .iter()
                .map(Url::as_str)
                .collect::<Vec<_>>(),
            [format!("https://www.amazon.{suffix}/dp/B012345678")]
        );
        assert_eq!(
            Providers::amazon_id(&q, &prefs),
            (region.into(), Some("B012345678".into()))
        );
    }
    let q = query("Amazon.com", &[("mobi-asin", "B012345678")]);
    assert!(Providers::amazon_id(&q, &serde_json::json!({})).1.is_none());
    assert_eq!(
        Providers::amazon_id(&q, &prefs).1.as_deref(),
        Some("B012345678")
    );
}
#[test]
fn amazon_metadata_and_covers() {
    let cover = png_bytes(100, 150);
    let r = run(vec![ok(&fixture("amazon.html")), ok(&cover)]);
    let m = r
        .api
        .lookup(&query("Amazon.com", &[("asin", "B012345678")]))
        .unwrap();
    assert_eq!(m.values["authors"], "A. Reader");
    assert_eq!(m.identifiers["amazon"], "B012345678");
    assert_eq!(m.cover.as_deref(), Some(cover.as_slice()));
    assert_eq!(
        r.calls
            .lock()
            .unwrap()
            .iter()
            .map(|u| u.as_str())
            .collect::<Vec<_>>(),
        [
            "https://www.amazon.com/dp/B012345678",
            "https://images.example/cover.jpg"
        ]
    );
    assert_eq!(*r.waits.lock().unwrap(), [Duration::from_secs(1)]);
}
#[test]
fn amazon_unmatched_id_uses_two_searches_but_captcha_stops() {
    let r = run(vec![ok(b"<html/>"), ok(b"<html/>"), ok(b"<html/>")]);
    assert!(
        r.api
            .lookup(&query("Amazon.com", &[("asin", "B012345678")]))
            .is_err()
    );
    let calls = r.calls.lock().unwrap();
    assert_eq!(calls.len(), 3);
    assert!(calls[1].as_str().contains("B012345678"));
    assert!(calls[2].as_str().contains("Harbor"));
    let r = run(vec![ok(b"<div id='challenge-container'></div>")]);
    assert!(
        r.api
            .lookup(&query("Amazon.com", &[("asin", "B012345678")]))
            .unwrap_err()
            .contains("verification")
    );
    assert_eq!(r.calls.lock().unwrap().len(), 1);
}
#[test]
fn verification_page_is_an_error() {
    let err = crate::listings::parse_page(b"<form id='captcha-form'></form>", "Amazon")
        .unwrap_err()
        .to_string();
    assert!(err.contains("verification"));
}
#[test]
fn origin_cooldown_resumes_at_expiry() {
    let url = Url::parse("https://www.barnesandnoble.com/w/night-harbor/10001").unwrap();
    let other = Url::parse("https://www.barnesandnoble.com/w/other/10002").unwrap();
    let r = run(vec![response(429, b"", Some("17")), ok(b"ok")]);
    assert!(r.api.get(url.clone()).is_err());
    r.clock.store(1016, Ordering::Relaxed);
    assert!(
        r.api
            .get(other)
            .unwrap_err()
            .to_string()
            .contains("cooldown")
    );
    assert_eq!(r.calls.lock().unwrap().len(), 1);
    r.clock.store(1017, Ordering::Relaxed);
    assert_eq!(r.api.get(url).unwrap(), b"ok");
}
#[test]
fn retry_after_date_and_redirect_scope() {
    let mut redirect = response(302, b"", None);
    redirect.location = Some("https://images.example/book".into());
    let r = run(vec![
        redirect,
        response(503, b"", Some("Thu, 01 Jan 1970 00:17:40 GMT")),
        ok(b"other"),
        ok(b"port"),
    ]);
    assert!(
        r.api
            .get(Url::parse("https://www.example.com/start").unwrap())
            .is_err()
    );
    r.clock.store(1040, Ordering::Relaxed);
    let mut other = run(vec![]);
    other.api.cache = r.api.cache.clone();
    other.api.now = r.api.now.clone();
    let error = other
        .api
        .get(Url::parse("https://images.example:443/other").unwrap())
        .unwrap_err();
    assert!(error.to_string().contains("20 seconds"));
    assert!(other.calls.lock().unwrap().is_empty());
    assert_eq!(
        r.api
            .get(Url::parse("http://images.example/ok").unwrap())
            .unwrap(),
        b"other"
    );
    assert!(
        r.api
            .get(Url::parse("https://images.example:8443/ok").unwrap())
            .is_err()
    );
    assert_eq!(
        r.api
            .get(Url::parse("https://other.example/ok").unwrap())
            .unwrap(),
        b"port"
    );
}
#[test]
fn google_images_size_limit_and_candidates() {
    let page = br#"<div data-tbnid="i"></div><div data-tbnid="j"></div><script>AF_initDataCallback({data:[1,[0,"i",["https://example.com/thumb",100,100],["https://example.com/not-a-tuple",1],["https://example.com/image",600,400],null,0,"rgb(1,2,3)"]],[1,[0,"j",["https://example.com/thumb2",100,100],["https://example.com/image2",800,1000]]]});</script>"#;
    let one = png_bytes(10, 15);
    let r = run(vec![ok(page), ok(&one)]);
    let q = query("Google Images", &[]);
    assert_eq!(r.api.image_cover(&q).unwrap(), Some(one));
    let calls = r.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    let params = calls[0].query_pairs().collect::<BTreeMap<_, _>>();
    assert_eq!(params["imgsz"], "svga");
    assert_eq!(params["as_q"], "Night Harbor A. Reader");
    assert_eq!(calls[1].as_str(), "https://example.com/image");
}
#[test]
fn google_images_skips_failed_empty_or_non_image_first_urls_for_best_cover() {
    let page = br#"<div data-tbnid="i"></div><div data-tbnid="j"></div><div data-tbnid="k"></div><div data-tbnid="l"></div><script>[1,[0,"i",["https://example.com/thumb",100,100],["https://example.com/missing",600,400]]];[1,[0,"j",["https://example.com/thumb2",100,100],["https://example.com/empty",600,400]]];[1,[0,"k",["https://example.com/thumb3",100,100],["https://example.com/html",600,400]]];[1,[0,"l",["https://example.com/thumb4",100,100],["https://example.com/valid",600,400]]]</script>"#;
    let good = png_bytes(120, 180);
    let r = run(vec![
        ok(page),
        response(404, b"", None),
        ok(b""),
        ok(b"<html><body>hotlink blocked</body></html>"),
        ok(&good),
    ]);
    let q = query("Google Images", &[]);
    assert_eq!(r.api.image_cover(&q).unwrap(), Some(good));
}
#[test]
fn kindle_covers_unescapes_ampersands_in_first_author_query() {
    let r = run(vec![ok(b"<html><body></body></html>")]);
    let q = Lookup {
        title: "Night Harbor".into(),
        authors: "Barnes && Noble & Second Author".into(),
        sources: vec![crate::KINDLE_COVERS.into()],
        ..Default::default()
    };
    assert!(r.api.kindle_covers(&q).unwrap().editions.is_empty());
    let calls = r.calls.lock().unwrap();
    let params = calls[0].query_pairs().collect::<BTreeMap<_, _>>();
    assert_eq!(params["q"], "Night Harbor Barnes & Noble");
}
#[test]
fn thumbnail_variants_and_abort_on_refusal() {
    let cover = png_bytes(80, 120);
    let r = run(vec![
        ok(b"<html>not an image</html>"),
        ok(&cover),
        response(429, b"", Some("12")),
    ]);
    let isbn = "9780743273565".to_string();
    r.api
        .remember_cover(
            "Google",
            "harbor123",
            Some(&isbn),
            "https://images.example/cover?id=123",
        )
        .unwrap();
    let ids = BTreeMap::from([("isbn".to_string(), isbn)]);
    assert_eq!(r.api.cached_cover("Google", &ids).unwrap().unwrap(), cover);
    assert!(r.api.cached_cover("Google", &ids).is_err());
    assert!(r.api.cached_cover("Google", &ids).is_err());
    let calls = r.calls.lock().unwrap();
    assert_eq!(calls.len(), 3);
    assert!(calls[0].as_str().ends_with("zoom=0"));
    assert!(calls[1].as_str().ends_with("zoom=1"));
}
#[test]
fn feed_only_falls_back_after_an_empty_response() {
    let empty = b"<feed xmlns='http://www.w3.org/2005/Atom'/>";
    let search=b"<a href='/url?q=https%3A%2F%2Fbooks.google.com%2Fbooks%3Fid%3Dharbor123'>Night Harbor</a>";
    let cover = png_bytes(90, 140);
    let r = run(vec![
        ok(empty),
        ok(search),
        ok(&fixture("google.xml")),
        ok(&cover),
    ]);
    let m = r.api.lookup(&query("Google", &[])).unwrap();
    assert_eq!(m.values["title"], "Night Harbor");
    assert_eq!(m.cover.as_deref(), Some(cover.as_slice()));
    assert_eq!(r.calls.lock().unwrap().len(), 4);
    let r = run(vec![response(429, b"", None)]);
    assert!(r.api.lookup(&query("Google", &[])).is_err());
    assert_eq!(r.calls.lock().unwrap().len(), 1);
}
#[test]
fn pacing_reserves_a_slot_across_clients() {
    let r = run(vec![]);
    r.api.pace_search("google").unwrap();
    r.clock.store(1001, Ordering::Relaxed);
    let mut second = run(vec![]);
    second.api.cache = r.api.cache.clone();
    second.api.now = r.api.now.clone();
    second.api.pace_search("google").unwrap();
    second.api.pace_search("bing").unwrap();
    assert_eq!(*second.waits.lock().unwrap(), [Duration::from_secs(1)]);

    // A wall-clock correction must not put a metadata worker to sleep for hours.
    r.clock.store(1, Ordering::Relaxed);
    assert!(r.api.pace_search("google").is_err());
    assert!(r.waits.lock().unwrap().is_empty());
    r.clock.store(1004, Ordering::Relaxed);
    r.api.pace_search("google").unwrap();
    assert!(r.waits.lock().unwrap().is_empty());
}
#[test]
fn configured_workers_and_open_library() {
    let amazon_img = png_bytes(100, 150);
    let google_img = png_bytes(80, 120);
    let open_img = png_bytes(200, 300);
    let r = run(vec![
        ok(&fixture("google.xml")),
        ok(&fixture("amazon.html")),
        ok(&amazon_img),
        ok(&google_img),
        ok(&open_img),
        response(404, b"", None),
    ]);
    let mut q = query("Google", &[("google", "harbor123"), ("asin", "B012345678")]);
    q.sources.clear();
    let m = r.api.lookup(&q).unwrap();
    assert!(m.identifiers.contains_key("google") && m.identifiers.contains_key("amazon"));
    // Amazon.com and Open Library both have Calibre default priority 1; larger Open Library image wins.
    assert_eq!(m.cover.as_deref(), Some(open_img.as_slice()));
    assert_eq!(r.calls.lock().unwrap().len(), 6);
    let r = run(vec![
        ok(&fixture("google.xml")),
        ok(&google_img),
        ok(&open_img),
    ]);
    fs::create_dir_all(&r.api.config).unwrap();
    fs::write(
        r.api.config.join("customize.py.json"),
        br#"{"disabled_plugins":{"__class__":"set","__value__":["Amazon.com","Kindle hi-res covers"]}}"#,
    )
    .unwrap();
    let m = r.api.lookup(&q).unwrap();
    // Open Library (priority 1) beats Google (priority 2).
    assert_eq!(m.cover.as_deref(), Some(open_img.as_slice()));
    let calls = r.calls.lock().unwrap();
    assert_eq!(
        calls[1].as_str(),
        "https://books.google.com/books?id=harbor123&printsec=frontcover&img=1&zoom=0"
    );
    assert_eq!(
        calls[2].as_str(),
        "https://covers.openlibrary.org/b/isbn/9780743273565-L.jpg?default=false"
    );
}
#[test]
fn metadata_without_cover_skips_cover_workers() {
    let r = run(vec![ok(&fixture("amazon.html"))]);
    let m = r
        .api
        .lookup_with_cover(&query("Amazon.com", &[("asin", "B012345678")]), false)
        .unwrap();
    assert!(m.cover.is_none());
    assert_eq!(r.calls.lock().unwrap().len(), 1);
}

#[test]
fn shared_database_across_processes() {
    const KEY: &str = "CALIBRE_PROVIDER_ORIGIN_TEST_DB";
    let r = run(vec![response(503, b"", Some("60"))]);
    let u = Url::parse("https://store.example/book").unwrap();
    if let Some(cache) = std::env::var_os(KEY) {
        let mut r = run(vec![]);
        r.api.cache = cache.into();
        assert!(r.api.get(u).unwrap_err().to_string().contains("cooldown"));
        assert!(r.calls.lock().unwrap().is_empty());
        return;
    }
    assert!(r.api.get(u).is_err());
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "contracts::shared_database_across_processes"])
        .env(KEY, &r.api.cache)
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stdout)
    );
}

#[test]
fn recognized_verification_redirect_never_loads_another_page() {
    let mut r = response(302, b"", None);
    r.location = Some("https://www.google.com/sorry/index".into());
    let run = run(vec![r]);
    assert!(
        run.api
            .get(Url::parse("https://www.google.com/search?tbm=bks&q=Night").unwrap())
            .unwrap_err()
            .to_string()
            .contains("verification")
    );
    assert_eq!(run.calls.lock().unwrap().len(), 1);
}

#[test]
fn edelweiss_sku_uses_the_enabled_catalogue_record_and_cover() {
    let html=br#"<section><div><div id="priority-SKU123" data-priority="1"></div></div><span id="title_SKU123">Found by SKU</span><span class="headerPublisher">Publisher A</span><span class="pev_shipDate">On Sale: 05/14/2024</span><span class="pev_sku">9780743273565</span><span class="pev_contributor" title="Jane Smith"></span><div class="bgdColorCommunity" style="width: 40px; max-width: 50px"></div><img src="https://images.example/9780743273565.jpg?small"></section>"#;
    let cover = png_bytes(110, 160);
    let r = run(vec![
        ok(html),
        ok(br#"<div id="desc_summarySKU123-content">Description.</div>"#),
        ok(&cover),
    ]);
    std::fs::create_dir_all(&r.api.config).unwrap();
    std::fs::write(
        r.api.config.join("customize.py.json"),
        br#"{"enabled_plugins":["Edelweiss"]}"#,
    )
    .unwrap();
    let mut q = Lookup {
        sources: vec!["Edelweiss".into()],
        ..Default::default()
    };
    q.title = "Unknown title".into();
    assert!(r.api.lookup(&q).is_err());
    assert!(r.calls.lock().unwrap().is_empty());
    q.identifiers.insert("edelweiss".into(), "SKU123".into());
    let m = r.api.lookup(&q).unwrap();
    assert_eq!(m.values["title"], "Found by SKU");
    assert_eq!(m.values["comments"], "Description.");
    assert_eq!(m.values["pubdate"], "2024-05-14");
    assert_eq!(m.values["rating"], "1");
    assert_eq!(m.identifiers["isbn"], "9780743273565");
    assert_eq!(m.cover.as_deref(), Some(cover.as_slice()));
    let calls = r.calls.lock().unwrap();
    assert_eq!(calls.len(), 3);
    assert_eq!(
        calls[2].as_str(),
        "https://images.example/9780743273565.jpg"
    );
}

#[test]
fn edelweiss_extracts_calibre_order_comment_ids_and_ignores_relative_placeholder_covers() {
    let html = br#"<section><div><div id="priority-SKU123" data-priority="1"></div></div><span id="title_SKU123">Placeholder Cover Book</span><span class="headerPublisher">Publisher A</span><span class="pev_shipDate">05/14/2024</span><span class="pev_sku">9780743273565</span><span class="pev_contributor" title="Jane Smith"></span><img src=" /images/no-cover.png?v=1 "></section>"#;
    let detail = br#"
        <div id="desc_SKU123summary-content">Wrong swapped order.</div>
        <div id="desc_summarySKU123-content">Summary text.</div>
        <div id="desc_contributorbioSKU123-content">Author bio.</div>
        <div id="desc_quotes_reviewsSKU123-content">Praise quote.</div>
    "#;
    let r = run(vec![ok(html), ok(detail)]);
    std::fs::create_dir_all(&r.api.config).unwrap();
    std::fs::write(
        r.api.config.join("customize.py.json"),
        br#"{"enabled_plugins":["Edelweiss"],"disabled_plugins":["Amazon.com","Google","Open Library","Kindle hi-res covers"]}"#,
    )
    .unwrap();
    let q = Lookup {
        sources: vec!["Edelweiss".into()],
        identifiers: BTreeMap::from([("edelweiss".into(), "SKU123".into())]),
        ..Default::default()
    };
    let m = r.api.lookup(&q).unwrap();
    assert_eq!(
        m.values["comments"],
        "Summary text.\nAuthor bio.\nPraise quote."
    );
    assert!(m.cover.is_none());
    assert_eq!(
        r.api.cached_cover("Edelweiss", &m.identifiers).unwrap(),
        None
    );
    // Only the two Edelweiss metadata requests ran; no placeholder cover fetch occurred.
    assert_eq!(r.calls.lock().unwrap().len(), 2);
}

#[test]
fn lookup_honors_legacy_customize_py_disabled_and_enabled_plugins() {
    let html = br#"<section><div><div id="priority-SKU123" data-priority="1"></div></div><span id="title_SKU123">Legacy Config Book</span><span class="headerPublisher">Publisher A</span><span class="pev_shipDate">05/14/2024</span><span class="pev_sku">9780743273565</span><span class="pev_contributor" title="Jane Smith"></span><div class="bgdColorCommunity" style="width: 40px; max-width: 50px"></div></section>"#;
    let r = run(vec![
        ok(html),
        ok(br#"<div id="desc_summarySKU123-content">Description.</div>"#),
    ]);
    std::fs::create_dir_all(&r.api.config).unwrap();
    std::fs::write(
        r.api.config.join("customize.py"),
        "\u{feff}# legacy calibre config\n\
         disabled_plugins = set([u'Google', u'Amazon.com'])\n\
         enabled_plugins = set([u'Edelweiss'])\n",
    )
    .unwrap();
    let q = Lookup {
        title: "Legacy Config Book".into(),
        identifiers: BTreeMap::from([
            ("google".into(), "harbor123".into()),
            ("edelweiss".into(), "SKU123".into()),
        ]),
        ..Default::default()
    };
    let m = r.api.lookup_with_cover(&q, false).unwrap();
    assert_eq!(m.values["title"], "Legacy Config Book");
    assert_eq!(m.values["rating"], "1");
    // Only Edelweiss was queried; Google was skipped because customize.py disabled it.
    let calls = r.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert!(
        calls
            .iter()
            .all(|u| u.domain() == Some("www.edelweiss.plus"))
    );
}

#[test]
fn edelweiss_sku_parses_rfc3339_ship_dates_with_and_without_label() {
    for raw_date in ["2024-05-14T00:00:00Z", "On Sale: 2024-05-14T00:00:00Z"] {
        let html = format!(
            r#"<section><div><div id="priority-SKU123" data-priority="1"></div></div><span id="title_SKU123">Found by SKU</span><span class="headerPublisher">Publisher A</span><span class="pev_shipDate">{raw_date}</span><span class="pev_sku">9780743273565</span><span class="pev_contributor" title="Jane Smith"></span></section>"#
        );
        let r = run(vec![
            ok(html.as_bytes()),
            ok(br#"<div id="desc_summarySKU123-content">Description.</div>"#),
        ]);
        std::fs::create_dir_all(&r.api.config).unwrap();
        std::fs::write(
            r.api.config.join("customize.py.json"),
            br#"{"enabled_plugins":["Edelweiss"]}"#,
        )
        .unwrap();
        let mut q = Lookup {
            sources: vec!["Edelweiss".into()],
            ..Default::default()
        };
        q.identifiers.insert("edelweiss".into(), "SKU123".into());
        let m = r.api.lookup_with_cover(&q, false).unwrap();
        assert_eq!(m.values["pubdate"], "2024-05-14", "failed for {raw_date}");
    }
}

#[test]
fn nook_product_reads_only_requested_edition_and_optional_cover() {
    let link = "https://www.barnesandnoble.com/w/night-harbor/10001?ean=9780743273565";
    let doc = format!(
        r#"<div class='product__contributor'><a href='/authors/iris'>Iris Park</a></div><script type='application/ld+json'>{{"@graph":[{{"publisher":"Shelf Press","datePublished":"2020-01-02","hasVariant":[{{"bookFormat":"https://schema.org/Hardcover","name":"Print"}},{{"url":"{link}","sku":"9780743273565","bookFormat":"https://schema.org/EBook","name":"Night Harbor","image":"https://cdn.shopify.com/cover.jpg","offers":{{"price":"4.99","priceCurrency":"USD"}}}}]}}]}}</script>"#
    );
    let query = Lookup {
        identifiers: [("nook".into(), link.into())].into(),
        ..Default::default()
    };
    let cover = png_bytes(60, 90);
    let r = run(vec![ok(doc.as_bytes()), ok(&cover)]);
    let m = r.api.lookup(&query).unwrap();
    assert_eq!(m.values["publisher"], "Shelf Press");
    assert_eq!(m.values["authors"], "Iris Park");
    assert_eq!(m.identifiers["isbn"], "9780743273565");
    assert_eq!(m.cover.as_deref(), Some(cover.as_slice()));
    assert_eq!(r.calls.lock().unwrap().len(), 2);
    let alternate = doc.replace(
        r#""https://cdn.shopify.com/cover.jpg""#,
        r#"["https://example.org/wrong.jpg","https://other.shopify.com/wrong.jpg",{"contentUrl":"//cdn.shopify.com/cover.jpg"}]"#,
    );
    let alt = run(vec![ok(alternate.as_bytes()), ok(&cover)]);
    assert_eq!(
        alt.api.lookup(&query).unwrap().cover.as_deref(),
        Some(cover.as_slice())
    );
    assert_eq!(
        alt.calls.lock().unwrap()[1].as_str(),
        "https://cdn.shopify.com/cover.jpg"
    );
    let r = run(vec![ok(doc.as_bytes())]);
    let m = r.api.lookup_with_cover(&query, false).unwrap();
    assert!(m.cover.is_none());
    let r = run(vec![]);
    let bad = Lookup {
        identifiers: [("nook".into(), "https://example.com/w/x/1".into())].into(),
        ..Default::default()
    };
    assert!(r.api.lookup(&bad).is_err());
    assert!(r.calls.lock().unwrap().is_empty());
}

#[test]
fn kindle_cover_recordings() {
    use std::collections::HashMap;
    struct HttpSnapshot {
        root: PathBuf,
        replies: HashMap<String, serde_json::Value>,
        calls: Calls,
    }
    impl Wire for HttpSnapshot {
        fn get(&self, url: &Url) -> Result<Reply, String> {
            self.calls.lock().unwrap().push(url.clone());
            let data = self
                .replies
                .get(url.as_str())
                .unwrap_or_else(|| panic!("Unrecorded URL {url}"));
            let bytes = if let Some(f) = data["file"].as_str() {
                fs::read(self.root.join(f)).unwrap()
            } else {
                data["html"].as_str().unwrap().as_bytes().to_vec()
            };
            Ok(ok(&bytes))
        }
        fn form(&self, _: &Url, _: &str) -> Result<Reply, String> {
            panic!("Unexpected form")
        }
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/kindle");
    let cases: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("cases.json")).unwrap()).unwrap();
    for (key, case) in cases.as_object().unwrap() {
        let mut r = run(vec![]);
        r.api.wire = Arc::new(HttpSnapshot {
            root: root.clone(),
            replies: serde_json::from_value(case["http"].clone()).unwrap(),
            calls: r.calls.clone(),
        });
        let q = Lookup {
            title: case["title"].as_str().unwrap().into(),
            authors: case["authors"].as_str().unwrap().into(),
            identifiers: serde_json::from_value(case["identifiers"].clone()).unwrap(),
            sources: vec![crate::KINDLE_COVERS.into()],
        };
        let result = r.api.kindle_covers(&q).unwrap();
        assert!(result.notices.is_empty(), "{key}: {:?}", result.notices);
        let mut images: Vec<_> = result
            .editions
            .iter()
            .map(|v| format!("{:x}", md5::compute(&v.image)))
            .collect();
        images.sort();
        let mut requests: Vec<_> = r.calls.lock().unwrap().iter().map(Url::to_string).collect();
        requests.sort();
        let output = serde_json::json!({"images":images,"requests":requests});
        let golden = fs::read(root.join("recordings").join(format!("{key}.stdout"))).unwrap();
        assert_eq!(
            output,
            serde_json::from_slice::<serde_json::Value>(&golden).unwrap(),
            "{key}"
        );
    }
}

fn kindle_png(rank: usize) -> Vec<u8> {
    fs::read(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("tests/kindle/cover-{rank}.png")),
    )
    .unwrap()
}

#[test]
fn kindle_selection_cache_and_explicit_limit() {
    let q = query(
        crate::KINDLE_COVERS,
        &[("amazon_uk", "B000000001"), ("mobi-asin", "B000000002")],
    );
    let r = run(vec![ok(&kindle_png(1)), ok(&kindle_png(2))]);
    let book = r.api.lookup(&q).unwrap();
    assert_eq!(book.cover.unwrap(), kindle_png(2));
    assert_eq!(
        book.kindle_editions
            .iter()
            .map(|k| k.asin.as_str())
            .collect::<Vec<_>>(),
        ["B000000002", "B000000001"]
    );
    let mut repair = crate::repair::Batch::with_providers(Some(r.api.clone()));
    let url = crate::kindle_covers::image_url("B000000002");
    assert_eq!(repair.download(&url, 12_000_000).unwrap(), kindle_png(2));
    assert!(repair.download(&url, 1).is_err());
    assert!(crate::kindle_covers::image_asin(&format!("{url}?other")).is_none());
    let fresh = r.api.clone();
    assert_eq!(fresh.kindle_covers(&q).unwrap().editions.len(), 2);
    assert_eq!(r.calls.lock().unwrap().len(), 2);
    assert_eq!(*r.waits.lock().unwrap(), [Duration::from_secs(2)]);
    fs::create_dir_all(r.api.config.join("metadata_sources")).unwrap();
    fs::write(
        r.api
            .config
            .join("metadata_sources/Kindle hi-res covers.json"),
        br#"{"max_covers":1}"#,
    )
    .unwrap();
    assert_eq!(
        fresh.kindle_covers(&q).unwrap().editions[0].asin,
        "B000000001"
    );
    assert_eq!(r.calls.lock().unwrap().len(), 2);
}

#[test]
fn kindle_refusals_and_private_redirects_stop() {
    let q = query(
        crate::KINDLE_COVERS,
        &[("asin", "B000000001"), ("mobi-asin", "B000000002")],
    );
    let r = run(vec![response(429, b"", Some("15"))]);
    for _ in 0..2 {
        assert!(r.api.kindle_covers(&q).unwrap().notices[0].contains("429"));
    }
    assert_eq!(r.calls.lock().unwrap().len(), 1);
    let q = query(crate::KINDLE_COVERS, &[("goodreads", "113")]);
    let r = run(vec![response(403, b"", None)]);
    assert!(r.api.kindle_covers(&q).unwrap_err().contains("403"));
    assert_eq!(r.calls.lock().unwrap().len(), 1);
    let r = run(vec![Reply {
        status: 302,
        location: Some("https://example.com/private".into()),
        retry_after: None,
        bytes: vec![],
    }]);
    assert!(
        r.api
            .kindle_covers(&q)
            .unwrap_err()
            .contains("redirected outside")
    );
    assert_eq!(r.calls.lock().unwrap().len(), 1);
}

#[test]
fn kindle_cover_priority_respects_configured_sources() {
    for priority in [0, 5] {
        let r = run(vec![
            ok(&fixture("amazon.html")),
            ok(&kindle_png(1)),
            ok(&kindle_png(2)),
        ]);
        fs::create_dir_all(r.api.config.join("metadata_sources")).unwrap();
        fs::write(r.api.config.join("metadata_sources/global.json"),serde_json::to_vec(&serde_json::json!({"cover_priorities":{"Amazon.com":1,crate::KINDLE_COVERS:priority}})).unwrap()).unwrap();
        let mut q = query("Amazon.com", &[("asin", "B012345678")]);
        q.sources.push(crate::KINDLE_COVERS.into());
        let m = r.api.lookup(&q).unwrap();
        assert_eq!(
            m.cover.unwrap(),
            kindle_png(if priority == 0 { 2 } else { 1 })
        );
    }
}

#[test]
fn kindle_perfect_goodreads_match_reuses_redirected_detail() {
    let q = query(crate::KINDLE_COVERS, &[("isbn", "9780743273565")]);
    let r = run(vec![
        Reply {
            status: 302,
            location: Some("/book/show/200".into()),
            retry_after: None,
            bytes: vec![],
        },
        ok(br#"<a href="/work/editions/99">All editions</a>"#),
        ok(br#"<div class="dataValue">B000000001</div>"#),
        ok(&kindle_png(1)),
    ]);
    assert_eq!(r.api.kindle_covers(&q).unwrap().editions.len(), 1);
    assert_eq!(r.calls.lock().unwrap().len(), 4);
    r.api.kindle_covers(&q).unwrap();
    assert_eq!(r.calls.lock().unwrap().len(), 4);
}

#[test]
fn multiple_google_editions_are_ranked_before_amazon_is_merged() {
    let correct = String::from_utf8(fixture("google.xml")).unwrap();
    let unrelated = correct
        .replace("harbor123", "island456")
        .replace("Night Harbor", "Other Book")
        .replace("9780743273565", "9780062315007");
    let entry = |s: &str| {
        s.split("<entry>")
            .nth(1)
            .unwrap()
            .split("</entry>")
            .next()
            .unwrap()
            .to_string()
    };
    let feed = format!(
        "<feed xmlns='http://www.w3.org/2005/Atom' xmlns:dc='http://purl.org/dc/terms'><entry>{}</entry><entry>{}</entry></feed>",
        entry(&unrelated),
        entry(&correct)
    );
    let r = run(vec![
        ok(feed.as_bytes()),
        ok(unrelated.as_bytes()),
        ok(correct.as_bytes()),
        ok(&fixture("amazon.html")),
    ]);
    let mut q = query("Google", &[("asin", "B012345678")]);
    q.title = "Night Harbor".into();
    q.sources.push("Amazon.com".into());
    let m = r.api.lookup_with_cover(&q, false).unwrap();
    assert_eq!(m.identifiers["google"], "harbor123");
    assert_eq!(m.identifiers["amazon"], "B012345678");
    assert_eq!(m.identifiers["isbn"], "9780743273565");
    assert_eq!(r.calls.lock().unwrap().len(), 4);
}

#[test]
fn rejected_editions_cannot_supply_the_selected_cover() {
    let amazon = String::from_utf8(fixture("amazon.html"))
        .unwrap()
        .replace("Night Harbor", "Other Book");
    let google_cover = png_bytes(100, 150);
    let r = run(vec![
        ok(&fixture("google.xml")),
        ok(amazon.as_bytes()),
        ok(&google_cover),
    ]);
    let mut q = query("Google", &[("google", "harbor123"), ("asin", "B012345678")]);
    q.sources.push("Amazon.com".into());
    let m = r.api.lookup(&q).unwrap();
    assert_eq!(m.identifiers["google"], "harbor123");
    assert!(!m.identifiers.contains_key("amazon"));
    assert_eq!(m.cover.as_deref(), Some(google_cover.as_slice()));
    let calls = r.calls.lock().unwrap();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[2].domain(), Some("books.google.com"));
    assert!(
        !calls
            .iter()
            .any(|u| u.as_str() == "https://images.example/cover.jpg")
    );
}

#[test]
fn desktop_waits_to_download_a_cover_until_the_edition_is_chosen() {
    let ashore = String::from_utf8(fixture("amazon.html"))
        .unwrap()
        .replace("Night Harbor", "Ashore");
    let amazon_cover = png_bytes(140, 200);
    let r = run(vec![
        ok(&fixture("google.xml")),
        ok(ashore.as_bytes()),
        ok(&amazon_cover),
    ]);
    let mut q = query("Google", &[("google", "harbor123"), ("asin", "B012345678")]);
    q.sources.push("Amazon.com".into());
    let candidates = r.api.desktop_editions(&q).unwrap();
    assert_eq!(candidates.len(), 2);
    assert!(candidates.iter().all(|m| m.cover.is_none()));
    assert_eq!(r.calls.lock().unwrap().len(), 2);
    let chosen = candidates
        .into_iter()
        .find(|m| m.values["title"] == "Ashore")
        .unwrap();
    let result = r.api.finish_edition(&q, chosen, true).unwrap();
    assert_eq!(result.cover.as_deref(), Some(amazon_cover.as_slice()));
    assert!(!result.identifiers.contains_key("google"));
    assert_eq!(r.calls.lock().unwrap().len(), 3);
}

#[test]
fn google_cached_cover_falls_back_to_zoom_1_after_zoom_0_404() {
    let cover = png_bytes(100, 150);
    let r = run(vec![response(404, b"", None), ok(&cover)]);
    let isbn = "9780743273565".to_string();
    r.api
        .remember_cover(
            "Google",
            "harbor123",
            Some(&isbn),
            "https://books.google.com/books?id=harbor123&printsec=frontcover&img=1",
        )
        .unwrap();
    let ids = BTreeMap::from([("google".to_string(), "harbor123".to_string())]);
    assert_eq!(
        r.api.cached_cover("Google", &ids).unwrap().as_deref(),
        Some(cover.as_slice())
    );
    let calls = r.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert!(calls[0].as_str().ends_with("zoom=0"));
    assert!(calls[1].as_str().ends_with("zoom=1"));

    // All zoom attempts failing with 404 returns Err.
    let r = run(vec![response(404, b"", None), response(404, b"", None)]);
    r.api
        .remember_cover(
            "Google",
            "harbor123",
            Some(&isbn),
            "https://books.google.com/books?id=harbor123&printsec=frontcover&img=1",
        )
        .unwrap();
    assert!(r.api.cached_cover("Google", &ids).is_err());
    assert_eq!(r.calls.lock().unwrap().len(), 2);
}

#[test]
fn cover_only_downloads_work_without_kindle_covers() {
    // 1. Explicit Open Library cover-only lookup.
    let ol_cover = png_bytes(150, 220);
    let r = run(vec![ok(&ol_cover)]);
    let m = r
        .api
        .lookup(&query("Open Library", &[("isbn", "9780743273565")]))
        .unwrap();
    assert_eq!(m.cover.as_deref(), Some(ol_cover.as_slice()));
    assert_eq!(
        r.calls.lock().unwrap()[0].as_str(),
        "https://covers.openlibrary.org/b/isbn/9780743273565-L.jpg?default=false"
    );

    // 2. Explicit Google Images cover-only lookup (when enabled).
    let gi_page = br#"<div data-tbnid="i"></div><script>["i",["https://example.com/thumb",20,30],["https://example.com/image",800,1000]]</script>"#;
    let gi_cover = png_bytes(180, 260);
    let r = run(vec![ok(gi_page), ok(&gi_cover)]);
    fs::create_dir_all(&r.api.config).unwrap();
    fs::write(
        r.api.config.join("customize.py.json"),
        br#"{"enabled_plugins":["Google Images"],"disabled_plugins":["Kindle hi-res covers"]}"#,
    )
    .unwrap();
    let m = r.api.lookup(&query("Google Images", &[])).unwrap();
    assert_eq!(m.cover.as_deref(), Some(gi_cover.as_slice()));

    // 3. No metadata and Kindle hi-res covers disabled -> falls back to Open Library cover.
    let r = run(vec![ok(&ol_cover)]);
    fs::create_dir_all(&r.api.config).unwrap();
    fs::write(
        r.api.config.join("customize.py.json"),
        br#"{"disabled_plugins":["Google","Amazon.com","Kindle hi-res covers"]}"#,
    )
    .unwrap();
    let mut q = query("Open Library", &[("isbn", "9780743273565")]);
    q.sources.clear();
    let m = r.api.lookup(&q).unwrap();
    assert_eq!(m.cover.as_deref(), Some(ol_cover.as_slice()));

    // 4. Neither metadata nor cover found -> Err("No results found").
    let r = run(vec![]);
    fs::create_dir_all(&r.api.config).unwrap();
    fs::write(
        r.api.config.join("customize.py.json"),
        br#"{"disabled_plugins":["Google","Amazon.com","Kindle hi-res covers"]}"#,
    )
    .unwrap();
    let mut q = query("Open Library", &[]);
    q.sources.clear();
    assert_eq!(r.api.lookup(&q).unwrap_err(), "No results found");
}

#[test]
fn corrupt_http_200_cover_never_beats_valid_lower_priority_cover() {
    let valid_open_library = png_bytes(160, 240);
    let r = run(vec![
        ok(&fixture("google.xml")),
        ok(&fixture("amazon.html")),
        // Amazon.com (priority 1) returns HTTP 200 HTML error page instead of an image.
        ok(b"<html><body>Not an image</body></html>"),
        // Google (priority 2) returns corrupt bytes on zoom=0 and zoom=1.
        ok(b"not-a-valid-image"),
        ok(b"still-not-an-image"),
        // Open Library (priority 2) returns a real PNG image.
        ok(&valid_open_library),
    ]);
    fs::create_dir_all(&r.api.config).unwrap();
    fs::write(
        r.api.config.join("customize.py.json"),
        br#"{"disabled_plugins":["Kindle hi-res covers"]}"#,
    )
    .unwrap();
    let mut q = query("Google", &[("google", "harbor123"), ("asin", "B012345678")]);
    q.sources.clear();
    let m = r.api.lookup(&q).unwrap();
    assert_eq!(m.cover.as_deref(), Some(valid_open_library.as_slice()));
}

#[test]
fn nook_desktop_editions_populates_values_identifiers() {
    let link = "https://www.barnesandnoble.com/w/night-harbor/10001?ean=9780743273565";
    let doc = format!(
        r#"<div class='product__contributor'><a href='/authors/iris'>Iris Park</a></div><script type='application/ld+json'>{{"@graph":[{{"publisher":"Shelf Press","datePublished":"2020-01-02","hasVariant":[{{"url":"{link}","sku":"9780743273565","bookFormat":"https://schema.org/EBook","name":"Night Harbor"}}]}}]}}</script>"#
    );
    let q = Lookup {
        identifiers: [("nook".into(), link.into())].into(),
        ..Default::default()
    };
    let r = run(vec![ok(doc.as_bytes())]);
    let editions = r.api.desktop_editions(&q).unwrap();
    assert_eq!(editions.len(), 1);
    let ids = editions[0].values.get("identifiers").unwrap();
    assert!(ids.contains("isbn:9780743273565"), "got {ids}");
    assert!(ids.contains(&format!("nook:{link}")), "got {ids}");
}

#[test]
fn search_queries_unescape_authors_and_pace_google_images() {
    let q = Lookup {
        title: "Night Harbor".into(),
        authors: "Barnes && Noble & Second Author".into(),
        sources: vec!["Google".into()],
        ..Default::default()
    };
    // 1. Google web fallback unescapes &&.
    let empty_feed = b"<feed xmlns='http://www.w3.org/2005/Atom'/>";
    let r = run(vec![ok(empty_feed), ok(b"<html></html>")]);
    assert!(r.api.lookup(&q).is_err());
    let calls = r.calls.lock().unwrap();
    let web_params = calls[1].query_pairs().collect::<BTreeMap<_, _>>();
    assert_eq!(
        web_params["q"],
        "Night Harbor Barnes & Noble Second Author site:books.google.com"
    );

    // 2. Amazon search unescapes &&.
    let mut qa = q.clone();
    qa.sources = vec!["Amazon.com".into()];
    let r = run(vec![ok(b"<html></html>")]);
    assert!(r.api.lookup(&qa).is_err());
    let calls = r.calls.lock().unwrap();
    let amz_params = calls[0].query_pairs().collect::<BTreeMap<_, _>>();
    assert_eq!(amz_params["k"], "Night Harbor Barnes & Noble Second Author");

    // 3. Google Images unescapes && and shares google search pacing.
    let r = run(vec![ok(b"<html></html>"), ok(b"<html></html>")]);
    assert!(r.api.image_cover(&q).unwrap().is_none());
    assert!(r.api.image_cover(&q).unwrap().is_none());
    let calls = r.calls.lock().unwrap();
    let img_params = calls[0].query_pairs().collect::<BTreeMap<_, _>>();
    assert_eq!(
        img_params["as_q"],
        "Night Harbor Barnes & Noble Second Author"
    );
    assert_eq!(*r.waits.lock().unwrap(), [Duration::from_secs(2)]);
}

#[test]
fn empty_google_id_falls_back_and_malformed_second_detail_preserves_first() {
    let cover = png_bytes(100, 150);
    let r = run(vec![
        ok(&fixture("google.xml")),
        ok(&fixture("google.xml")),
        ok(&cover),
    ]);
    let q = query("Google", &[("google", "   "), ("isbn", "9780743273565")]);
    let m = r.api.lookup(&q).unwrap();
    assert_eq!(m.values["title"], "Night Harbor");
    assert_eq!(
        r.calls.lock().unwrap()[0].domain(),
        Some("books.google.com")
    );

    // Two entries in feed: first detail is valid XML, second detail is malformed HTML.
    let first_xml = String::from_utf8(fixture("google.xml")).unwrap();
    let second_entry = first_xml
        .split("<entry>")
        .nth(1)
        .unwrap()
        .split("</entry>")
        .next()
        .unwrap()
        .replace("harbor123", "broken456");
    let feed = first_xml.replace("</feed>", &format!("<entry>{second_entry}</entry></feed>"));
    let r = run(vec![
        ok(feed.as_bytes()),
        ok(&fixture("google.xml")),
        ok(b"<html>not xml"),
        ok(&cover),
    ]);
    let m = r
        .api
        .lookup(&query("Google", &[("isbn", "9780743273565")]))
        .unwrap();
    assert_eq!(m.values["title"], "Night Harbor");
    assert!(
        m.notices
            .iter()
            .any(|n| n.contains("Invalid Google Books feed")),
        "expected parse notice, got {:?}",
        m.notices
    );
}

#[test]
fn cached_cover_normalizes_hyphenated_isbn_and_amazon_prefers_isbn13() {
    let r = run(vec![ok(b"cover-bytes")]);
    r.api
        .remember_cover(
            "Edelweiss",
            "SKU1",
            Some(&"9780743273565".to_owned()),
            "https://images.example/cover.jpg",
        )
        .unwrap();
    let ids = BTreeMap::from([("isbn".into(), "978-0-7432-7356-5".into())]);
    assert_eq!(
        r.api.cached_cover("Edelweiss", &ids).unwrap().as_deref(),
        Some(b"cover-bytes".as_slice())
    );

    let html = br#"<html><body>
        <span id="productTitle">Night Harbor</span>
        <div id="detailBullets_feature_div"><ul>
            <li>ISBN-13 : 978-0-7432-7356-5</li>
            <li>ISBN-10 : 0743273567</li>
        </ul></div>
    </body></html>"#;
    let r = run(vec![ok(html)]);
    let m = r
        .api
        .lookup_with_cover(&query("Amazon.com", &[("asin", "B012345678")]), false)
        .unwrap();
    assert_eq!(
        m.identifiers.get("isbn").map(String::as_str),
        Some("9780743273565")
    );
}

#[test]
fn image_covers_empty_query_nook_cover_validation_and_empty_ids() {
    // 1. Empty title+authors skips Google Images without pacing or network calls.
    let isbn_only = Lookup {
        identifiers: [("isbn".into(), "9780743273565".into())].into(),
        ..Default::default()
    };
    let r = run(vec![]);
    assert!(r.api.image_cover(&isbn_only).unwrap().is_none());
    assert!(r.calls.lock().unwrap().is_empty());
    assert!(r.waits.lock().unwrap().is_empty());

    // 2. NOOK rejects non-image HTTP 200 response as cover.
    let link = "https://www.barnesandnoble.com/w/night-harbor/10001?ean=9780743273565";
    let doc = format!(
        r#"<div class='product__contributor'><a href='/authors/iris'>Iris Park</a></div><script type='application/ld+json'>{{"@graph":[{{"publisher":"Shelf Press","datePublished":"2020-01-02","hasVariant":[{{"url":"{link}","sku":"9780743273565","bookFormat":"https://schema.org/EBook","name":"Night Harbor","image":"https://images.barnesandnoble.com/cover.jpg"}}]}}]}}</script>"#
    );
    let nook_q = Lookup {
        identifiers: [("nook".into(), link.into())].into(),
        ..Default::default()
    };
    let r = run(vec![
        ok(doc.as_bytes()),
        ok(b"<html><body>not an image</body></html>"),
    ]);
    let m = r.api.lookup(&nook_q).unwrap();
    assert!(m.cover.is_none());

    // 3. Google web fallback skips empty id= query param and uses valid volume id.
    let empty_feed = b"<feed xmlns='http://www.w3.org/2005/Atom'/>";
    let web_html = b"<a href='https://books.google.com/books?id='>Empty</a><a href='https://books.google.com/books?id=%20%20'>Blank</a><a href='https://books.google.com/books?id=harbor123'>Valid</a>";
    let r = run(vec![
        ok(empty_feed),
        ok(web_html),
        ok(&fixture("google.xml")),
    ]);
    let m = r
        .api
        .lookup_with_cover(&query("Google", &[]), false)
        .unwrap();
    assert_eq!(m.values["title"], "Night Harbor");
    let calls = r.calls.lock().unwrap();
    assert_eq!(calls.len(), 3);
    assert_eq!(
        calls[2].as_str(),
        "https://www.google.com/books/feeds/volumes/harbor123"
    );

    // 4. cached_cover ignores empty/whitespace direct provider IDs and falls back to ISBN.
    let cover = png_bytes(40, 60);
    let r = run(vec![ok(&cover), ok(&cover)]);
    r.api
        .remember_cover(
            "Edelweiss",
            "SKU1",
            Some(&"9780743273565".to_owned()),
            "https://images.example/cover.jpg",
        )
        .unwrap();
    r.api
        .remember_cover(
            "Amazon.com",
            "B012345678",
            Some(&"9780743273565".to_owned()),
            "https://images.example/amz.jpg",
        )
        .unwrap();
    let edelweiss_ids = BTreeMap::from([
        ("edelweiss".into(), "   ".into()),
        ("isbn".into(), "978-0-7432-7356-5".into()),
    ]);
    assert_eq!(
        r.api
            .cached_cover("Edelweiss", &edelweiss_ids)
            .unwrap()
            .as_deref(),
        Some(cover.as_slice())
    );
    let amazon_ids = BTreeMap::from([
        ("amazon".into(), "".into()),
        ("isbn".into(), "9780743273565".into()),
    ]);
    assert_eq!(
        r.api
            .cached_cover("Amazon.com", &amazon_ids)
            .unwrap()
            .as_deref(),
        Some(cover.as_slice())
    );
}

#[test]
fn nook_reads_organization_publisher_and_google_upgrades_http_self_link() {
    // 1. NOOK JSON-LD publisher as Schema.org Organization object.
    let link = "https://www.barnesandnoble.com/w/night-harbor/10001?ean=9780743273565";
    let doc = format!(
        r#"<div class='product__contributor'><a href='/authors/iris'>Iris Park</a></div><script type='application/ld+json'>{{"@graph":[{{"publisher":{{"@type":"Organization","name":"Harbor House"}},"datePublished":"2020-01-02","hasVariant":[{{"url":"{link}","sku":"9780743273565","bookFormat":"https://schema.org/EBook","name":"Night Harbor"}}]}}]}}</script>"#
    );
    let nook_q = Lookup {
        identifiers: [("nook".into(), link.into())].into(),
        ..Default::default()
    };
    let r = run(vec![ok(doc.as_bytes())]);
    let m = r.api.lookup_with_cover(&nook_q, false).unwrap();
    assert_eq!(m.values["publisher"], "Harbor House");

    // 2. Google Atom feed http:// self link is upgraded to https://.
    let http_feed = String::from_utf8(fixture("google.xml")).unwrap().replace(
        "https://www.google.com/books/feeds/volumes/harbor123",
        "http://www.google.com/books/feeds/volumes/harbor123",
    );
    let r = run(vec![ok(http_feed.as_bytes()), ok(&fixture("google.xml"))]);
    let m = r
        .api
        .lookup_with_cover(&query("Google", &[("isbn", "9780743273565")]), false)
        .unwrap();
    assert_eq!(m.values["title"], "Night Harbor");
    assert_eq!(r.calls.lock().unwrap()[1].scheme(), "https");

    // 3. Amazon clean RPI publisher is preserved instead of overwritten by noisy detail bullet.
    let amz_html = br#"<html><body>
        <span id="productTitle">Night Harbor</span>
        <div id="rpi-attribute-book_details-publisher"><span class="rpi-attribute-value">Clean Press</span></div>
        <div id="detailBullets_feature_div"><ul><li>Publisher : Clean Press; Reprint edition (May 14, 2024)</li></ul></div>
    </body></html>"#;
    let r = run(vec![ok(amz_html)]);
    let m = r
        .api
        .lookup_with_cover(&query("Amazon.com", &[("asin", "B012345678")]), false)
        .unwrap();
    assert_eq!(m.values["publisher"], "Clean Press");

    // 4. Bare google.com/sorry/ and amazon.com/ap/ verification URLs are refused immediately.
    let r = run(vec![]);
    assert!(
        r.api
            .get(Url::parse("https://google.com/sorry/index").unwrap())
            .unwrap_err()
            .to_string()
            .contains("verification")
    );
    assert!(
        r.api
            .get(Url::parse("https://amazon.com/ap/signin").unwrap())
            .unwrap_err()
            .to_string()
            .contains("verification")
    );
    assert!(r.calls.lock().unwrap().is_empty());

    // 5. Kindle covers Goodreads 404 falls back to ISBN search.
    let r = run(vec![
        response(404, b"", None),
        ok(br#"<div itemtype="http://schema.org/Book"><a itemprop="url" href="/book/show/200">Night Harbor</a></div>"#),
        ok(br#"<div class="otherEditionsLink"><a href="/work/editions/999">Editions</a></div>"#),
        ok(br#"<div class="dataValue">B000000001</div>"#),
        ok(&kindle_png(1)),
    ]);
    let q = query(
        crate::KINDLE_COVERS,
        &[("goodreads", "99999"), ("isbn", "9780743273565")],
    );
    let found = r.api.kindle_covers(&q).unwrap();
    assert_eq!(found.editions.len(), 1);
    assert_eq!(found.editions[0].asin, "B000000001");
}

#[test]
fn trailing_dot_host_cannot_bypass_verification_or_cooldown_and_retry_after_is_capped() {
    // 1. Trailing-dot verification URLs are refused immediately without network calls.
    let r = run(vec![]);
    for url in [
        "https://www.google.com./sorry/index",
        "https://consent.google.com./m",
        "https://www.amazon.com./ap/signin",
    ] {
        assert!(
            r.api
                .get(Url::parse(url).unwrap())
                .unwrap_err()
                .to_string()
                .contains("verification"),
            "expected refusal for {url}"
        );
    }
    assert!(r.calls.lock().unwrap().is_empty());

    // 2. Cooldown stored for host applies to trailing-dot host too, and huge Retry-After is capped to 24h.
    let r = run(vec![
        response(429, b"", Some("999999999")),
        ok(b"recovered"),
    ]);
    assert!(
        r.api
            .get(Url::parse("https://www.barnesandnoble.com/w/book/1").unwrap())
            .is_err()
    );
    assert!(
        r.api
            .get(Url::parse("https://www.barnesandnoble.com./w/book/2").unwrap())
            .unwrap_err()
            .to_string()
            .contains("cooldown")
    );
    assert_eq!(r.calls.lock().unwrap().len(), 1);

    // After 24 hours (86400s), the capped cooldown expires.
    r.clock.store(1000 + 86_400, Ordering::Relaxed);
    assert_eq!(
        r.api
            .get(Url::parse("https://www.barnesandnoble.com/w/book/3").unwrap())
            .unwrap(),
        b"recovered"
    );
}

#[test]
fn first_entry_404_or_parse_error_in_google_and_amazon_does_not_discard_siblings() {
    // 1. Google Books: first detail returns 404, second detail succeeds with notice.
    let valid_xml = String::from_utf8(fixture("google.xml")).unwrap();
    let entry_xml = valid_xml
        .split("<entry>")
        .nth(1)
        .unwrap()
        .split("</entry>")
        .next()
        .unwrap();
    let missing_entry = entry_xml.replace("harbor123", "missing001");
    let feed = format!(
        "<feed xmlns='http://www.w3.org/2005/Atom' xmlns:dc='http://purl.org/dc/terms'><entry>{missing_entry}</entry><entry>{entry_xml}</entry></feed>"
    );
    let r = run(vec![
        ok(feed.as_bytes()),
        response(404, b"", None),
        ok(valid_xml.as_bytes()),
    ]);
    let m = r
        .api
        .lookup_with_cover(&query("Google", &[("isbn", "9780743273565")]), false)
        .unwrap();
    assert_eq!(m.values["title"], "Night Harbor");
    assert!(
        m.notices.iter().any(|n| n.contains("404")),
        "{:?}",
        m.notices
    );

    // 2. Amazon: first search result returns 404, second search result succeeds with notice.
    let search_html = br#"<html><body>
        <div data-component-type="s-search-result" data-asin="B000000404"></div>
        <div data-component-type="s-search-result" data-asin="B012345678"></div>
    </body></html>"#;
    let r = run(vec![
        ok(search_html),
        response(404, b"", None),
        ok(&fixture("amazon.html")),
    ]);
    let m = r
        .api
        .lookup_with_cover(&query("Amazon.com", &[]), false)
        .unwrap();
    assert_eq!(m.values["title"], "Night Harbor");
    assert!(
        m.notices.iter().any(|n| n.contains("404")),
        "{:?}",
        m.notices
    );
}

#[test]
fn calibre_cover_priorities_rank_open_library_and_edelweiss_above_google() {
    let huge_google = png_bytes(400, 600);
    let small_open_library = png_bytes(90, 140);
    let small_edelweiss = png_bytes(80, 120);

    // 1. Smaller Open Library (default priority 1) beats much larger Google (default priority 2).
    let r = run(vec![
        ok(&fixture("google.xml")),
        ok(&huge_google),
        ok(&small_open_library),
    ]);
    fs::create_dir_all(&r.api.config).unwrap();
    fs::write(
        r.api.config.join("customize.py.json"),
        br#"{"disabled_plugins":{"__class__":"set","__value__":["Amazon.com","Kindle hi-res covers"]}}"#,
    )
    .unwrap();
    let mut q = query("Google", &[("google", "harbor123")]);
    q.sources.clear();
    let m = r.api.lookup(&q).unwrap();
    assert_eq!(m.cover.as_deref(), Some(small_open_library.as_slice()));

    // 2. Smaller Edelweiss (default priority 1) beats much larger Google (default priority 2).
    let edelweiss_html = br#"<section><div><div id="priority-SKU123" data-priority="1"></div></div><span id="title_SKU123">Night Harbor</span><span class="headerPublisher">Sail Press</span><span class="pev_shipDate">05/14/2024</span><span class="pev_sku">9780743273565</span><span class="pev_contributor" title="A. Reader"></span><img src="https://images.example/edelweiss.jpg?small"></section>"#;
    let r = run(vec![
        ok(&fixture("google.xml")),
        ok(edelweiss_html),
        ok(br#"<div id="desc_summarySKU123-content">Description.</div>"#),
        ok(&huge_google),
        ok(&small_edelweiss),
    ]);
    fs::create_dir_all(&r.api.config).unwrap();
    fs::write(
        r.api.config.join("customize.py.json"),
        br#"{"enabled_plugins":["Edelweiss"],"disabled_plugins":["Amazon.com","Open Library","Kindle hi-res covers"]}"#,
    )
    .unwrap();
    let mut q = query(
        "Google",
        &[("google", "harbor123"), ("edelweiss", "SKU123")],
    );
    q.sources.clear();
    let m = r.api.lookup(&q).unwrap();
    assert_eq!(m.cover.as_deref(), Some(small_edelweiss.as_slice()));
}

#[test]
fn amazon_details_extracts_pubdate_rating_series_and_tags() {
    let html = br#"<html><head><link rel="canonical" href="https://www.amazon.com/dp/B012345678" /></head><body>
        <span id="productTitle">Night Harbor (Atlantic Chronicles Book 2)</span>
        <div id="bylineInfo"><span class="author"><a class="a-link-normal">A. Reader</a></span></div>
        <div id="seriesBulletWidget_feature_div">Book 2 of 4: Atlantic Chronicles</div>
        <span id="acrPopover" title="4.5 out of 5 stars"><span class="a-icon-alt">4.5 out of 5 stars</span></span>
        <div id="bookDescription_feature_div"><div class="a-expander-content">A harbor mystery.</div></div>
        <div id="rpi-attribute-book_details-publisher"><span class="rpi-attribute-value">Sail Press</span></div>
        <div id="rpi-attribute-book_details-publication_date"><span class="rpi-attribute-value">May 14, 2024</span></div>
        <div id="rpi-attribute-language"><span class="rpi-attribute-value">English</span></div>
        <div id="wayfinding-breadcrumbs_feature_div"><ul>
            <li><a href="/books">Books</a></li>
            <li><a href="/sf">Science Fiction &amp; Fantasy</a></li>
            <li><a href="/space">Space Opera</a></li>
        </ul></div>
        <div id="SalesRank"><ul class="zg_hrsr"><li><span><a href="/hard-sf">Hard Science Fiction</a></span></li></ul></div>
        <div id="detailBullets_feature_div"><ul><li>ISBN-13 : 978-0-7432-7356-5</li></ul></div>
    </body></html>"#;
    let r = run(vec![ok(html)]);
    let m = r
        .api
        .lookup_with_cover(&query("Amazon.com", &[("asin", "B012345678")]), false)
        .unwrap();
    assert_eq!(m.values["title"], "Night Harbor");
    assert_eq!(m.values["series"], "Atlantic Chronicles");
    assert_eq!(m.values["series_index"], "2");
    assert_eq!(m.values["pubdate"], "2024-05-14");
    assert_eq!(m.values["rating"], "4"); // 4.5 rounds ties-to-even -> 4 in identify::grouped
    assert_eq!(m.values["languages"], "eng");
    assert_eq!(
        m.values["tags"],
        "Science Fiction & Fantasy, Space Opera, Hard Science Fiction"
    );

    // Fallback: parenthetical series in title, publisher-embedded pubdate, localized rating.
    let fallback_html = r#"<html><head><link rel="canonical" href="https://www.amazon.co.jp/dp/B099999999" /></head><body>
        <span id="productTitle">Starlight (Voyager, Book 3.5)</span>
        <div id="bylineInfo"><span class="author"><a class="a-link-normal">B. Writer</a></span></div>
        <span id="acrPopover" title="5つ星のうち4.7"></span>
        <div id="detailBullets_feature_div"><ul>
            <li>Publisher : Orbit; 1st edition (25 Aug. 2020)</li>
            <li>Language : Japanese</li>
        </ul></div>
    </body></html>"#
        .as_bytes();
    let r = run(vec![ok(fallback_html)]);
    let m = r
        .api
        .lookup_with_cover(&query("Amazon.com", &[("amazon_jp", "B099999999")]), false)
        .unwrap();
    assert_eq!(m.values["title"], "Starlight");
    assert_eq!(m.values["series"], "Voyager");
    assert_eq!(m.values["series_index"], "3.5");
    assert_eq!(m.values["publisher"], "Orbit");
    assert_eq!(m.values["pubdate"], "2020-08-25");
    assert_eq!(m.values["rating"], "5");
    assert_eq!(m.values["languages"], "jpn");
}

#[test]
fn per_source_ignore_fields_skips_cover_and_identifiers() {
    let amazon_cover = png_bytes(100, 150);
    let google_cover = png_bytes(80, 120);
    let r = run(vec![
        ok(&fixture("google.xml")),
        ok(&fixture("amazon.html")),
        // Only Google's cover should be fetched because Amazon.com ignores "cover".
        ok(&google_cover),
    ]);
    fs::create_dir_all(r.api.config.join("metadata_sources")).unwrap();
    fs::write(
        r.api.config.join("customize.py.json"),
        br#"{"disabled_plugins":["Open Library","Kindle hi-res covers"]}"#,
    )
    .unwrap();
    fs::write(
        r.api.config.join("metadata_sources/Amazon.com.json"),
        br#"{"ignore_fields":["cover","identifier:amazon"]}"#,
    )
    .unwrap();
    let mut q = query("Google", &[("google", "harbor123"), ("asin", "B012345678")]);
    q.sources.clear();
    let m = r.api.lookup(&q).unwrap();
    assert_eq!(m.cover.as_deref(), Some(google_cover.as_slice()));
    assert_ne!(m.cover.as_deref(), Some(amazon_cover.as_slice()));
    assert!(!m.identifiers.contains_key("amazon"));
    assert_eq!(
        m.identifiers.get("google").map(String::as_str),
        Some("harbor123")
    );
    let calls = r.calls.lock().unwrap();
    assert_eq!(calls.len(), 3);
    assert!(
        !calls
            .iter()
            .any(|u| u.as_str() == "https://images.example/cover.jpg")
    );
}

#[test]
fn google_images_continues_after_third_party_refusal_and_uses_resolved_metadata() {
    let page = br#"<div data-tbnid="a"></div><div data-tbnid="b"></div><script>[1,[0,"a",["https://thumb.example/1",100,100],["https://blocked.example/cover.jpg",600,400]]];[1,[0,"b",["https://thumb.example/2",100,100],["https://good.example/cover.jpg",600,400]]]</script>"#;
    let cover = png_bytes(100, 150);
    // 1. Direct image_cover continues past 403/429/503 on first third-party host.
    let r = run(vec![ok(page), response(403, b"", None), ok(&cover)]);
    let q = query("Google Images", &[]);
    assert_eq!(
        r.api.image_cover(&q).unwrap().as_deref(),
        Some(cover.as_slice())
    );

    // 2. ISBN-only lookup resolves title/authors via Google Books and then queries Google Images.
    let r = run(vec![
        ok(&fixture("google.xml")),
        ok(page),
        response(429, b"", None),
        ok(&cover),
    ]);
    fs::create_dir_all(r.api.config.join("metadata_sources")).unwrap();
    fs::write(
        r.api.config.join("customize.py.json"),
        br#"{"disabled_plugins":["Amazon.com","Open Library","Kindle hi-res covers"],"enabled_plugins":["Google Images"]}"#,
    )
    .unwrap();
    fs::write(
        r.api.config.join("metadata_sources/Google.json"),
        br#"{"ignore_fields":["cover"]}"#,
    )
    .unwrap();
    let isbn_only = Lookup {
        identifiers: BTreeMap::from([("google".into(), "harbor123".into())]),
        ..Default::default()
    };
    let m = r.api.lookup(&isbn_only).unwrap();
    assert_eq!(m.values["title"], "Night Harbor");
    assert_eq!(m.cover.as_deref(), Some(cover.as_slice()));
}

#[test]
fn global_ignore_cover_and_nook_identify_map_relative_url_and_iso_date() {
    let link = "https://www.barnesandnoble.com/w/night-harbor/10001?ean=9780743273565";
    let doc = r#"<div class='product__contributor'><a href='/authors/iris'>Iris Park</a></div><script type='application/ld+json'>{"@graph":[{"publisher":"Shelf Press","datePublished":"May 14, 2024","description":"\u003cp\u003eA \u003cb\u003egreat\u003c/b\u003e book.\u003c/p\u003e","hasVariant":[{"url":"/w/night-harbor/10001?ean=9780743273565","sku":"9780743273565","bookFormat":"https://schema.org/EBook","name":"Night Harbor","image":"https://images.barnesandnoble.com/cover.jpg"}]}]}</script>"#;
    let r = run(vec![ok(doc.as_bytes())]);
    fs::create_dir_all(r.api.config.join("metadata_sources")).unwrap();
    fs::write(
        r.api.config.join("metadata_sources/global.json"),
        br#"{
            "ignore_fields": ["cover"],
            "swap_author_names": true,
            "txt_comments": true,
            "publisher_map_rules": [{"match_type":"one_of","query":"Shelf Press","action":"replace","replace":"Mapped Press"}]
        }"#,
    )
    .unwrap();
    let q = Lookup {
        identifiers: [("nook".into(), link.into())].into(),
        ..Default::default()
    };
    let editions = r.api.desktop_editions(&q).unwrap();
    assert_eq!(editions.len(), 1);
    let m = &editions[0];
    assert!(
        m.cover.is_none(),
        "global ignore_fields cover must skip cover fetch"
    );
    assert_eq!(r.calls.lock().unwrap().len(), 1);
    assert_eq!(m.values["pubdate"], "2024-05-14");
    assert_eq!(m.values["authors"], "Park, Iris");
    assert_eq!(m.values["publisher"], "Mapped Press");
    assert_eq!(m.values["comments"], "A **great** book.\n");
}

#[test]
fn edelweiss_keeps_metadata_when_detail_fetch_fails() {
    let html = br#"<section><div><div id="priority-SKU123" data-priority="1"></div></div><span id="title_SKU123">Resilient Book</span><span class="headerPublisher">Pub</span><span class="pev_shipDate">05/14/2024</span><span class="pev_sku">9780743273565</span><span class="pev_contributor" title="Ada Lovelace"></span></section>"#;
    let r = run(vec![ok(html), response(500, b"", None)]);
    fs::create_dir_all(&r.api.config).unwrap();
    fs::write(
        r.api.config.join("customize.py.json"),
        br#"{"enabled_plugins":["Edelweiss"],"disabled_plugins":["Amazon.com","Google","Open Library","Kindle hi-res covers"]}"#,
    )
    .unwrap();
    let q = Lookup {
        sources: vec!["Edelweiss".into()],
        identifiers: BTreeMap::from([("edelweiss".into(), "SKU123".into())]),
        ..Default::default()
    };
    let m = r.api.lookup_with_cover(&q, false).unwrap();
    assert_eq!(m.values["title"], "Resilient Book");
    assert_eq!(m.values["publisher"], "Pub");
    assert!(!m.notices.is_empty());
}

#[test]
fn amazon_regional_publisher_dynamic_image_and_cached_cover_fallbacks() {
    let cover = png_bytes(120, 180);
    let de_html = br#"<html><head><link rel="canonical" href="https://www.amazon.de/dp/B077777777" /></head><body>
        <span id="productTitle">Nachthafen</span>
        <div id="bylineInfo"><span class="author"><a class="a-link-normal">A. Autor</a></span></div>
        <img id="landingImage" src="data:image/gif;base64,R0lGODlhAQABAAAAACw=" data-a-dynamic-image='{"https://images.example/small.jpg":[200,300],"https://images.example/large.jpg":[1000,1500]}' />
        <div id="detailBullets_feature_div"><ul>
            <li>Verlag : Suhrkamp Verlag; 2. Edition (14. Mai 2024)</li>
            <li>ISBN-13 : 978-0-7432-7356-5</li>
        </ul></div>
    </body></html>"#;
    let r = run(vec![ok(de_html), ok(&cover)]);
    fs::create_dir_all(r.api.config.join("metadata_sources")).unwrap();
    fs::write(
        r.api.config.join("customize.py.json"),
        br#"{"disabled_plugins":["Google","Open Library","Kindle hi-res covers"]}"#,
    )
    .unwrap();
    fs::write(
        r.api.config.join("metadata_sources/Amazon.com.json"),
        br#"{"domain":"de","use_mobi_asin":true}"#,
    )
    .unwrap();
    let q = Lookup {
        identifiers: BTreeMap::from([
            ("amazon".into(), "B011111111".into()),
            ("amazon_de".into(), " b077777777 ".into()),
        ]),
        ..Default::default()
    };
    let m = r.api.lookup(&q).unwrap();
    assert_eq!(m.values["publisher"], "Suhrkamp Verlag");
    assert_eq!(m.cover.as_deref(), Some(cover.as_slice()));
    let calls = r.calls.lock().unwrap();
    assert_eq!(calls[0].as_str(), "https://www.amazon.de/dp/B077777777");
    assert_eq!(calls[1].as_str(), "https://images.example/large.jpg");

    // cached_cover falls back across Amazon keys and ISBN-10 -> ISBN-13.
    let r2 = run(vec![ok(&cover)]);
    r2.api
        .remember_cover(
            "Amazon.com",
            "B077777777",
            Some(&"9780743273565".into()),
            "https://images.example/large.jpg",
        )
        .unwrap();
    let ids = BTreeMap::from([
        ("amazon".into(), "B099999999".into()),
        ("isbn".into(), "0-7432-7356-7".into()),
    ]);
    assert_eq!(
        r2.api.cached_cover("Amazon.com", &ids).unwrap().as_deref(),
        Some(cover.as_slice())
    );
}

#[test]
fn kindle_covers_slugged_goodreads_and_limit_counts_valid_covers() {
    let detail = br#"<html><a class="otherEditionsLink" href="/work/editions/999">All</a></html>"#;
    let editions = br#"<html>
        <div class="dataValue">B000000001</div>
        <div class="dataValue">B000000002</div>
        <div class="dataValue">B000000003</div>
    </html>"#;
    let one_by_one = png_bytes(1, 1);
    let real_cover = png_bytes(200, 300);
    let r = run(vec![
        ok(detail),
        ok(editions),
        // First ASIN is 1x1 placeholder, second is 404, third is real cover.
        ok(&one_by_one),
        response(404, b"", None),
        ok(&real_cover),
    ]);
    fs::create_dir_all(r.api.config.join("metadata_sources")).unwrap();
    fs::write(
        r.api
            .config
            .join("metadata_sources/Kindle hi-res covers.json"),
        br#"{"max_covers": 1}"#,
    )
    .unwrap();
    let q = Lookup {
        identifiers: BTreeMap::from([("goodreads".into(), "12345-night-harbor".into())]),
        ..Default::default()
    };
    let found = r.api.kindle_covers(&q).unwrap();
    assert_eq!(found.editions.len(), 1);
    assert_eq!(found.editions[0].asin, "B000000003");
    assert_eq!(
        r.calls.lock().unwrap()[0].as_str(),
        "https://www.goodreads.com/book/show/12345-night-harbor"
    );
}

#[test]
fn amazon_regional_detail_bullets_match_herausgeber_languages_and_jp_pubdate() {
    // German Amazon: Herausgeber + Sprache
    let de_html = br#"<html><head><link rel="canonical" href="https://www.amazon.de/dp/B077777771" /></head><body>
        <span id="productTitle">Nachthafen</span>
        <div id="bylineInfo"><span class="author"><a class="a-link-normal">A. Autor</a></span></div>
        <div id="detailBullets_feature_div"><ul>
            <li>Herausgeber : Fischer Verlag (25 Aug. 2020)</li>
            <li>Sprache : Deutsch</li>
        </ul></div>
    </body></html>"#;
    let r = run(vec![ok(de_html)]);
    let m = r
        .api
        .lookup_with_cover(&query("Amazon.com", &[("amazon_de", "B077777771")]), false)
        .unwrap();
    assert_eq!(m.values["publisher"], "Fischer Verlag");
    assert_eq!(m.values["pubdate"], "2020-08-25");
    assert_eq!(m.values["languages"], "deu");

    // Japanese Amazon: 発売日 + 言語 + 出版社
    let jp_html = r#"<html><head><link rel="canonical" href="https://www.amazon.co.jp/dp/B077777772" /></head><body>
        <span id="productTitle">夜の港</span>
        <div id="bylineInfo"><span class="author"><a class="a-link-normal">山田太郎</a></span></div>
        <div id="detailBullets_feature_div"><ul>
            <li>出版社 : 新潮社</li>
            <li>発売日 : 2024/5/14</li>
            <li>言語 : 日本語</li>
        </ul></div>
    </body></html>"#
        .as_bytes();
    let r = run(vec![ok(jp_html)]);
    let m = r
        .api
        .lookup_with_cover(&query("Amazon.com", &[("amazon_jp", "B077777772")]), false)
        .unwrap();
    assert_eq!(m.values["publisher"], "新潮社");
    assert_eq!(m.values["pubdate"], "2024-05-14");
    assert_eq!(m.values["languages"], "jpn");

    // Localized language labels across all supported Amazon locales
    for (region, suffix, label, value, expected) in [
        ("se", "se", "Språk", "Svenska", "swe"),
        ("it", "it", "Lingua", "Italiano", "ita"),
        ("es", "es", "Idioma", "Español", "spa"),
        ("fr", "fr", "Langue", "Français", "fra"),
        ("nl", "nl", "Taal", "Nederlands", "nld"),
        ("cn", "cn", "语种", "简体中文", "zho"),
    ] {
        let html = format!(
            r#"<html><head><link rel="canonical" href="https://www.amazon.{suffix}/dp/B077777779" /></head><body>
                <span id="productTitle">Book</span>
                <div id="bylineInfo"><span class="author"><a class="a-link-normal">Author</a></span></div>
                <div id="detailBullets_feature_div"><ul><li>{label} : {value}</li></ul></div>
            </body></html>"#
        );
        let r = run(vec![ok(html.as_bytes())]);
        let m = r
            .api
            .lookup_with_cover(
                &query("Amazon.com", &[(&format!("amazon_{region}"), "B077777779")]),
                false,
            )
            .unwrap();
        assert_eq!(
            m.values.get("languages").map(String::as_str),
            Some(expected),
            "region={region} label={label}"
        );
    }
}

#[test]
fn amazon_details_parses_colonless_product_details_table_rows_with_colons_in_values() {
    let html = br#"<html><head><link rel="canonical" href="https://www.amazon.com/dp/B0TBL00001" /></head><body>
        <span id="productTitle">Table Details Book</span>
        <div id="bylineInfo"><span class="author"><a class="a-link-normal">A. Author</a></span></div>
        <table id="productDetails_detailBullets_sections1">
            <tr><th>Publisher</th><td>Imprint: Division (25 August 2020)</td></tr>
            <tr><th>ISBN-13</th><td>978-0316334754</td></tr>
            <tr><th>Language</th><td>English</td></tr>
        </table>
    </body></html>"#;
    let r = run(vec![ok(html)]);
    let m = r
        .api
        .lookup_with_cover(&query("Amazon.com", &[("asin", "B0TBL00001")]), false)
        .unwrap();
    assert_eq!(m.values["publisher"], "Imprint: Division");
    assert_eq!(m.values["pubdate"], "2020-08-25");
    assert_eq!(m.identifiers["isbn"], "9780316334754");
    assert_eq!(m.values["languages"], "eng");
}

#[test]
fn amazon_details_keeps_authors_over_translators_and_falls_back_for_editor_anthologies() {
    // (a) Book with Author + Translator keeps only the Author.
    let author_and_translator = br#"<html><head><link rel="canonical" href="https://www.amazon.com/dp/B0AUTH0001" /></head><body>
        <span id="productTitle">Translated Novel</span>
        <div id="bylineInfo">
            <span class="author"><a class="a-link-normal">Primary Author</a><span class="contribution">(Author)</span></span>
            <span class="author"><a class="a-link-normal">Side Translator</a><span class="contribution">(Translator)</span></span>
        </div>
    </body></html>"#;
    let r = run(vec![ok(author_and_translator)]);
    let m = r
        .api
        .lookup_with_cover(&query("Amazon.com", &[("asin", "B0AUTH0001")]), false)
        .unwrap();
    assert_eq!(m.values["authors"], "Primary Author");

    // (b) Editor-only anthology extracts the editors instead of returning empty authors.
    let editor_only = br#"<html><head><link rel="canonical" href="https://www.amazon.com/dp/B0AUTH0002" /></head><body>
        <span id="productTitle">Collected Stories</span>
        <div id="bylineInfo">
            <span class="author"><a class="a-link-normal">Jane Editor</a><span class="contribution">(Editor)</span></span>
            <span class="author"><a class="a-link-normal">John Compiler</a><span class="contribution">(Compiler)</span></span>
        </div>
    </body></html>"#;
    let r = run(vec![ok(editor_only)]);
    let m = r
        .api
        .lookup_with_cover(&query("Amazon.com", &[("asin", "B0AUTH0002")]), false)
        .unwrap();
    assert_eq!(m.values["authors"], "Jane Editor & John Compiler");
}

#[test]
fn amazon_title_and_comments_respect_selector_priority_without_ancestor_shadowing() {
    // 1. #productTitle inside h1#title wins over h1#title (dropping #productSubtitle).
    let with_product_title = r#"<html><head><link rel="canonical" href="https://www.amazon.com/dp/B0PRIO0001" /></head><body>
        <h1 id="title"><span id="productTitle">Night Harbor</span><span id="productSubtitle" class="a-color-secondary">Hardcover – August 25, 2020</span></h1>
        <div id="bookDescription_feature_div"><div class="a-expander-content">Real blurb.</div><a class="a-expander-prompt">Read more</a></div>
    </body></html>"#
        .as_bytes();
    let r = run(vec![ok(with_product_title)]);
    let m = r
        .api
        .lookup_with_cover(&query("Amazon.com", &[("asin", "B0PRIO0001")]), false)
        .unwrap();
    assert_eq!(m.values["title"], "Night Harbor");
    assert_eq!(m.values["comments"], "Real blurb.");

    // 2. Fallback to h1#title without #productTitle excludes .a-color-secondary child nodes.
    let h1_fallback = br#"<html><head><link rel="canonical" href="https://www.amazon.com/dp/B0PRIO0002" /></head><body>
        <h1 id="title">Night Harbor <span class="a-color-secondary">Paperback</span></h1>
        <div id="bookDescription_feature_div"><noscript><p>Noscript blurb.</p></noscript><a class="a-expander-prompt">Read more</a></div>
    </body></html>"#;
    let r = run(vec![ok(h1_fallback)]);
    let m = r
        .api
        .lookup_with_cover(&query("Amazon.com", &[("asin", "B0PRIO0002")]), false)
        .unwrap();
    assert_eq!(m.values["title"], "Night Harbor");
    assert_eq!(m.values["comments"], "Noscript blurb.");
}

#[test]
fn amazon_details_parses_colonless_list_item_spans_and_tech_spec_table() {
    // Colon-less .a-list-item span pairs in #detailBullets_feature_div li.
    let bullets_html = br#"<html><head><link rel="canonical" href="https://www.amazon.com/dp/B0BUL00001" /></head><body>
        <span id="productTitle">Bullet Details Book</span>
        <div id="detailBullets_feature_div"><ul class="detail-bullet-list">
            <li><span class="a-list-item"><span class="a-text-bold">Publisher</span><span>Imprint: Division (25 August 2020)</span></span></li>
            <li><span class="a-list-item"><span class="a-text-bold">Language</span><span>English</span></span></li>
        </ul></div>
    </body></html>"#;
    let r = run(vec![ok(bullets_html)]);
    let m = r
        .api
        .lookup_with_cover(&query("Amazon.com", &[("asin", "B0BUL00001")]), false)
        .unwrap();
    assert_eq!(m.values["publisher"], "Imprint: Division");
    assert_eq!(m.values["pubdate"], "2020-08-25");
    assert_eq!(m.values["languages"], "eng");

    // Technical specification productDetails table (productDetails_techSpec_section_1).
    let tech_spec_html = br#"<html><head><link rel="canonical" href="https://www.amazon.com/dp/B0TECH0001" /></head><body>
        <span id="productTitle">Tech Spec Book</span>
        <table id="productDetails_techSpec_section_1">
            <tr><th>Publisher</th><td>Harbor House (14 May 2024)</td></tr>
            <tr><th>ISBN-13</th><td>978-0-7432-7356-5</td></tr>
            <tr><th>Language</th><td>English</td></tr>
        </table>
    </body></html>"#;
    let r = run(vec![ok(tech_spec_html)]);
    let m = r
        .api
        .lookup_with_cover(&query("Amazon.com", &[("asin", "B0TECH0001")]), false)
        .unwrap();
    assert_eq!(m.values["publisher"], "Harbor House");
    assert_eq!(m.values["pubdate"], "2024-05-14");
    assert_eq!(m.identifiers["isbn"], "9780743273565");
    assert_eq!(m.values["languages"], "eng");
}

#[test]
fn remember_cover_and_cached_cover_normalize_isbn10_and_isbn13_symmetrically() {
    let cover = png_bytes(120, 180);

    // 1. Storing ISBN-10 hits when queried with ISBN-13.
    let r1 = run(vec![ok(&cover)]);
    r1.api
        .remember_cover(
            "Amazon.com",
            "B0ISBN0001",
            Some(&"0743273567".into()),
            "https://images.example/isbn10.jpg",
        )
        .unwrap();
    let ids1 = BTreeMap::from([("isbn".into(), "9780743273565".into())]);
    assert_eq!(
        r1.api.cached_cover("Amazon.com", &ids1).unwrap().as_deref(),
        Some(cover.as_slice())
    );

    // 2. Storing hyphenated ISBN-13 hits when queried with ISBN-10.
    let r2 = run(vec![ok(&cover)]);
    r2.api
        .remember_cover(
            "Amazon.com",
            "B0ISBN0002",
            Some(&"978-0-7432-7356-5".into()),
            "https://images.example/isbn13.jpg",
        )
        .unwrap();
    let ids2 = BTreeMap::from([("isbn".into(), "0743273567".into())]);
    assert_eq!(
        r2.api.cached_cover("Amazon.com", &ids2).unwrap().as_deref(),
        Some(cover.as_slice())
    );
}

#[test]
fn amazon_search_uses_aps_for_identifiers_and_region_section_for_text() {
    // 1. Default .com region: ISBN identifier query uses i=aps, title/author uses i=stripbooks.
    let r = run(vec![ok(b"<html/>"), ok(b"<html/>")]);
    assert!(
        r.api
            .lookup_with_cover(
                &query("Amazon.com", &[("isbn", "978-0-7432-7356-5")]),
                false
            )
            .is_err()
    );
    let calls = r.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    let id_pairs: BTreeMap<String, String> = calls[0]
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    assert_eq!(calls[0].host_str(), Some("www.amazon.com"));
    assert_eq!(id_pairs.get("i").map(String::as_str), Some("aps"));
    assert_eq!(id_pairs.get("k").map(String::as_str), Some("9780743273565"));
    let text_pairs: BTreeMap<String, String> = calls[1]
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    assert_eq!(text_pairs.get("i").map(String::as_str), Some("stripbooks"));
    assert!(text_pairs["k"].contains("Harbor"));

    // 2. .com.br region: identifier query still uses i=aps, title/author uses i=digital-text.
    let r_br = run(vec![ok(b"<html/>"), ok(b"<html/>")]);
    fs::create_dir_all(r_br.api.config.join("metadata_sources")).unwrap();
    fs::write(
        r_br.api.config.join("metadata_sources/Amazon.com.json"),
        br#"{"domain":"br"}"#,
    )
    .unwrap();
    assert!(
        r_br.api
            .lookup_with_cover(
                &query("Amazon.com", &[("isbn", "978-0-7432-7356-5")]),
                false
            )
            .is_err()
    );
    let br_calls = r_br.calls.lock().unwrap();
    assert_eq!(br_calls.len(), 2);
    let br_id_pairs: BTreeMap<String, String> = br_calls[0]
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    assert_eq!(br_calls[0].host_str(), Some("www.amazon.com.br"));
    assert_eq!(br_id_pairs.get("i").map(String::as_str), Some("aps"));
    assert_eq!(
        br_id_pairs.get("k").map(String::as_str),
        Some("9780743273565")
    );
    let br_text_pairs: BTreeMap<String, String> = br_calls[1]
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    assert_eq!(
        br_text_pairs.get("i").map(String::as_str),
        Some("digital-text")
    );
    assert!(br_text_pairs["k"].contains("Harbor"));
}

#[test]
fn amazon_details_parses_feature_bullets_and_decodes_tagless_noscript_entities() {
    let html = br#"<html><head><link rel="canonical" href="https://www.amazon.com/dp/B0FEAT0001" /></head><body>
        <span id="productTitle">Feature Bullets Book</span>
        <div id="bookDescription_feature_div"><noscript>Tom &amp; Jerry&rsquo;s tale.</noscript></div>
        <div id="featureBulletsAndDetailBullets_feature_div" data-feature-name="featureBulletsAndDetailBullets"><ul>
            <li><span class="a-list-item"><span class="a-text-bold">Publisher</span><span>Harbor Press (14 May 2024)</span></span></li>
            <li><span class="a-list-item"><span class="a-text-bold">Language</span><span>English</span></span></li>
            <li><span class="a-list-item"><span class="a-text-bold">ISBN-13</span><span>978-0-7432-7356-5</span></span></li>
        </ul></div>
    </body></html>"#;
    let r = run(vec![ok(html)]);
    let m = r
        .api
        .lookup_with_cover(&query("Amazon.com", &[("asin", "B0FEAT0001")]), false)
        .unwrap();
    assert_eq!(m.values["publisher"], "Harbor Press");
    assert_eq!(m.values["pubdate"], "2024-05-14");
    assert_eq!(m.values["languages"], "eng");
    assert_eq!(m.identifiers["isbn"], "9780743273565");
    assert_eq!(m.values["comments"], "Tom & Jerry\u{2019}s tale.");
}

#[test]
fn amazon_comments_skip_descendant_noscript_and_script_and_fall_back_to_product_description() {
    // 1. Empty markup inside <noscript> must not leak raw tags or block #productDescription fallback.
    let fallback_html = br#"<html><head><link rel="canonical" href="https://www.amazon.com/dp/B0NOSCR001" /></head><body>
        <span id="productTitle">Harbor Mystery</span>
        <div id="bookDescription_feature_div"><noscript><div></div></noscript></div>
        <div id="productDescription">A thrilling harbor mystery.</div>
    </body></html>"#;
    let r = run(vec![ok(fallback_html)]);
    let m = r
        .api
        .lookup_with_cover(&query("Amazon.com", &[("asin", "B0NOSCR001")]), false)
        .unwrap();
    assert_eq!(m.values["comments"], "A thrilling harbor mystery.");

    // 2. Descendant <noscript>, <script>, and <style> subtrees inside .a-expander-content are skipped.
    let inline_html = br#"<html><head><link rel="canonical" href="https://www.amazon.com/dp/B0NOSCR002" /></head><body>
        <span id="productTitle">Harbor Mystery</span>
        <div id="bookDescription_feature_div"><div class="a-expander-content">Real blurb.<noscript><img src="x"/></noscript><script>bad()</script><style>.x{display:none}</style></div></div>
    </body></html>"#;
    let r = run(vec![ok(inline_html)]);
    let m = r
        .api
        .lookup_with_cover(&query("Amazon.com", &[("asin", "B0NOSCR002")]), false)
        .unwrap();
    assert_eq!(m.values["comments"], "Real blurb.");
}

#[test]
fn edelweiss_comments_skip_descendant_noscript_script_and_style() {
    let html = br#"<section><div><div id="priority-SKU123" data-priority="1"></div></div><span id="title_SKU123">Clean Summary Book</span><span class="headerPublisher">Publisher A</span><span class="pev_shipDate">05/14/2024</span><span class="pev_sku">9780743273565</span><span class="pev_contributor" title="Jane Smith"></span></section>"#;
    let detail = br#"<div id="desc_summarySKU123-content">Real summary.<noscript><img src="x"/></noscript><script>track()</script><style>.x{display:none}</style></div>"#;
    let r = run(vec![ok(html), ok(detail)]);
    std::fs::create_dir_all(&r.api.config).unwrap();
    std::fs::write(
        r.api.config.join("customize.py.json"),
        br#"{"enabled_plugins":["Edelweiss"]}"#,
    )
    .unwrap();
    let q = Lookup {
        sources: vec!["Edelweiss".into()],
        identifiers: BTreeMap::from([("edelweiss".into(), "SKU123".into())]),
        ..Default::default()
    };
    let m = r.api.lookup_with_cover(&q, false).unwrap();
    assert_eq!(m.values["comments"], "Real summary.");
}
