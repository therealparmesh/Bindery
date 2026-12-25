//! Catalogue filtering, sort keys and page selection.
use crate::{Book, Library, PAGE_SIZE, State};
use bindery_catalogue::search::Search;
use rune::TextEdit;
use std::{cmp::Ordering, collections::btree_map::Entry};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sort {
    Title,
    Author,
    Series,
    Date,
    Rating,
    Format,
}

impl Sort {
    pub(crate) const ALL: [Self; 6] = [
        Self::Title,
        Self::Author,
        Self::Series,
        Self::Date,
        Self::Rating,
        Self::Format,
    ];

    // Table identifiers remain stable even if display labels change.
    pub(crate) fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Title => ("title", "Title"),
            Self::Author => ("author", "Author"),
            Self::Series => ("series", "Series"),
            Self::Date => ("date", "Date added"),
            Self::Rating => ("rating", "Rating"),
            Self::Format => ("format", "Format"),
        }
    }

    pub(crate) fn label(self) -> &'static str {
        self.names().1
    }

    pub(crate) fn descending_by_default(self) -> bool {
        matches!(self, Self::Date | Self::Rating)
    }

    fn sort(self, books: &[Book], indices: &mut [usize]) {
        match self {
            Self::Title => indices.sort_by_cached_key(|&i| {
                let book = &books[i];
                field(book, "title_sort")
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&book.title)
                    .to_lowercase()
            }),
            Self::Author => indices.sort_by_cached_key(|&i| {
                let book = &books[i];
                field(book, "author_sort")
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_lowercase)
                    .unwrap_or_else(|| book.authors.join(" & ").to_lowercase())
            }),
            Self::Series => indices.sort_by(|&a, &b| compare_series(&books[a], &books[b])),
            Self::Date => indices.sort_by_cached_key(|&i| field(&books[i], "date")),
            Self::Rating => indices.sort_by(|&a, &b| {
                let (a, b) = (&books[a], &books[b]);
                number(a, "rating", 0.)
                    .total_cmp(&number(b, "rating", 0.))
                    .then_with(|| compare_titles(a, b))
            }),
            Self::Format => indices.sort_by_cached_key(|&i| {
                books[i]
                    .formats
                    .iter()
                    .map(|f| f.name.as_str())
                    .collect::<Vec<_>>()
                    .join(",")
                    .to_lowercase()
            }),
        }
    }
}

fn field<'a>(book: &'a Book, key: &str) -> Option<&'a str> {
    book.extra.get(key)?.first().map(String::as_str)
}

