//! Editions and ranking used by the built-in identify sources (calibre 9.20).
use crate::{BookMetadata, Lookup, Providers};
use serde_json::Value;
use std::{
    cmp::{Ordering, Reverse},
    collections::{HashMap, HashSet},
    path::Path,
};
use unicode_normalization::UnicodeNormalization;

#[derive(Default)]
pub(crate) struct IdentifyPreferences {
    pub global: Value,
    pub sources: HashMap<String, Value>,
    pub ui_language: String,
}

pub(crate) struct Candidate {
    pub book: BookMetadata,
    pub cached_cover: bool,
}

impl Providers {
    pub(crate) fn identify_preferences(&self) -> IdentifyPreferences {
        let sources = ["Google", "Amazon.com", "Edelweiss"]
            .into_iter()
            .map(|name| {
                (
                    name.to_owned(),
                    self.prefs(Path::new(&format!("metadata_sources/{name}.json"))),
                )
            })
            .collect();
        let preferences = self.prefs(Path::new("global.py.json"));
        let ui_language = std::env::var("CALIBRE_OVERRIDE_LANG")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| preferences["language"].as_str().map(str::to_owned))
            .or_else(|| {
                ["LC_ALL", "LC_MESSAGES", "LANG"]
                    .iter()
                    .find_map(|k| std::env::var(k).ok().filter(|s| !s.is_empty()))
            })
            .unwrap_or_else(|| "en".into());
        IdentifyPreferences {
            sources,
            global: self.prefs(Path::new("metadata_sources/global.json")),
            ui_language,
        }
    }
}

fn field<'a>(b: &'a BookMetadata, key: &str) -> &'a str {
    b.values.get(key).map(String::as_str).unwrap_or("")
}
fn parts(b: &BookMetadata, key: &str) -> Vec<String> {
    let value = field(b, key);
    if key == "authors" {
        crate::metadata::split_authors_escaped(value)
    } else {
        value
            .split(", ")
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    }
}

fn lang(s: &str) -> String {
    crate::canonical_language(s, &['_', '-', '.', ','])
        .map(str::to_owned)
        .unwrap_or_else(|| {
            s.trim()
                .split(['_', '-', '.', ','])
                .next()
                .unwrap_or("")
                .trim()
                .to_lowercase()
        })
}

fn cleaned_title(title: &str) -> String {
    let lower = title.trim().to_lowercase();
    let without_suffix = if lower.ends_with(')') {
        lower.split_once('(').map(|(s, _)| s).unwrap_or(&lower)
    } else {
        &lower
    };
    let mut words = without_suffix.split_whitespace().collect::<Vec<_>>();
    if words.len() > 1 && matches!(words[0], "the" | "a" | "an" | "of" | "and") {
        words.remove(0);
    }
    words.join(" ")
}
fn complete(name: &str, b: &BookMetadata) -> bool {
    let mut needed = vec![
        "title",
        "authors",
        "tags",
        "pubdate",
        "comments",
        "publisher",
    ];
    if name != "Edelweiss" {
        needed.push("languages");
    }
    if name != "Google" {
        needed.push("rating");
    }
    if name == "Amazon.com" {
        needed.push("series");
    }
    let own = match name {
        "Google" => b.identifiers.contains_key("google"),
        "Amazon.com" => b
            .identifiers
            .keys()
            .any(|k| k == "amazon" || k.starts_with("amazon_")),
        _ => b.identifiers.contains_key("edelweiss"),
    };
    own && (name == "Amazon.com" || b.identifiers.contains_key("isbn"))
        && needed.into_iter().all(|k| !field(b, k).is_empty())
}

struct Scored {
    base: [bool; 5],
    comment_len: usize,
    ordinal: usize,
    data: BookMetadata,
}
impl Scored {
    fn new(q: &Lookup, name: &str, item: Candidate, ordinal: usize, ui_lang: &str) -> Self {
        let mut data = item.book;
        if let Some(value) = data.values.get_mut("languages") {
            *value = lang(value);
        }
        let language = field(&data, "languages");
        let base = [
            !q.identifiers
                .iter()
                .any(|(k, v)| data.identifiers.get(k) == Some(v)),
            name == "Google" || !item.cached_cover,
            !complete(name, &data),
            !language.is_empty() && language != "und" && language != ui_lang,
            q.title.is_empty() || cleaned_title(&q.title) != cleaned_title(field(&data, "title")),
        ];
        Self {
            base,
            comment_len: field(&data, "comments").trim().chars().count(),
            ordinal,
            data,
        }
    }
    fn sort_key(&self) -> ([bool; 5], Reverse<usize>, usize) {
        (self.base, Reverse(self.comment_len), self.ordinal)
    }
    fn compare(&self, o: &Self) -> Ordering {
        self.sort_key().cmp(&o.sort_key())
    }
}

