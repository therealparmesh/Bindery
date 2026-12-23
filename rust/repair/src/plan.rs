//! Edition verification, source precedence, publication precision, and destructive-field rules.
use crate::{
    Edition, Sources,
    edition::{Evidence, kindle_key, known, norm},
};
use chrono::NaiveDate;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::{AtomicBool, Ordering},
};

pub(crate) const STORES: [&str; 3] = ["Google Books", "Amazon Kindle", "Barnes & Noble"];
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
    let names = |ns: &[String]| {
        ns.iter()
            .flat_map(|a| bindery_catalogue::split_authors(a))
            .filter(|a| known(a))
            .map(|a| {
                let s = norm(&a);
                let mut p = s.split_whitespace().collect::<Vec<_>>();
                p.sort_unstable();
                p.join(" ")
            })
            .collect::<BTreeSet<_>>()
    };
    let a = names(authors);
    let b = names(local_authors);
    a.is_empty() || b.is_empty() || !a.is_disjoint(&b)
}
struct Verification<'a, S> {
    original: &'a Value,
    evidence: &'a Evidence,
    sources: &'a mut S,
    stop: &'a AtomicBool,
    notes: &'a mut Vec<String>,
    complete: bool,
}
impl<S: Sources> Verification<'_, S> {
    fn query(&mut self, key: &str, stores: &[&str], by_isbn: bool) -> Result<Vec<Edition>, String> {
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
        let mut matches = vec![];
        for &store in stores {
            if self.stop.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            match self.sources.lookup(store, key, by_isbn) {
                Err(e) => {
                    self.notes.push(format!("{store} unavailable ({e})"));
                    self.complete = false;
                }
                Ok(mut rows) => {
                    if rows.is_empty() {
                        self.notes.push(format!("{store}: no exact ebook match"));
                    }
                    let n = rows.len();
                    rows.retain(|r| {
                        known(&r.title)
                            && (identity(&r.title, &r.authors, title, &authors)
                                || (has_orig
                                    && identity(&r.title, &r.authors, orig_title, &orig_authors)))
                    });
                    if rows.len() != n {
                        self.notes.push(format!(
                            "{store} edition conflicts with the book title or authors"
                        ));
                        self.complete = false;
                    }
                    matches.extend(rows);
                }
            }
        }
        Ok(matches)
    }
    fn resolve(&mut self) -> Result<(String, String, Vec<Edition>, bool), String> {
        let e = self.evidence;
        if e.labelled.len() > 1 {
            return Err("multiple ebook ISBNs on the copyright pages".into());
        }
        let candidates = if e.labelled.is_empty() {
            &e.isbns
        } else {
            &e.labelled
        };
        if candidates.len() > 3 {
            return Err("too many possible ISBNs".into());
        }
        let mut found = vec![];
        for key in candidates {
            let rows = self.query(key, &STORES, true)?;
            if !rows.is_empty()
                && (e.labelled.contains(key) || rows.iter().any(|r| !r.needs_ebook_evidence))
            {
                found.push(("isbn".to_owned(), key.clone(), rows));
            }
        }
        if found.len() > 1 || !found.is_empty() && candidates.len() > 1 && !self.complete {
            return Err("ambiguous ebook ISBNs".into());
        }
        if found.is_empty() && e.asins.len() == 1 && (candidates.is_empty() || self.complete) {
            let key = e.asins.first().unwrap();
            let mut rows = self.query(key, &[STORES[1]], false)?;
            if !e.labelled.is_empty() {
                rows.retain(|r| r.listed_isbn.is_empty() || e.labelled.contains(&r.listed_isbn));
            }
            if !rows.is_empty() {
                let mut name = "amazon";
                let mut value = key.clone();
                let linked = rows
                    .iter()
                    .filter_map(|r| (!r.listed_isbn.is_empty()).then_some(r.listed_isbn.clone()))
                    .collect::<BTreeSet<_>>();
                if linked.len() == 1 {
                    let number = linked.first().unwrap();
                    if e.labelled.contains(number) {
                        name = "isbn";
                        value = number.clone();
                    } else {
                        let confirm = self.query(number, &[STORES[0], STORES[2]], true)?;
                        if !confirm.is_empty() {
                            name = "isbn";
                            value = number.clone();
                            rows.extend(confirm);
                        }
                    }
                }
                found.push((name.into(), value, rows));
            }
        }
        let (k, v, mut rows) = found.pop().ok_or("no verified ebook edition")?;
        rows.sort_by_key(|r| STORES.iter().position(|s| *s == r.source).unwrap_or(3));
        let complete = self.complete
            && rows
                .iter()
                .all(|r| !r.publisher.is_empty() || !r.pubdate.is_empty());
        Ok((k, v, rows, complete))
    }
}
fn series_key(s: &str) -> String {
    let n = norm(s);
    n.strip_suffix(" series").unwrap_or(&n).to_owned()
}

fn preferred(
    rows: &[Edition],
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
    for source in STORES {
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
    let mut prefix = String::new();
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
        if prefix.starts_with(date) {
            continue;
        }
        if !date.starts_with(&prefix) {
            notes.push(format!(
                "{source} date disagrees with the higher-ranked listing"
            ));
            continue;
        }
        if date.len() == 10 {
            if rows
                .iter()
                .any(|r| !r.pubdate.is_empty() && !date.starts_with(&r.pubdate))
            {
                notes.push(format!(
                    "Store publication dates differ; used {source} ({date})"
                ));
            }
            return Some(date.into());
        }
        prefix = date.into();
    }
    notes.push("Ebook publication day unresolved".into());
    None
}
pub(crate) fn fields<S: Sources>(
    original: &Value,
    e: &Evidence,
    wipe: bool,
    stop: &AtomicBool,
    notes: &mut Vec<String>,
    sources: &mut S,
) -> Result<(Fields, Vec<Edition>), String> {
    let (id, key, rows, complete) = Verification {
        original,
        evidence: e,
        sources,
        stop,
        notes,
        complete: true,
    }
    .resolve()?;
    let mut out = Fields::new();
    for (column, name) in [
        ("title", "title"),
        ("authors", "authors"),
        ("publisher", "publisher"),
        ("languages", "language"),
        ("series", "series"),
    ] {
        let (value, conflict) = preferred(
            &rows,
            name,
            |r| match name {
                "title" => r.title.clone(),
                "authors" => bindery_formats::join_authors(&r.authors),
                "publisher" => r.publisher.clone(),
                "language" => r.language.clone(),
                _ => r.series.clone(),
            },
            notes,
        );
        if let Some(v) = value {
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
    out.insert(
        "identifiers".into(),
        ids.into_iter()
            .map(|(k, v)| format!("{k}:{v}"))
            .collect::<Vec<_>>()
            .join(", "),
    );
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