fn number(book: &Book, key: &str, default: f64) -> f64 {
    field(book, key)
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn compare_titles(a: &Book, b: &Book) -> Ordering {
    a.title.to_lowercase().cmp(&b.title.to_lowercase())
}

fn compare_series(a: &Book, b: &Book) -> Ordering {
    let key = |book: &Book, name: &str| {
        field(book, "series_sort")
            .filter(|v| !v.trim().is_empty())
            .unwrap_or(name)
            .to_lowercase()
    };
    let index = |book: &Book| number(book, "series_index", f64::INFINITY);
    match (&a.series, &b.series) {
        (Some(sa), Some(sb)) => key(a, sa)
            .cmp(&key(b, sb))
            .then_with(|| index(a).total_cmp(&index(b)))
            .then_with(|| compare_titles(a, b)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => compare_titles(a, b),
    }
}

fn exact_match(field: &str, value: &str) -> String {
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
    format!("{field}:\"={escaped}\"")
}

fn tag_query(lib: &Library, field: &str, value: &str) -> String {
    if field == "rating" {
        return format!("rating:={value}");
    }
    if !field.starts_with('#') {
        return exact_match(field, value);
    }
    let kind = lib
        .custom_columns
        .iter()
        .find(|c| c.key == field)
        .map(|c| c.kind.as_str());
    match kind {
        Some("bool") => match value {
            "1" | "true" | "True" => format!("{field}:yes"),
            "0" | "false" | "False" => format!("{field}:no"),
            _ => format!("{field}:blank"),
        },
        Some("rating") => match value.parse::<f64>() {
            Ok(n) if n.is_finite() => {
                let stars = n / 2.0;
                if stars.fract() == 0.0 {
                    format!("{field}:={}", stars as i64)
                } else {
                    let half = format!("{field}:={stars}");
                    if lib.search_checked(&half).is_ok() {
                        half
                    } else {
                        format!("{field}:={}", stars.floor() as i64)
                    }
                }
            }
            _ => format!("{field}:={value}"),
        },
        Some("datetime") => {
            let date = bindery_catalogue::display_date(value);
            if date.is_empty() {
                format!("{field}:false")
            } else {
                format!("{field}:={date}")
            }
        }
        _ => exact_match(field, value),
    }
}

impl State {
    pub(crate) fn sync_table_selection(&mut self) {
        match self.selected {
            Some(bid) => self.book_table.select(format!("book-{bid}")),
            None => self.book_table.clear_selection(),
        }
    }

    pub(crate) fn sync_table_sort(&mut self) {
        self.book_table.set_sort(
            self.order.names().0,
            if self.sort_desc {
                rune_kit::SortDir::Descending
            } else {
                rune_kit::SortDir::Ascending
            },
        );
    }

    pub(crate) fn set_sort(&mut self, column: Sort, desc: bool) {
        self.order = column;
        self.sort_desc = desc;
        self.sync_table_sort();
        self.filter();
    }

    pub(crate) fn page_items(&self) -> &[usize] {
        self.matches
            .chunks(PAGE_SIZE)
            .nth(self.page)
            .unwrap_or_default()
    }

    pub(crate) fn virtual_library_indices(&self) -> Vec<usize> {
        let Some(lib) = &self.library else {
            return Vec::new();
        };
        if let Some(vl_name) = &self.active_virtual_library
            && let Some(expr) = lib.virtual_libraries.get(vl_name)
        {
            let vl_query = lib.search(expr);
            return lib
                .books
                .iter()
                .enumerate()
                .filter(|(_, b)| vl_query.matches(b))
                .map(|(i, _)| i)
                .collect();
        }
        (0..lib.books.len()).collect()
    }

    pub(crate) fn toggle_tag_filter(&mut self, field: &str, value: &str) {
        let key = (field.to_owned(), value.to_owned());
        match self.tag_filters.entry(key) {
            Entry::Vacant(entry) => {
                entry.insert(true);
            }
            Entry::Occupied(mut entry) if *entry.get() => {
                entry.insert(false);
            }
            Entry::Occupied(entry) => {
                entry.remove();
            }
        }
        self.filter();
    }

    pub(crate) fn filter_by_field(&mut self, field: &str, value: &str) {
        self.query = TextEdit::new(exact_match(field, value));
        self.filter();
    }

    fn tag_searches(&self, lib: &Library) -> (Vec<Search>, Vec<Search>) {
        let mut include = Vec::new();
        let mut exclude = Vec::new();
        for ((field, value), &positive) in &self.tag_filters {
            let expr = tag_query(lib, field, value);
            if positive {
                include.push(lib.search(&expr));
            } else {
                exclude.push(lib.search(&format!("not ({expr})")));
            }
        }
        (include, exclude)
    }

    /// Reveal a single result even when the previous library filters excluded it.
    pub(crate) fn reveal_library_book(&mut self, id: i64) {
        self.leave_transient_screens();
        self.close_devices();
        self.close_tools();
        self.query = TextEdit::new("");
        self.tag_filters.clear();
        self.active_virtual_library = None;
        self.on_device_only = false;
        self.select(Some(id));
        self.filter();
        self.clear_message();
    }

    pub(crate) fn filter(&mut self) {
        let Some(lib) = &self.library else { return };
        let base = self.virtual_library_indices();
        if let Some(vl) = &self.active_virtual_library {
            if self.scoped_categories.as_ref().is_none_or(|(k, _)| k != vl) {
                self.scoped_categories = Some((vl.clone(), lib.categories(&base)));
            }
        } else {
            self.scoped_categories = None;
        }
        let user_query = lib.search(&self.query.text);
        let (include, exclude) = self.tag_searches(lib);
        let on_device = self.on_device_only && self.devices.is_connected();
        self.matches = base
            .into_iter()
            .filter(|&i| {
                let b = &lib.books[i];
                let included = if self.tag_browser_match_any {
                    include.is_empty() || include.iter().any(|q| q.matches(b))
                } else {
                    include.iter().all(|q| q.matches(b))
                };
                included
                    && user_query.matches(b)
                    && exclude.iter().all(|q| q.matches(b))
                    && (!on_device || self.on_device_book_ids.contains(&b.id))
            })
            .collect();
        self.order.sort(&lib.books, &mut self.matches);
        if self.sort_desc {
            self.matches.reverse();
        }
        let pos = self
            .matches
            .iter()
            .position(|&i| Some(lib.books[i].id) == self.selected)
            .unwrap_or_default();
        self.page = pos / PAGE_SIZE;
        let next_id = self.matches.get(pos).map(|&i| lib.books[i].id);
        if next_id != self.selected {
            self.select(next_id);
        } else {
            self.sync_table_selection();
        }
        self.refresh_grid_covers();
    }
}