struct Edition {
    book: BookMetadata,
    rank: f64,
    source: String,
}
fn grouped(items: Vec<Edition>, prefs: &Value) -> Edition {
    let first = &items[0];
    let mut book = BookMetadata::default();
    for (key, longest) in [
        ("title", false),
        ("authors", true),
        ("publisher", false),
        ("tags", !prefs["fewer_tags"].as_bool().unwrap_or(true)),
        ("series", true),
        ("languages", false),
        ("comments", true),
    ] {
        let mut best = None;
        for e in &items {
            let value = field(&e.book, key);
            if value.is_empty()
                || matches!(
                    (key, value),
                    ("title" | "authors", "Unknown") | ("languages", "und")
                )
            {
                continue;
            }
            let len = if matches!(key, "authors" | "tags") {
                parts(&e.book, key).len()
            } else {
                value.chars().count()
            };
            if best.is_none_or(|(n, _)| if longest { len > n } else { len < n }) {
                best = Some((len, &e.book))
            }
        }
        if let Some((_, b)) = best {
            book.insert(key, field(b, key).into());
            if key == "series" {
                book.insert(
                    "series_index",
                    b.values
                        .get("series_index")
                        .cloned()
                        .unwrap_or_else(|| "1".into()),
                );
            }
        }
    }
    let ratings: Vec<_> = items
        .iter()
        .filter_map(|e| field(&e.book, "rating").parse::<f64>().ok())
        .filter(|v| *v > 0. && *v <= 5.)
        .collect();
    if !ratings.is_empty() {
        book.insert(
            "rating",
            (ratings.iter().sum::<f64>() / ratings.len() as f64)
                .round_ties_even()
                .to_string(),
        );
    }
    if let Some(date) = items
        .iter()
        .map(|e| field(&e.book, "pubdate"))
        .filter(|s| !s.is_empty())
        .min_by_key(|s| date_sort(s))
    {
        book.insert("pubdate", date.to_owned());
    }
    for item in &items {
        for (k, v) in &item.book.identifiers {
            book.identifiers
                .entry(k.clone())
                .or_insert_with(|| v.clone());
        }
    }
    Edition {
        rank: items.iter().map(|s| s.rank).sum::<f64>() / (items.len() as f64),
        source: first.source.clone(),
        book,
    }
}
fn date_sort(s: &str) -> (i64, String) {
    use chrono::{DateTime, NaiveDate};
    let trimmed = s.trim();
    let t = DateTime::parse_from_rfc3339(trimmed)
        .ok()
        .map(|d| d.timestamp())
        .or_else(|| {
            ["%Y-%m-%d", "%B %e, %Y", "%b %e, %Y", "%m/%d/%Y"]
                .iter()
                .find_map(|fmt| NaiveDate::parse_from_str(trimmed, fmt).ok())
                .or_else(|| {
                    if trimmed.len() == 7
                        && trimmed.is_ascii()
                        && trimmed.as_bytes()[4] == b'-'
                        && trimmed[..4].bytes().all(|b| b.is_ascii_digit())
                        && trimmed[5..7].bytes().all(|b| b.is_ascii_digit())
                    {
                        let y: i32 = trimmed[..4].parse().ok()?;
                        let m: u32 = trimmed[5..7].parse().ok()?;
                        NaiveDate::from_ymd_opt(y, m, 1)
                    } else if trimmed.len() == 4 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
                        let y: i32 = trimmed.parse().ok()?;
                        NaiveDate::from_ymd_opt(y, 1, 1)
                    } else {
                        None
                    }
                })
                .and_then(|d| d.and_hms_opt(0, 0, 0))
                .map(|d| d.and_utc().timestamp())
        });
    (t.unwrap_or(i64::MAX), s.to_string())
}
fn key(b: &BookMetadata, lower: bool) -> (String, Vec<String>) {
    let fold = |s: &str| {
        if lower {
            s.to_lowercase()
        } else {
            s.to_string()
        }
    };
    (
        fold(field(b, "title")),
        parts(b, "authors").iter().map(|s| fold(s)).collect(),
    )
}

