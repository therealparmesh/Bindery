//! Edition verification, source precedence, publication precision, and destructive-field rules.
use crate::{
    Edition, Sources,
    decision::{CONFIDENCE_THRESHOLD, Decider},
    edition::{Evidence, kindle_key, known, norm, title_key},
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
    if known(title) && known(local) && title_key(title) != title_key(local) {
        static SEP: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(r":|\s[–—]\s").unwrap());
        let a = SEP.splitn(title, 2).collect::<Vec<_>>();
        let b = SEP.splitn(local, 2).collect::<Vec<_>>();
        if title_key(a[0]) != title_key(b[0])
            || a.len() == 2 && b.len() == 2 && title_key(a[1]) != title_key(b[1])
        {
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
        let ev_title = title_key(&self.evidence.title);
        let orig_title = title_key(self.original["title"].as_str().unwrap_or(""));
        let exact_title = rows.iter().any(|r| {
            let t = title_key(&r.title);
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
        match field {
            "title" => title_key(v),
            "series" => series_key(v),
            _ => norm(v),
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
fn clean_inline_value(value: &str) -> Option<String> {
    if !known(value) {
        return None;
    }
    let clean = value.split_whitespace().collect::<Vec<_>>().join(" ");
    (!clean.is_empty()).then_some(clean)
}

fn push_source_pair(
    lines: &mut Vec<String>,
    kind: &str,
    file_val: Option<String>,
    lib_val: Option<String>,
) {
    match (file_val, lib_val) {
        (Some(f), Some(l)) if f.eq_ignore_ascii_case(&l) => {
            lines.push(format!("File & library {kind}: {f}"));
        }
        (Some(f), Some(l)) => {
            lines.push(format!("File {kind}: {f}"));
            lines.push(format!("Library {kind}: {l}"));
        }
        (Some(f), None) => lines.push(format!("File {kind}: {f}")),
        (None, Some(l)) => lines.push(format!("Library {kind}: {l}")),
        (None, None) => {}
    }
}

fn book_state(
    original: &Value,
    evidence: &Evidence,
    wipe: bool,
    field: &str,
    id: &str,
    key: &str,
    selected: &Fields,
) -> String {
    let scheme = if id == "isbn" { "ISBN" } else { "ASIN" };
    let mut lines = vec![format!("Edition: {scheme} {key}")];
    if field != "title"
        && let Some(title) = selected.get("title").and_then(|v| clean_inline_value(v))
    {
        lines.push(format!("Title: {title}"));
    }
    let sel_authors = selected
        .get("authors")
        .and_then(|v| clean_inline_value(&bindery_formats::split_authors(v).join(", ")));
    let file_authors = clean_inline_value(&evidence.authors.join(", "));
    let lib_authors = (!wipe)
        .then(|| clean_inline_value(&strings(&original["authors"]).join(", ")))
        .flatten();
    if let Some(authors) = &sel_authors {
        lines.push(format!("Authors: {authors}"));
    }
    let extra_file_authors = file_authors.filter(|f| {
        sel_authors
            .as_deref()
            .is_none_or(|s| !f.eq_ignore_ascii_case(s))
    });
    let extra_lib_authors = lib_authors.filter(|l| {
        sel_authors
            .as_deref()
            .is_none_or(|s| !l.eq_ignore_ascii_case(s))
    });
    push_source_pair(&mut lines, "authors", extra_file_authors, extra_lib_authors);

    if field == "title" {
        let file_title = clean_inline_value(&evidence.title);
        let lib_title = (!wipe)
            .then(|| clean_inline_value(&previous(original, "title")))
            .flatten();
        push_source_pair(&mut lines, "title", file_title, lib_title);
    } else if field == "publisher" {
        let file_pub = evidence.publisher.as_deref().and_then(clean_inline_value);
        let lib_pub = (!wipe)
            .then(|| clean_inline_value(&previous(original, "publisher")))
            .flatten();
        push_source_pair(&mut lines, "publisher", file_pub, lib_pub);
    }
    lines.join("\n")
}

struct Candidate<'a> {
    stores: Vec<&'a str>,
    value: String,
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
        let normalize = if field == "title" { title_key } else { norm };
        let key = normalize(first);
        if values.iter().any(|v| normalize(v) != key) {
            conflict_notes.push(format!("{source} has conflicting {field} values"));
            continue;
        }
        let trimmed = first.trim();
        if let Some(existing) = out.iter_mut().find(|c| c.value.trim() == trimmed) {
            existing.stores.push(source);
        } else {
            out.push(Candidate {
                stores: vec![source],
                value: first.clone(),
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
    let question = if field == "title" {
        "Which is the canonical title of this edition? Keep genuine subtitles and exclude promotional text."
    } else {
        "Which imprint published this ebook edition? Prefer the specific imprint over a parent company or distributor."
    };
    let labels: Vec<_> = candidates.iter().map(|c| c.stores.join(", ")).collect();
    let mut options: Vec<_> = labels
        .iter()
        .zip(candidates)
        .map(|(label, c)| (label.as_str(), c.value.as_str()))
        .collect();
    match candidates {
        [] => return None,
        [only] => {
            let prev = existing?;
            if field != "title"
                || only.stores.len() != 1
                || only.value.chars().count() <= prev.chars().count() + 20
                || title_key(&only.value) == title_key(prev)
            {
                return None;
            }
            options.insert(0, ("Library", prev));
        }
        _ if field == "publisher" => {
            if let Some(prev) = existing
                && !candidates.iter().any(|c| c.value.trim() == prev.trim())
            {
                options.push(("Library", prev));
            }
        }
        _ => {}
    }
    let (idx, prob) = match decider.choose(state, question, &options) {
        Ok(Some(pick)) if (CONFIDENCE_THRESHOLD..=1.0).contains(&pick.1) => pick,
        Ok(_) => return None,
        Err(e) => {
            notes.push(format!(
                "Local decision model failed on {field} ({e}); used store precedence"
            ));
            return None;
        }
    };
    let &(label, value) = options.get(idx)?;
    let pct = (prob * 100.0).round() as u32;
    let choice = if candidates.len() == 1 && idx == 0 {
        "chose existing title".to_owned()
    } else if field == "publisher" && idx == candidates.len() {
        "kept existing publisher".to_owned()
    } else {
        format!("chose {field} from {label}")
    };
    notes.push(format!("Local decision model {choice} ({pct}%)"));
    Some(value.to_owned())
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
    let mut out = Fields::new();
    for (column, name, stores) in [
        ("authors", "authors", &STORES[..]),
        ("title", "title", &STORES[..]),
        ("publisher", "publisher", &PUBLISHER_STORES[..]),
        ("languages", "language", &STORES[..]),
        ("series", "series", &SERIES_STORES[..]),
    ] {
        let book_authors = if name == "publisher" {
            let mut all_authors = if wipe {
                Vec::new()
            } else {
                strings(&original["authors"])
            };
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
            && let Some(d) = decider.as_deref_mut()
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
                        let prev_norm = title_key(prev);
                        candidates.iter().all(|c| title_key(&c.value) == prev_norm)
                    }
                });
            if preserve_mixed_title {
                None
            } else {
                let state = book_state(original, e, wipe, name, &id, &key, &out);
                let choice =
                    resolve_with_decider(d, &state, name, existing.as_deref(), &candidates, notes);
                if choice.is_some() {
                    notes.extend(conflict_notes);
                }
                choice
            }
        } else {
            None
        };
        let (value, conflict) = match decided {
            Some(v) => (Some(v), false),
            None => preferred(&rows, stores, name, extract, notes),
        };
        if let Some(mut v) = value {
            // Finalize the title before the publisher decision reads it.
            if name == "title" && !wipe {
                let prev = previous(original, column);
                if known(&prev) && is_mixed_case(&prev) && title_key(&v) == title_key(&prev) {
                    v = prev;
                }
            }
            out.insert(column.into(), v);
        } else if wipe && complete && !conflict && !matches!(column, "title" | "authors") {
            out.insert(column.into(), String::new());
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
