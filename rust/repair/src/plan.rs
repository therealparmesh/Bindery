//! Edition verification, source precedence, publication precision, and destructive-field rules.
use crate::{
    Edition, Sources,
    decision::{CONFIDENCE_THRESHOLD, Decider},
    edition::{Evidence, kindle_key, known, norm},
};
use chrono::NaiveDate;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::{AtomicBool, Ordering},
};

pub(crate) const STORES: [&str; 4] = [
    "Apple Books",
    "Google Books",
    "Amazon Kindle",
    "Barnes & Noble",
];
const PUBLISHER_STORES: [&str; 4] = [
    "Apple Books",
    "Amazon Kindle",
    "Barnes & Noble",
    "Google Books",
];
const SERIES_STORES: [&str; 4] = [
    "Amazon Kindle",
    "Barnes & Noble",
    "Google Books",
    "Apple Books",
];
pub(crate) type Fields = BTreeMap<String, String>;
pub(crate) fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}
pub(crate) fn previous(v: &Value, key: &str) -> String {
    match key {
        "authors" => bindery_formats::join_authors(strings(&v[key])),
        "languages" | "tags" => strings(&v[key]).join(", "),
        "identifiers" => v[key]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| Some(format!("{k}:{}", v.as_str()?)))
            .collect::<Vec<_>>()
            .join(", "),
        "rating" | "series_index" => v[key].as_f64().unwrap_or(0.).to_string(),
        _ => v[key].as_str().unwrap_or("").into(),
    }
}
fn author_tokens(ns: &[String]) -> BTreeSet<String> {
    ns.iter()
        .flat_map(|a| bindery_catalogue::split_authors(a))
        .filter(|a| known(a))
        .map(|a| {
            let s = norm(&a);
            let mut p = s.split_whitespace().collect::<Vec<_>>();
            p.sort_unstable();
            p.join(" ")
        })
        .collect()
}
fn is_author_publisher(publisher: &str, book_authors: &BTreeSet<String>) -> bool {
    if book_authors.is_empty() || !known(publisher) {
        return false;
    }
    let tokens = author_tokens(&[publisher.to_owned()]);
    !tokens.is_empty() && tokens.is_subset(book_authors)
}
pub(crate) fn identity(
    title: &str,
    authors: &[String],
    local: &str,
    local_authors: &[String],
) -> bool {
    if known(title) && known(local) && norm(title) != norm(local) {
        static SEP: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(r":|\s[–—]\s").unwrap());
        let a = SEP.splitn(title, 2).collect::<Vec<_>>();
        let b = SEP.splitn(local, 2).collect::<Vec<_>>();
        if norm(a[0]) != norm(b[0]) || a.len() == 2 && b.len() == 2 && norm(a[1]) != norm(b[1]) {
            return false;
        }
    }
    let a = author_tokens(authors);
    let b = author_tokens(local_authors);
    a.is_empty() || b.is_empty() || !a.is_disjoint(&b)
}
struct Verification<'a, S> {
    original: &'a Value,
    evidence: &'a Evidence,
    sources: &'a mut S,
    stop: &'a AtomicBool,
    notes: &'a mut Vec<String>,
    isbn_store_error: bool,
}
impl<S: Sources> Verification<'_, S> {
    fn query(
        &mut self,
        key: &str,
        stores: &[&str],
        by_isbn: bool,
    ) -> Result<(Vec<Edition>, bool), String> {
        let orig_title = self.original["title"].as_str().unwrap_or("");
        let orig_authors = strings(&self.original["authors"]);
        let has_orig = known(orig_title) && orig_authors.iter().any(|a| known(a));
        let title = if known(&self.evidence.title) {
            &self.evidence.title
        } else {
            orig_title
        };
        let mut authors = self
            .evidence
            .authors
            .iter()
            .filter(|a| known(a))
            .cloned()
            .collect::<Vec<_>>();
        if authors.is_empty() {
            authors = orig_authors.clone();
        }
        let has_local_authors = !author_tokens(&authors).is_empty();
        let mut matches = vec![];
        let mut complete = true;
        for &store in stores {
            if self.stop.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            match self.sources.lookup(store, key, by_isbn) {
                Err(e) => {
                    self.notes.push(format!("{store} unavailable ({e})"));
                    complete = false;
                    if by_isbn {
                        self.isbn_store_error = true;
                    }
                }
                Ok(mut rows) => {
                    if rows.is_empty() {
                        self.notes.push(format!("{store}: no exact ebook match"));
                    }
                    let n = rows.len();
                    rows.retain(|r| {
                        known(&r.title)
                            && (!has_local_authors || !author_tokens(&r.authors).is_empty())
                            && (identity(&r.title, &r.authors, title, &authors)
                                || (has_orig
                                    && identity(&r.title, &r.authors, orig_title, &orig_authors)))
                    });
                    if rows.len() != n {
                        self.notes.push(format!(
                            "{store} edition conflicts with the book title or authors"
                        ));
                        complete = false;
                    }
                    matches.extend(rows);
                }
            }
        }
        Ok((matches, complete))
    }
    fn score(
        &self,
        kind: &str,
        key: &str,
        rows: &[Edition],
    ) -> (bool, bool, usize, bool, usize, u8, bool, bool) {
        let labelled = kind == "isbn" && self.evidence.labelled.contains(key);
        let confirmed_ebook = rows.iter().any(|r| !r.needs_ebook_evidence);
        let store_count = rows
            .iter()
            .map(|r| r.source.as_str())
            .collect::<BTreeSet<_>>()
            .len();
        let ev_title = norm(&self.evidence.title);
        let orig_title = norm(self.original["title"].as_str().unwrap_or(""));
        let exact_title = rows.iter().any(|r| {
            let t = norm(&r.title);
            (!ev_title.is_empty() && t == ev_title) || (!orig_title.is_empty() && t == orig_title)
        });
        let local_authors = {
            let mut set = author_tokens(&self.evidence.authors);
            set.extend(author_tokens(&strings(&self.original["authors"])));
            set
        };
        let author_overlap = rows
            .iter()
            .map(|r| {
                author_tokens(&r.authors)
                    .intersection(&local_authors)
                    .count()
            })
            .max()
            .unwrap_or(0);
        let has_day = rows.iter().any(|r| r.pubdate.len() == 10);
        let has_pub = rows.iter().any(|r| !r.publisher.is_empty());
        let has_cover = rows.iter().any(|r| !r.covers.is_empty());
        let completeness = u8::from(has_day) + u8::from(has_pub) + u8::from(has_cover);
        let is_isbn = kind == "isbn";
        let matches_existing = self.original["identifiers"]
            .as_object()
            .into_iter()
            .flatten()
            .any(|(k, v)| {
                let lower = k.to_ascii_lowercase();
                let Some(val) = v.as_str() else {
                    return false;
                };
                if kind == "isbn" {
                    (lower == "isbn" || kindle_key(&lower)) && crate::edition::isbn(val) == key
                } else {
                    kindle_key(&lower) && crate::edition::asin(val) == key
                }
            });
        (
            labelled,
            confirmed_ebook,
            store_count,
            exact_title,
            author_overlap,
            completeness,
            is_isbn,
            matches_existing,
        )
    }
    fn resolve(&mut self) -> Result<(String, String, Vec<Edition>, bool), String> {
        const MAX_ISBNS: usize = 8;
        const MAX_ASINS: usize = 4;
        let e = self.evidence;
        let mut found: Vec<(String, String, Vec<Edition>, bool)> = vec![];
        let mut queried_isbns = BTreeSet::new();

        // 1. Test copyright-page ebook-labelled ISBNs first.
        for key in e.labelled.iter().take(MAX_ISBNS) {
            queried_isbns.insert(key.clone());
            let (rows, cand_complete) = self.query(key, &STORES, true)?;
            if !rows.is_empty() {
                found.push(("isbn".to_owned(), key.clone(), rows, cand_complete));
            }
        }

        // 2. If none matched, test all remaining ISBNs (from OPF, copyright
        //    pages, and library metadata) and let the stores filter ebook vs print.
        if found.is_empty() {
            for key in &e.isbns {
                if queried_isbns.len() >= MAX_ISBNS {
                    break;
                }
                if !queried_isbns.insert(key.clone()) {
                    continue;
                }
                let (rows, cand_complete) = self.query(key, &STORES, true)?;
                if rows.iter().any(|r| !r.needs_ebook_evidence) {
                    found.push(("isbn".to_owned(), key.clone(), rows, cand_complete));
                }
            }
        }

        // 3. If no ISBN verified (and either there were no ISBNs or no ISBN
        //    store lookup failed with an error), test candidate ASINs on Amazon Kindle.
        if found.is_empty() && (queried_isbns.is_empty() || !self.isbn_store_error) {
            for key in e.asins.iter().take(MAX_ASINS) {
                let (mut rows, mut cand_complete) = self.query(key, &["Amazon Kindle"], false)?;
                if !e.labelled.is_empty() {
                    rows.retain(|r| {
                        r.listed_isbn.is_empty() || e.labelled.contains(&r.listed_isbn)
                    });
                }
                if !rows.is_empty() {
                    let mut name = "amazon";
                    let mut value = key.clone();
                    let linked = rows
                        .iter()
                        .filter_map(|r| {
                            (!r.listed_isbn.is_empty()).then_some(r.listed_isbn.clone())
                        })
                        .collect::<BTreeSet<_>>();
                    if linked.len() == 1 {
                        let number = linked.first().unwrap();
                        if e.labelled.contains(number) {
                            name = "isbn";
                            value = number.clone();
                        } else if !queried_isbns.contains(number) {
                            let (confirm, confirm_complete) = self.query(
                                number,
                                &["Apple Books", "Google Books", "Barnes & Noble"],
                                true,
                            )?;
                            if confirm.iter().any(|r| !r.needs_ebook_evidence) {
                                name = "isbn";
                                value = number.clone();
                                cand_complete &= confirm_complete;
                                rows.extend(confirm);
                            }
                        }
                    }
                    found.push((name.into(), value, rows, cand_complete));
                }
            }
        }

        if found.is_empty() {
            return Err("no verified ebook edition".into());
        }
        let best_idx = (0..found.len())
            .max_by(|&a, &b| {
                self.score(&found[a].0, &found[a].1, &found[a].2)
                    .cmp(&self.score(&found[b].0, &found[b].1, &found[b].2))
            })
            .unwrap();
        let multi = found.len() > 1;
        let (k, v, mut rows, cand_complete) = found.swap_remove(best_idx);
        if multi {
            self.notes.push(format!(
                "Multiple ebook editions matched; selected closest match ({k}:{v})"
            ));
        }
        rows.sort_by_key(|r| {
            STORES
                .iter()
                .position(|s| *s == r.source)
                .unwrap_or(STORES.len())
        });
        let complete = cand_complete
            && rows
                .iter()
                .all(|r| !r.incomplete && (!r.publisher.is_empty() || !r.pubdate.is_empty()));
        Ok((k, v, rows, complete))
    }
}
fn series_key(s: &str) -> String {
    let n = norm(s);
    n.strip_suffix(" series").unwrap_or(&n).to_owned()
}

