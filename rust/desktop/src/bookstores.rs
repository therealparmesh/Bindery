//! Single-store searches use the bundled calibre providers and their session caches.
use crate::{
    State, Update,
    actions::Result,
    ui::{button, heading, muted, section},
};
use calibre_compat::command;
use rune::{
    El, ScrollSpec, TextEdit, col, row, text_input,
    tok::{Theme, type_},
};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

// Display names and exact StoreBase registrations in calibre 9.20.0.
const STORES: &[(&str, &str)] = &[
    ("Amazon · United States", "Amazon Kindle"),
    ("Amazon · Australia", "Amazon AU Kindle"),
    ("Amazon · Canada", "Amazon CA Kindle"),
    ("Amazon · France", "Amazon FR Kindle"),
    ("Amazon · Germany", "Amazon DE Kindle"),
    ("Amazon · India", "Amazon IN Kindle"),
    ("Amazon · Italy", "Amazon IT Kindle"),
    ("Amazon · Spain", "Amazon ES Kindle"),
    ("Amazon · United Kingdom", "Amazon UK Kindle"),
    ("Google Books", "Google Books"),
    ("Barnes & Noble", "Barnes and Noble"),
];

const WORKER: &str = r#"
import json, sys
from time import monotonic
from urllib.parse import urlencode, urlsplit, urljoin
from calibre.customize.ui import available_store_plugins
from calibre.gui2.store.amazon_base import AmazonStore
from calibre.gui2.store.amazon_live import get_store_link_amazon
from calibre.utils.config import JSONConfig
from calibre.gui2.camoufox_prompt import camoufox_download_needed

# Keep the selected provider and its browser in this process across searches.
registry = {p.name: p for p in available_store_plugins() if p.installation_type.name == 'BUILTIN'}
providers, results = {}, []
selected, last_search, expires = None, None, 0.0
details_loaded = set()
settings = JSONConfig('store/search')
timeout = settings.get('timeout', 75)
limit = settings.get('max_results', 15)
def result_row(p, item):
    if isinstance(p, AmazonStore):
        link = get_store_link_amazon(p, item.detail_item)
        domain = urlsplit(p.DETAILS_URL).hostname
    elif p.name == 'Barnes and Noble':
        domain = 'barnesandnoble.com'
        link = urljoin('https://www.barnesandnoble.com/', item.detail_item)
    else:
        domain = 'google.com'
        link = urljoin('https://books.google.com/', item.detail_item)
    parts = urlsplit(link)
    host = parts.hostname or ''
    if parts.scheme not in ('http', 'https') or not (host == domain or host.endswith('.' + domain)):
        link = ''
    return [item.title or '', item.author or '', item.price or '', item.formats or '', link]

def handle(req):
    global results, selected, last_search, expires
    name = req['store']
    if name not in registry:
        raise ValueError('This built-in store is unavailable in the calibre configuration.')
    if name not in providers:
        base = registry[name]
        p = base.load_actual_plugin(None)
        p.base_plugin = base
        providers[name] = p
    p = providers[name]
    if req['op'] == 'details':
        if name != 'Google Books' or selected != name:
            raise ValueError('Search Google Books before requesting details.')
        item = results[req['index']]
        _, _, _, _, link = result_row(p, item)
        if not link:
            raise ValueError('No Google Books detail page was returned.')
        item.detail_item = link
        if link not in details_loaded:
            if p.get_details(item, timeout=timeout):
                details_loaded.add(link)
    elif req['op'] == 'search':
        key = (name, req['query'])
        if key == last_search and monotonic() < expires:
            return {'rows': [result_row(p, item) for item in results]}
        selected, results, last_search = name, [], None
        details_loaded.clear()
        if isinstance(p, AmazonStore) and not req['allow_browser'] and camoufox_download_needed():
            return {'browser_needed': True}
        for item in p.search(req['query'].encode('utf-8'), max_results=limit, timeout=timeout):
            results.append(item)
        last_search, expires = key, monotonic() + 120
    else:
        raise ValueError('Unknown store operation')
    return {'rows': [result_row(p, item) for item in results]}

for line in sys.stdin:
    req = {}
    try:
        req = json.loads(line)
        response = handle(req)
    except Exception as err:
        response = {'error': str(err) or type(err).__name__}
    if req.get('op') == 'search' and req.get('store') == 'Barnes and Noble' and not response.get('rows'):
        response['website_search'] = 'https://www.barnesandnoble.com/search?' + urlencode({'q': req['query']})
    print('RUNE_STORE_RESULT ' + json.dumps(response, ensure_ascii=True), flush=True)