pub(crate) fn identify_editions(
    q: &Lookup,
    results: Vec<(String, Vec<Candidate>)>,
    prefs: &IdentifyPreferences,
) -> Vec<BookMetadata> {
    let mut pools: Vec<(String, Vec<Edition>)> = vec![];
    let mut without = Vec::new();
    let mut ui_lang = lang(&prefs.ui_language);
    if ui_lang.is_empty() || ui_lang == "c" || ui_lang == "posix" {
        ui_lang = "eng".to_string();
    }
    for (source, books) in results {
        let mut scored: Vec<_> = books
            .into_iter()
            .enumerate()
            .map(|(i, b)| Scored::new(q, &source, b, i, &ui_lang))
            .collect();
        scored.sort_by(Scored::compare);
        let mut seen = HashSet::new();
        for (rank, mut data) in scored
            .into_iter()
            .map(|s| s.data)
            .filter(|b| seen.insert(key(b, false)))
            .enumerate()
        {
            if let Some(fields) = prefs
                .sources
                .get(&source)
                .and_then(|v| v["ignore_fields"].as_array())
            {
                for f in fields.iter().filter_map(Value::as_str) {
                    if f == "series" {
                        data.values.remove("series_index");
                    }
                    if f == "isbn" {
                        data.identifiers.remove("isbn");
                    } else {
                        data.values.remove(f);
                    }
                }
            }
            if source != "Google"
                && prefs.global["txt_comments"] == true
                && let Some(comment) = data.values.get_mut("comments")
            {
                *comment = crate::identify_map::plain_comments(comment);
            }
            let isbn = data.identifiers.get("isbn").cloned().unwrap_or_default();
            let edition = Edition {
                book: data,
                rank: rank as f64,
                source: source.clone(),
            };
            if isbn.is_empty() {
                without.push(edition);
                continue;
            }
            if let Some((_, group)) = pools.iter_mut().find(|(id, _)| *id == isbn) {
                if !group.iter().any(|s| s.source == source) {
                    group.push(edition);
                }
            } else {
                pools.push((isbn, vec![edition]));
            }
        }
    }
    let isbn_sources: HashSet<_> = pools
        .iter()
        .flat_map(|(_, g)| g.iter().map(|e| e.source.clone()))
        .collect();
    let mut combined: Vec<_> = pools
        .into_iter()
        .map(|(_, g)| grouped(g, &prefs.global))
        .collect();
    combined.sort_by(|a, b| a.rank.total_cmp(&b.rank));
    without.sort_by(|a, b| a.rank.total_cmp(&b.rank));
    let mut seen = HashSet::new();
    combined.extend(without.into_iter().filter(|e| {
        (!isbn_sources.contains(&e.source) || e.source == "Amazon.com")
            && (prefs.global["keep_dups"] == true || seen.insert(e.source.clone()))
    }));
    let mut groups: Vec<Vec<Edition>> = Vec::new();
    for e in combined {
        let k = key(&e.book, true);
        if let Some(g) = groups.iter_mut().find(|g| key(&g[0].book, true) == k) {
            g.push(e)
        } else {
            groups.push(vec![e])
        }
    }
    let mut final_editions: Vec<_> = groups
        .into_iter()
        .filter_map(|mut g| {
            if g.len() == 1 {
                g.pop()
            } else {
                Some(grouped(g, &prefs.global))
            }
        })
        .collect();
    final_editions.sort_by(|a, b| a.rank.total_cmp(&b.rank));
    final_editions
        .into_iter()
        .map(|mut e| {
            for k in ["title", "authors", "publisher", "comments", "tags"] {
                if let Some(v) = e.book.values.get_mut(k) {
                    *v = v.nfc().collect();
                }
            }
            crate::identify_map::finish(&mut e.book, &prefs.global);
            e.book
        })
        .collect()
}