fn preferred(
    rows: &[Edition],
    stores: &[&str],
    field: &str,
    val: impl Fn(&Edition) -> String,
    notes: &mut Vec<String>,
) -> (Option<String>, bool) {
    let key = |v: &str| {
        if field == "authors" {
            return bindery_catalogue::split_authors(v)
                .iter()
                .map(|a| norm(a))
                .collect::<Vec<_>>()
                .join("\u{1f}");
        }
        if field == "series" {
            series_key(v)
        } else {
            norm(v)
        }
    };
    let all = rows
        .iter()
        .map(|r| (r.source.as_str(), val(r)))
        .filter(|(_, v)| !v.is_empty())
        .collect::<Vec<_>>();
    for &source in stores {
        let values = all
            .iter()
            .filter(|(s, _)| *s == source)
            .map(|(_, v)| v)
            .collect::<Vec<_>>();
        if let Some(first) = values.first() {
            let k = key(first);
            if values.iter().any(|v| key(v) != k) {
                notes.push(format!("{source} has conflicting {field} values"));
                continue;
            }
            if all.iter().any(|(_, v)| key(v) != k) {
                notes.push(format!("Listings disagree on {field}; used {source}"));
            }
            return (Some((*first).clone()), false);
        }
    }
    (None, !all.is_empty())
}
fn day(rows: &[Edition], notes: &mut Vec<String>) -> Option<String> {
    let mut valid = Vec::new();
    for source in STORES {
        let dates = rows
            .iter()
            .filter(|r| r.source == source && !r.pubdate.is_empty())
            .map(|r| r.pubdate.as_str())
            .collect::<BTreeSet<_>>();
        let Some(&date) = dates.iter().max_by_key(|v| v.len()) else {
            continue;
        };
        let full = match date.len() {
            4 => format!("{date}-01-01"),
            7 => format!("{date}-01"),
            10 => date.to_string(),
            _ => String::new(),
        };
        if NaiveDate::parse_from_str(&full, "%Y-%m-%d")
            .ok()
            .is_none_or(|d| d.format("%Y-%m-%d").to_string() != full)
        {
            notes.push(format!(
                "{source} supplied an invalid ebook publication date"
            ));
            continue;
        }
        if dates
            .iter()
            .any(|v| !matches!(v.len(), 4 | 7 | 10) || !date.starts_with(v))
        {
            notes.push(format!("{source} has conflicting ebook publication dates"));
            continue;
        }
        valid.push((source, date));
    }
    if let Some(&(source, date)) = valid
        .iter()
        .filter(|(_, d)| d.len() == 10)
        .min_by_key(|(_, d)| *d)
    {
        if valid.iter().any(|(_, d)| !date.starts_with(d)) {
            notes.push(format!(
                "Store publication dates differ; used earliest from {source} ({date})"
            ));
        }
        return Some(date.into());
    }
    let mut prefix = String::new();
    for (source, date) in valid {
        if prefix.starts_with(date) {
            continue;
        }
        if !date.starts_with(&prefix) {
            notes.push(format!(
                "{source} date disagrees with the higher-ranked listing"
            ));
            continue;
        }
        prefix = date.into();
    }
    notes.push("Ebook publication day unresolved".into());
    None
}
fn flatten_inline(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn book_state(original: &Value, evidence: &Evidence, wipe: bool) -> String {
    let mut lines = Vec::new();
    if !wipe {
        let orig_title = flatten_inline(&previous(original, "title"));
        if known(&orig_title) {
            lines.push(format!("Existing library title: {orig_title}"));
        }
        let orig_authors = flatten_inline(&previous(original, "authors"));
        if known(&orig_authors) {
            lines.push(format!("Existing library authors: {orig_authors}"));
        }
        let orig_publisher = flatten_inline(&previous(original, "publisher"));
        if known(&orig_publisher) {
            lines.push(format!("Existing library publisher: {orig_publisher}"));
        }
    }
    let file_title = flatten_inline(&evidence.title);
    if known(&file_title) {
        lines.push(format!("Ebook file title: {file_title}"));
    }
    let file_authors = flatten_inline(&bindery_formats::join_authors(&evidence.authors));
    if known(&file_authors) {
        lines.push(format!("Ebook file authors: {file_authors}"));
    }
    lines.join("\n")
}

struct Candidate<'a> {
    store: &'a str,
    value: String,
    store_count: usize,
}