"#;

struct Worker {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
}

impl Worker {
    fn start() -> Result<Self> {
        Self::spawn(command("calibre-debug").map_err(|e| e.to_string())?, WORKER)
    }

    fn spawn(mut command: Command, script: &str) -> Result<Self> {
        let mut child = command
            .args(["-c", "import sys; exec(sys.argv.pop(1), {})", "--", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let input = child.stdin.take();
        let output = BufReader::new(child.stdout.take().expect("calibre stdout was piped"));
        Ok(Self {
            child,
            input,
            output,
        })
    }

    fn request(&mut self, request: &Value) -> Result<Value> {
        let input = self.input.as_mut().ok_or("Store session closed.")?;
        writeln!(input, "{request}")
            .and_then(|_| input.flush())
            .map_err(|e| e.to_string())?;
        let mut line = String::new();
        loop {
            line.clear();
            if self
                .output
                .read_line(&mut line)
                .map_err(|e| e.to_string())?
                == 0
            {
                return Err("The calibre store process exited before the search completed.".into());
            }
            if let Some(raw) = line.strip_prefix("RUNE_STORE_RESULT ") {
                return serde_json::from_str(raw).map_err(|e| e.to_string());
            }
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        drop(self.input.take());
        let until = Instant::now() + Duration::from_secs(2);
        while Instant::now() < until {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(Duration::from_millis(30));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

type Session = Arc<Mutex<Option<Worker>>>;

pub(crate) enum Response {
    Browser,
    WebsiteSearch { url: String, message: String },
    Listings(Vec<[String; 5]>),
}

fn request(session: Session, payload: Value) -> Result<Update> {
    let mut guard = session.lock().map_err(|_| "Store session interrupted")?;
    if guard.is_none() {
        *guard = Some(Worker::start()?);
    }
    let result = guard
        .as_mut()
        .expect("store worker initialized")
        .request(&payload);
    let response = match result {
        Ok(response) => response,
        Err(error) => {
            *guard = None;
            return Err(error);
        }
    };
    if let Some(url) = response["website_search"].as_str() {
        let message = response["error"].as_str().map_or_else(
            || "Barnes & Noble returned no matching listings.".into(),
            |e| format!("Barnes & Noble search failed. {e}"),
        );
        return Ok(Update::Stores(Response::WebsiteSearch {
            url: url.to_owned(),
            message,
        }));
    }
    if let Some(error) = response["error"].as_str() {
        return Err(format!("Store request failed. {error}"));
    }
    if response["browser_needed"] == true {
        Ok(Update::Stores(Response::Browser))
    } else {
        let rows = serde_json::from_value(response["rows"].clone()).map_err(|e| e.to_string())?;
        Ok(Update::Stores(Response::Listings(rows)))
    }
}

pub(crate) struct Bookstores {
    pub visible: bool,
    selected: usize,
    query: TextEdit,
    rows: Vec<[String; 5]>,
    browser_needed: bool,
    website_search: Option<String>,
    session: Session,
}

impl Default for Bookstores {
    fn default() -> Self {
        Self {
            visible: false,
            selected: 0,
            query: TextEdit::new(""),
            rows: Vec::new(),
            browser_needed: false,
            website_search: None,
            session: Default::default(),
        }
    }
}

impl State {
    pub(crate) fn show_bookstores(&mut self) {
        self.devices.visible = false;
        self.bookstores.visible = true;
        self.message.clear();
    }
    pub(crate) fn apply_stores(&mut self, response: Response) {
        match response {
            Response::WebsiteSearch { url, message } => {
                self.bookstores.website_search = Some(url);
                self.message = message;
            }
            Response::Browser => {
                self.bookstores.browser_needed = true;
                self.message = "calibre needs its Camoufox browser for Kindle searches. Download it to search this store.".into();
            }
            Response::Listings(rows) => {
                self.bookstores.rows = rows;
                self.bookstores.browser_needed = false;
                self.message = if self.bookstores.rows.is_empty() {
                    "The store returned no matching listings.".into()
                } else {
                    format!(
                        "{} listings from {}.",
                        self.bookstores.rows.len(),
                        STORES[self.bookstores.selected].0
                    )
                };
            }
        }
    }
    fn search_store(&mut self, allow_browser: bool) {
        let query = self.bookstores.query.text.trim();
        if self.busy || query.is_empty() {
            return;
        }
        let store = STORES[self.bookstores.selected].1;
        let payload =
            json!({"op":"search", "store":store, "query":query, "allow_browser":allow_browser});
        self.bookstores.rows.clear();
        self.bookstores.website_search = None;
        self.bookstores.browser_needed = false;
        let session = self.bookstores.session.clone();
        self.run("Searching bookstore…", move || request(session, payload));
    }
}

pub(crate) fn view(s: &State, t: Theme) -> El {
    let b = &s.bookstores;
    let ready = !s.busy;
    let mut stores = col()
        .w(200.)
        .min_h(0.)
        .gap(5.)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(section("BOOKSTORES", t));
    for (i, (label, _)) in STORES.iter().enumerate() {
        stores = stores.child(button(
            &format!("store-{i}"),
            label,
            t,
            ready && i != b.selected,
            move |s, _| {
                s.bookstores.selected = i;
                s.bookstores.rows.clear();
                s.bookstores.website_search = None;
                s.bookstores.browser_needed = false;
                s.message.clear();
            },
        ));
    }
    let query = text_input(&b.query, type_::BODY)
        .key("bookstore-query")
        .label("Title, author or ISBN")
        .single_line()
        .placeholder("Title, author or ISBN", t.text_secondary)
        .color(t.text)
        .grow(1.)
        .min_w(0.)
        .h(36.)
        .px(10.)
        .radius(5.)
        .fill(t.card)
        .on_edit(|s: &mut State| &mut s.bookstores.query)
        .on_submit(|s: &mut State, _| s.search_store(false));
    let mut results = col()
        .key("store-results")
        .w_full()
        .grow(1.)
        .min_h(0.)
        .gap(7.)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    for (index, [title, author, price, formats, url]) in b.rows.iter().enumerate() {
        let url = url.clone();
        let mut details = row()
            .w_full()
            .gap(8.)
            .center_y()
            .child(muted(
                if price.is_empty() {
                    "Price unavailable"
                } else {
                    price
                },
                t,
            ))
            .child(
                muted(
                    if formats.is_empty() {
                        "Format unavailable"
                    } else {
                        formats
                    },
                    t,
                )
                .grow(1.),
            );
        if STORES[b.selected].1 == "Google Books" {
            details = details.child(button(
                &format!("store-details-{index}"),
                "Fetch details",
                t,
                ready && !url.is_empty(),
                move |s, _| {
                    let session = s.bookstores.session.clone();
                    s.run("Loading Google Books details…", move || {
                        request(
                            session,
                            json!({"op":"details","store":"Google Books","index":index}),
                        )
                    });
                },
            ));
        }
        details = details.child(button(
            &format!("store-open-{index}"),
            "Open listing",
            t,
            ready && !url.is_empty(),
            move |s, tx| {
                if let Err(e) = tx.open_url(&url) {
                    s.message = e.to_string();
                }
            },
        ));
        results = results.child(
            col()
                .w_full()
                .padding(10.)
                .gap(4.)
                .radius(6.)
                .fill(t.card)
                .child(heading(title, 16., t))
                .child(muted(author, t))
                .child(details),
        );
    }
    let mut content = col()
        .grow(1.)
        .min_w(0.)
        .min_h(0.)
        .gap(10.)
        .child(heading(STORES[b.selected].0, 24., t))
        .child(row().w_full().gap(7.).center_y().child(query).child(button(
            "bookstore-search",
            "Search",
            t,
            ready && !b.query.text.trim().is_empty(),
            |s, _| s.search_store(false),
        )));
    if let Some(url) = b.website_search.clone() {
        content = content.child(button(
            "store-website-search",
            "Search Barnes & Noble website",
            t,
            ready,
            move |s, tx| {
                if let Err(error) = tx.open_url(&url) {
                    s.message = error.to_string();
                }
            },
        ));
    }
    if b.browser_needed {
        content = content.child(button(
            "store-install-browser",
            "Download browser and search",
            t,
            ready && !b.query.text.trim().is_empty(),
            |s, _| s.search_store(true),
        ));
    }
    row()
        .w_full()
        .grow(1.)
        .min_h(0.)
        .gap(16.)
        .child(stores)
        .child(content.child(results))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "uses CALIBRE_BIN_DIR and the bundled store parsers with offline fixtures"]
    fn offline_store_sessions() {
        // Replace network transports before loading the worker, keeping the real
        // StoreBase classes, search parsing, result URLs and detail enrichment.
        let fixtures = r#"
import io, os
from pathlib import Path
from calibre.gui2.store import amazon_live
from calibre.gui2.store.stores import bn_plugin, google_books_plugin
from calibre.gui2.store.test_amazon import result, by, page
from calibre.gui2 import camoufox_prompt
events = Path(os.environ['RUNE_REQUEST_LOG'])
def event(name):
    with events.open('a',encoding='utf-8') as f:
        print(name, file=f)
def amazon(p, query, timeout):
    event(p.SEARCH_BASE_URL)
    return page(result('B012345678', 'Fixture title', by('Fixture Author')))
amazon_live.search_in_browser = amazon
camoufox_prompt.camoufox_download_needed = lambda: True
class Browser:
    def open(self, url, timeout):
        event(url)
        if 'barnesandnoble.com' in url:
            if 'Missing' in url:
                raise ValueError('HTTP 404')
            return io.BytesIO(b'<section id="gridView"><div class="product-shelf-tile-book"><div class="product-shelf-title"><a href="/w/fixture/1">Fixture title</a></div><div class="product-shelf-author"><a>Fixture Author</a></div><div class="product-shelf-pricing"><div class="current"><span>$2.99</span></div></div></div></section>')
        if 'google.com/search' in url:
            return io.BytesIO(b'<html><div id="rso"><div><a href="https://books.google.com/books?id=fixture"><h3>Fixture title</h3></a><a class="fl" href="/author">Fixture Author</a></div></div></html>')
        if url == 'https://books.google.com/books?id=fixture':
            return io.BytesIO(b'<html><div id="gb-get-book-container"><a>Free</a></div><div class="download-panel-div"><a>EPUB</a></div></html>')
        raise ValueError('Unexpected remote request in offline fixture')
bn_plugin.browser = google_books_plugin.browser = Browser
"#;
        let scratch = tempfile::tempdir().unwrap();
        let log = scratch.path().join("requests");
        let mut cmd = command("calibre-debug").unwrap();
        cmd.env("CALIBRE_CONFIG_DIRECTORY", scratch.path().join("config"))
            .env("RUNE_REQUEST_LOG", &log);
        let mut worker = Worker::spawn(cmd, &format!("{fixtures}\n{WORKER}")).unwrap();
        let search = |store: &str, allow_browser: bool| json!({"op":"search","query":"Fixture Author", "store":store, "allow_browser":allow_browser});
        let required = worker.request(&search("Amazon Kindle", false)).unwrap();
        assert_eq!(required["browser_needed"], true);
        assert!(!log.exists());
        for (index, (_, store)) in STORES.iter().enumerate() {
            let answer = worker.request(&search(store, true)).unwrap();
            let rows: Vec<[String; 5]> = serde_json::from_value(answer["rows"].clone())
                .unwrap_or_else(|_| panic!("{answer}"));
            assert_eq!(rows.len(), 1);
            let [title, author, price, formats, link] = &rows[0];
            assert_eq!(title, "Fixture title");
            assert_eq!(author, "Fixture Author");
            assert!(link.starts_with("https://"));
            assert_eq!(
                std::fs::read_to_string(&log).unwrap().lines().count(),
                index + 1
            );
            let repeated = worker.request(&search(store, true)).unwrap();
            assert_eq!(repeated["rows"], answer["rows"]);
            assert_eq!(
                std::fs::read_to_string(&log).unwrap().lines().count(),
                index + 1
            );
            if store.starts_with("Amazon") {
                assert_eq!(formats, "Kindle");
                assert!(link.ends_with("/dp/B012345678"));
            } else if *store == "Barnes and Noble" {
                assert_eq!(price, "$2.99");
                assert_eq!(formats, "Nook");
            }
        }
        worker.request(&search("Google Books", false)).unwrap();
        let details = worker
            .request(&json!({"op":"details","store":"Google Books","index":0}))
            .unwrap();
        let again = worker
            .request(&json!({"op":"details","store":"Google Books","index":0}))
            .unwrap();
        assert_eq!(again["rows"], details["rows"]);
        assert_eq!(details["rows"][0][2], "$0.00");
        assert_eq!(details["rows"][0][3], "EPUB");
        assert_eq!(
            std::fs::read_to_string(&log).unwrap().lines().count(),
            STORES.len() + 2
        );
        let failed = worker.request(&json!({"op":"search", "query":"Missing book & author", "store":"Barnes and Noble", "allow_browser":false})).unwrap();
        assert_eq!(failed["error"], "HTTP 404");
        assert_eq!(
            failed["website_search"],
            "https://www.barnesandnoble.com/search?q=Missing+book+%26+author"
        );
        assert_eq!(
            std::fs::read_to_string(&log).unwrap().lines().count(),
            STORES.len() + 3
        );
    }
}