#[derive(Clone, Debug, Default)]
pub struct ApplyPreferences {
    pub ignored: HashSet<String>,
    pub append_comments: bool,
}
impl Providers {
    pub fn desktop_apply_preferences(&self) -> ApplyPreferences {
        let prefs = self.prefs(Path::new("metadata_sources/global.json"));
        ApplyPreferences {
            ignored: prefs["ignore_fields"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|s| !s.contains(':'))
                .map(str::to_owned)
                .collect(),
            append_comments: prefs["append_comments"] == true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate_with_comment(title: &str, comment_len: usize) -> Candidate {
        let mut book = BookMetadata::default();
        book.insert("title", title.to_owned());
        book.insert("authors", "A. Reader".to_owned());
        if comment_len > 0 {
            book.insert("comments", "x".repeat(comment_len));
        }
        Candidate {
            book,
            cached_cover: false,
        }
    }

    #[test]
    fn scored_compare_is_strict_total_order_and_sorts_large_lists() {
        let query = Lookup {
            title: "Night Harbor".into(),
            authors: "A. Reader".into(),
            ..Default::default()
        };
        // Includes the previously cyclic triples [100, 0, 200] and [100, 109, 119]
        // plus >25 total candidates to exercise driftsort (>20 elements).
        let lengths = [
            100, 0, 200, 100, 109, 119, 0, 50, 55, 60, 100, 109, 119, 200, 0, 1, 10, 11, 12, 99,
            100, 101, 109, 110, 119, 120, 250, 0, 300, 150,
        ];
        assert!(lengths.len() > 25);

        let scored: Vec<Scored> = lengths
            .iter()
            .enumerate()
            .map(|(i, &len)| {
                let title = if i % 7 == 0 {
                    "Other Book"
                } else {
                    "Night Harbor"
                };
                Scored::new(
                    &query,
                    "Google",
                    candidate_with_comment(title, len),
                    i,
                    "eng",
                )
            })
            .collect();

        // Exhaustively verify reflexivity, antisymmetry, and transitivity across all triples.
        for a in &scored {
            assert_eq!(a.compare(a), Ordering::Equal);
            for b in &scored {
                let ab = a.compare(b);
                let ba = b.compare(a);
                assert_eq!(ab, ba.reverse());
                for c in &scored {
                    let bc = b.compare(c);
                    let ac = a.compare(c);
                    if ab != Ordering::Greater && bc != Ordering::Greater {
                        assert_ne!(ac, Ordering::Greater);
                    }
                    if ab == Ordering::Less && bc == Ordering::Less {
                        assert_eq!(ac, Ordering::Less);
                    }
                }
            }
        }

        // Sorting >25 candidates must not panic and must rank non-empty/longer comments first.
        let mut sorted = scored;
        sorted.sort_by(Scored::compare);
        for pair in sorted.windows(2) {
            assert_ne!(pair[0].compare(&pair[1]), Ordering::Greater);
        }

        // Verify identify_editions end-to-end with >25 unique candidates including
        // [100, 0, 200] and [100, 109, 119].
        let candidates: Vec<Candidate> = lengths
            .iter()
            .enumerate()
            .map(|(i, &len)| {
                let mut c = candidate_with_comment(&format!("Edition {i}"), len);
                c.book
                    .identifiers
                    .insert("google".into(), format!("vol-{i}"));
                c.book
                    .identifiers
                    .insert("isbn".into(), format!("9780000000{i:03}"));
                c
            })
            .collect();
        let editions = identify_editions(
            &query,
            vec![("Google".into(), candidates)],
            &IdentifyPreferences::default(),
        );
        assert_eq!(editions.len(), lengths.len());
        assert_eq!(editions[0].values["comments"].len(), 300);
        // Comment lengths must be non-increasing across all returned editions.
        let returned_lens: Vec<usize> = editions
            .iter()
            .map(|b| b.values.get("comments").map_or(0, String::len))
            .collect();
        assert!(returned_lens.windows(2).all(|w| w[0] >= w[1]));
        // Empty-comment editions sort after all commented editions.
        let first_empty = returned_lens.iter().position(|&n| n == 0).unwrap();
        assert!(returned_lens[first_empty..].iter().all(|&n| n == 0));
    }

    #[test]
    fn lang_normalizes_trimmed_case_insensitive_names_and_codes() {
        assert_eq!(lang("english"), "eng");
        assert_eq!(lang(" English "), "eng");
        assert_eq!(lang(" en "), "eng");
        assert_eq!(lang(" en-US "), "eng");
        assert_eq!(lang("FRENCH"), "fra");
    }
}