fn collect_candidates<'a>(
    rows: &[Edition],
    stores: &[&'a str],
    field: &str,
    val: impl Fn(&Edition) -> String,
) -> (Vec<Candidate<'a>>, Vec<String>) {
    let mut out: Vec<Candidate<'a>> = Vec::new();
    let mut conflict_notes = Vec::new();
    for &source in stores {
        let values: Vec<String> = rows
            .iter()
            .filter(|r| r.source == source)
            .map(&val)
            .filter(|v| !v.trim().is_empty())
            .collect();
        let Some(first) = values.first() else {
            continue;
        };
        let key = norm(first);
        if values.iter().any(|v| norm(v) != key) {
            conflict_notes.push(format!("{source} has conflicting {field} values"));
            continue;
        }
        let trimmed = first.trim();
        if let Some(existing) = out.iter_mut().find(|c| c.value.trim() == trimmed) {
            existing.store_count += 1;
        } else {
            out.push(Candidate {
                store: source,
                value: first.clone(),
                store_count: 1,
            });
        }
    }
    (out, conflict_notes)
}

fn resolve_with_decider(
    decider: &mut dyn Decider,
    state: &str,
    field: &str,
    existing: Option<&str>,
    candidates: &[Candidate<'_>],
    notes: &mut Vec<String>,
) -> Option<String> {
    if candidates.len() > 1 {
        let question = if field == "title" {
            "Which candidate is the cleanest canonical bibliographic book title (without marketing blurbs, promotional subtitles, edition tags, or corrupted characters)?"
        } else {
            "Which candidate is the actual book publisher or imprint (preferring the real imprint over parent conglomerates, generic labels, or distributor tags like '+ ORM')?"
        };
        let mut options: Vec<(&str, &str)> = candidates
            .iter()
            .map(|c| (c.store, c.value.as_str()))
            .collect();
        let prev_publisher = (field == "publisher")
            .then_some(existing)
            .flatten()
            .filter(|prev| !candidates.iter().any(|c| c.value.trim() == prev.trim()));
        if let Some(prev) = prev_publisher {
            options.push(("Keep existing publisher", prev));
        }
        match decider.choose(state, question, &options) {
            Ok(Some((idx, prob)))
                if idx < options.len()
                    && prob.is_finite()
                    && (CONFIDENCE_THRESHOLD..=1.0).contains(&prob) =>
            {
                let pct = (prob * 100.0).round() as u32;
                if idx < candidates.len() {
                    notes.push(format!(
                        "Local decision model chose {field} from {} ({pct}%)",
                        candidates[idx].store
                    ));
                    return Some(candidates[idx].value.clone());
                }
                if let Some(prev) = prev_publisher {
                    notes.push(format!(
                        "Local decision model kept existing publisher ({pct}%)"
                    ));
                    return Some(prev.to_owned());
                }
            }
            Ok(_) => {}
            Err(e) => {
                notes.push(format!(
                    "Local decision model failed on {field} ({e}); used store precedence"
                ));
            }
        }
        return None;
    }

    if field == "title"
        && let Some(prev) = existing
        && let Some(cand) = candidates.first()
        && cand.store_count == 1
        && cand.value.chars().count() > prev.chars().count() + 20
        && norm(&cand.value) != norm(prev)
    {
        let question = "Should we keep the existing library title or replace it with the longer store title? Prefer a clean canonical bibliographic title and reject marketing blurbs or promotional subtitles.";
        let options = [
            ("Keep existing title", prev),
            (cand.store, cand.value.as_str()),
        ];
        match decider.choose(state, question, &options) {
            Ok(Some((0, prob)))
                if prob.is_finite() && (CONFIDENCE_THRESHOLD..=1.0).contains(&prob) =>
            {
                let pct = (prob * 100.0).round() as u32;
                notes.push(format!(
                    "Local decision model chose existing title ({pct}%)"
                ));
                return Some(prev.to_owned());
            }
            Ok(Some((1, prob)))
                if prob.is_finite() && (CONFIDENCE_THRESHOLD..=1.0).contains(&prob) =>
            {
                let pct = (prob * 100.0).round() as u32;
                notes.push(format!(
                    "Local decision model chose title from {} ({pct}%)",
                    cand.store
                ));
                return Some(cand.value.clone());
            }
            Ok(_) => {}
            Err(e) => {
                notes.push(format!(
                    "Local decision model failed on title ({e}); used store precedence"
                ));
            }
        }
    }
    None
}

fn is_mixed_case(s: &str) -> bool {
    s.chars().any(char::is_uppercase) && s.chars().any(char::is_lowercase)
}

pub(crate) fn fields<S: Sources>(
    original: &Value,
    e: &Evidence,
    wipe: bool,
    stop: &AtomicBool,
    notes: &mut Vec<String>,
    sources: &mut S,
    mut decider: Option<&mut (dyn Decider + '_)>,
) -> Result<(Fields, Vec<Edition>), String> {
    let (id, key, rows, complete) = Verification {
        original,
        evidence: e,
        sources,
        stop,
        notes,
        isbn_store_error: false,
    }
    .resolve()?;
    let state = decider.as_ref().map(|_| book_state(original, e, wipe));
    let mut out = Fields::new();
    for (column, name, stores) in [
        ("title", "title", &STORES[..]),
        ("authors", "authors", &STORES[..]),
        ("publisher", "publisher", &PUBLISHER_STORES[..]),
        ("languages", "language", &STORES[..]),
        ("series", "series", &SERIES_STORES[..]),
    ] {
        let book_authors = if name == "publisher" {
            let mut all_authors = strings(&original["authors"]);
            all_authors.extend(e.authors.iter().cloned());
            for r in &rows {
                all_authors.extend(r.authors.iter().cloned());
            }
            if let Some(verified) = out.get("authors") {
                all_authors.push(verified.clone());
            }
            author_tokens(&all_authors)
        } else {
            BTreeSet::new()
        };
        let filter_author_pub = name == "publisher"
            && rows
                .iter()
                .any(|r| known(&r.publisher) && !is_author_publisher(&r.publisher, &book_authors));
        let extract = |r: &Edition| match name {
            "title" => r.title.clone(),
            "authors" => bindery_formats::join_authors(&r.authors),
            "publisher" => {
                if filter_author_pub && is_author_publisher(&r.publisher, &book_authors) {
                    String::new()
                } else {
                    r.publisher.clone()
                }
            }
            "language" => r.language.clone(),
            _ => r.series.clone(),
        };
        let decided = if matches!(name, "title" | "publisher")
            && let (Some(d), Some(st)) = (decider.as_deref_mut(), state.as_deref())
        {
            if stop.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            let (candidates, conflict_notes) = collect_candidates(&rows, stores, name, extract);
            let existing = (!wipe).then(|| previous(original, column)).filter(|prev| {
                known(prev) && (name != "publisher" || !is_author_publisher(prev, &book_authors))
            });
            let preserve_mixed_title = name == "title"
                && existing.as_deref().is_some_and(|prev| {
                    is_mixed_case(prev) && {
                        let prev_norm = norm(prev);
                        candidates.iter().all(|c| norm(&c.value) == prev_norm)
                    }
                });
            if preserve_mixed_title {
                None
            } else {
                let choice =
                    resolve_with_decider(d, st, name, existing.as_deref(), &candidates, notes);
                if choice.is_some() {
                    notes.extend(conflict_notes);
                }
                choice
            }
        } else {
            None
        };
        if let Some(v) = decided {
            out.insert(column.into(), v);
            continue;
        }
        let (value, conflict) = preferred(&rows, stores, name, extract, notes);
        if let Some(v) = value {
            out.insert(column.into(), v);
        } else if wipe && complete && !conflict && !matches!(column, "title" | "authors") {
            out.insert(column.into(), String::new());
        }
    }
    if !wipe && let Some(new_title) = out.get("title") {
        let prev = previous(original, "title");
        if known(&prev) && is_mixed_case(&prev) && norm(new_title) == norm(&prev) {
            out.remove("title");
        }
    }
    if let Some(series) = out.get("series").cloned() {
        if series.is_empty() {
            out.insert("series_index".into(), "1".into());
        } else {
            let target = series_key(&series);
            let same = rows
                .iter()
                .filter(|r| !r.series.is_empty() && series_key(&r.series) == target)
                .cloned()
                .collect::<Vec<_>>();
            let (num, _) = preferred(
                &same,
                &SERIES_STORES,
                "number",
                |r| r.number.map(|n| n.to_string()).unwrap_or_default(),
                notes,
            );
            if let Some(n) = num {
                out.insert("series_index".into(), n);
            } else if previous(original, "series") != series {
                out.remove("series");
                notes.push("Series position unconfirmed; calibre requires a number".into());
            }
        }
    }
    if rows.iter().any(|r| !r.pubdate.is_empty()) {
        if let Some(date) = day(&rows, notes)
            && !previous(original, "pubdate").starts_with(&date)
        {
            out.insert("pubdate".into(), format!("{date}T12:00:00+00:00"));
        }
    } else if wipe && complete && !previous(original, "pubdate").starts_with("0101-") {
        out.insert("pubdate".into(), "0101-01-01T00:00:00+00:00".into());
    }
    let mut ids = if wipe {
        BTreeMap::new()
    } else {
        original["identifiers"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(k, _)| {
                let lower = k.to_ascii_lowercase();
                lower != "isbn" && !kindle_key(&lower)
            })
            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
            .collect()
    };
    ids.insert(id, key);
    let formatted_ids = ids
        .iter()
        .map(|(k, v)| format!("{k}:{v}"))
        .collect::<Vec<_>>()
        .join(", ");
    let serialized_ids = if ids.values().any(|v| v.contains(',')) {
        serde_json::to_string(&ids).unwrap_or_else(|_| formatted_ids.clone())
    } else {
        formatted_ids.clone()
    };
    if previous(original, "identifiers") != formatted_ids {
        out.insert("identifiers".into(), serialized_ids);
    }
    if wipe {
        for (k, v) in [("comments", ""), ("rating", "0"), ("tags", "")] {
            out.insert(k.into(), v.into());
        }
    }
    let title = out
        .get("title")
        .cloned()
        .unwrap_or_else(|| previous(original, "title"));
    let lang = out
        .get("languages")
        .map(String::as_str)
        .unwrap_or_else(|| {
            original["languages"]
                .get(0)
                .and_then(Value::as_str)
                .unwrap_or("")
        })
        .split(',')
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    out.insert(
        "title_sort".into(),
        bindery_catalogue::title_sort_for_language(&title, lang),
    );
    out.retain(|k, v| previous(original, k) != *v);
    Ok((out, rows))
}
