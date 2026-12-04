//! Search one retailer at a time and reuse the most recent successful query.
use crate::{
    State, Update,
    actions::Result,
    ui::{button, heading, muted, section},
};
use calibre_providers::{Listing, Providers, website_search};
use rune::{
    El, ScrollSpec, TextEdit, col, row, text_input,
    tok::{Theme, type_},
};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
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

#[derive(Default)]
struct StoreSession {
    providers: Option<Providers>,
    last_search: Option<(String, String, Instant)>,
    listings: Vec<Listing>,
    details_loaded: HashSet<String>,
}

type Session = Arc<Mutex<StoreSession>>;

pub(crate) enum Response {
    WebsiteSearch { url: String, message: String },
    Listings(Vec<[String; 5]>),
}

impl StoreSession {
    fn rows(&self) -> Update {
        if self.listings.is_empty()
            && let Some((store, query, _)) = &self.last_search
            && store == "Barnes and Noble"
            && let Some(url) = website_search(store, query)
        {
            return Update::Stores(Response::WebsiteSearch {
                url,
                message: "Barnes & Noble returned no matching listings.".into(),
            });
        }
        Update::Stores(Response::Listings(
            self.listings
                .iter()
                .map(|r| {
                    [
                        r.title.clone(),
                        r.authors.clone(),
                        r.price.clone(),
                        r.formats.clone(),
                        r.link.clone(),
                    ]
                })
                .collect(),
        ))
    }

    fn search(&mut self, store: &str, query: &str) -> Result<Update> {
        if self.last_search.as_ref().is_some_and(|(s, q, when)| {
            s == store && q == query && when.elapsed() < Duration::from_secs(120)
        }) {
            return Ok(self.rows());
        }
        self.last_search = None;
        self.listings.clear();
        self.details_loaded.clear();
        if self.providers.is_none() {
            self.providers = Some(Providers::new()?);
        }
        let api = self.providers.as_ref().unwrap();
        match api.search(store, query, api.store_result_limit()) {
            Ok(list) => {
                self.listings = list;
                self.last_search = Some((store.to_owned(), query.to_owned(), Instant::now()));
                Ok(self.rows())
            }
            Err(message) => {
                if let Some(url) = website_search(store, query) {
                    Ok(Update::Stores(Response::WebsiteSearch { url, message }))
                } else {
                    Err(message)
                }
            }
        }
    }

    fn details(&mut self, index: usize) -> Result<Update> {
        let (store, _, _) = self
            .last_search
            .as_ref()
            .ok_or("Search for a book before requesting details.")?;
        let listing = self
            .listings
            .get_mut(index)
            .ok_or("This listing is no longer in the results.")?;
        if !matches!(store.as_str(), "Google Books" | "Barnes and Noble") {
            return Err("Choose a Google Books or NOOK listing.".into());
        }
        if !self.details_loaded.contains(&listing.link) {
            *listing = self.providers.as_ref().unwrap().details(store, listing)?;
            self.details_loaded.insert(listing.link.clone());
        }
        Ok(self.rows())
    }
}

pub(crate) struct Bookstores {
    pub visible: bool,
    selected: usize,
    query: TextEdit,
    rows: Vec<[String; 5]>,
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
            Response::Listings(rows) => {
                self.bookstores.rows = rows;
                if STORES[self.bookstores.selected].1 == "Barnes and Noble"
                    && !self.bookstores.query.text.trim().contains("://")
                {
                    self.bookstores.website_search =
                        website_search("Barnes and Noble", self.bookstores.query.text.trim());
                    self.message = format!(
                        "{} matching featured NOOK editions.",
                        self.bookstores.rows.len()
                    );
                    return;
                }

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
    fn search_store(&mut self) {
        let query = self.bookstores.query.text.trim();
        if self.busy || query.is_empty() {
            return;
        }
        let store = STORES[self.bookstores.selected].1;
        let query = query.to_owned();
        self.bookstores.rows.clear();
        self.bookstores.website_search = None;
        let session = self.bookstores.session.clone();
        self.run("Searching bookstore…", move || {
            session
                .lock()
                .map_err(|_| "Store session interrupted")?
                .search(store, &query)
        });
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
                s.message.clear();
            },
        ));
    }
    let query_label = if STORES[b.selected].1 == "Barnes and Noble" {
        "Title, author, ISBN or NOOK product link"
    } else {
        "Title, author or ISBN"
    };
    let query = text_input(&b.query, type_::BODY)
        .key("bookstore-query")
        .label(query_label)
        .single_line()
        .placeholder(query_label, t.text_secondary)
        .color(t.text)
        .grow(1.)
        .min_w(0.)
        .h(36.)
        .px(10.)
        .radius(5.)
        .fill(t.card)
        .on_edit(|s: &mut State| &mut s.bookstores.query)
        .on_submit(|s: &mut State, _| s.search_store());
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
        if matches!(STORES[b.selected].1, "Google Books" | "Barnes and Noble") {
            details = details.child(button(
                &format!("store-details-{index}"),
                "Fetch details",
                t,
                ready && !url.is_empty(),
                move |s, _| {
                    let session = s.bookstores.session.clone();
                    s.run("Loading edition details…", move || {
                        session
                            .lock()
                            .map_err(|_| "Store session interrupted")?
                            .details(index)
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
            |s, _| s.search_store(),
        )));
    if let Some(url) = b.website_search.clone() {
        content = content.child(button(
            "store-website-search",
            "Search retailer website",
            t,
            ready,
            move |s, tx| {
                if let Err(error) = tx.open_url(&url) {
                    s.message = error.to_string();
                }
            },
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
