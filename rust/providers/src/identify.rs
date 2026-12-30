//! Editions and ranking used by the built-in identify sources (calibre 9.21).
use crate::{BookMetadata, Lookup, Providers};
use serde_json::Value;
use std::{
    cmp::{Ordering, Reverse},
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
};
use unicode_normalization::UnicodeNormalization;
use url::Url;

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

fn is_posix_locale(candidate: &str) -> bool {
    let base = candidate.split(['.', '@']).next().unwrap_or("").trim();
    base.eq_ignore_ascii_case("c") || base.eq_ignore_ascii_case("posix")
}

fn is_valid_locale_env(candidate: &str) -> bool {
    let base = candidate.split(['.', '@']).next().unwrap_or("").trim();
    if base.is_empty() || is_posix_locale(candidate) {
        return false;
    }
    // Accept standard POSIX full language names (e.g. `LANG=german`, `LANG=french`)
    // when there are no subtags.
    if !base.contains(['_', '-'])
        && base.len() >= 4
        && base.bytes().all(|b| b.is_ascii_alphabetic())
        && isolang::Language::from_name_lowercase(&base.to_ascii_lowercase()).is_some()
    {
        return true;
    }
    // Require a strictly lowercase 2- or 3-letter ISO-639-1/3 primary tag (plus legacy
    // `iw`/`in`/`ji`/`mo`) and valid BCP-47/POSIX subtags so encoding-only `LC_CTYPE`
    // values (`UTF-8`, `ISO-8859-1`, `Mac`, `mac`, `PT-154`, `MS-ANSI`, `HZ-GB`) never
    // shadow `LANG`.
    let mut parts = base.split(['_', '-']);
    let primary = parts.next().unwrap_or("");
    if !(2..=3).contains(&primary.len()) || !primary.bytes().all(|b| b.is_ascii_lowercase()) {
        return false;
    }
    let primary_ok = matches!(primary, "iw" | "in" | "ji" | "mo")
        || isolang::Language::from_639_1(primary).is_some()
        || isolang::Language::from_639_3(primary).is_some();
    if !primary_ok {
        return false;
    }
    for subtag in parts {
        let bytes = subtag.as_bytes();
        let valid_subtag = match bytes.len() {
            2..=4 if bytes.iter().all(u8::is_ascii_alphabetic) => true,
            3 if bytes.iter().all(u8::is_ascii_digit) => true,
            4 if bytes[0].is_ascii_digit() && bytes.iter().all(u8::is_ascii_alphanumeric) => true,
            5..=8 if bytes.iter().all(u8::is_ascii_alphanumeric) => true,
            _ => false,
        };
        if !valid_subtag {
            return false;
        }
    }
    true
}

fn resolve_ui_language(
    override_lang: Option<&str>,
    pref_lang: Option<&str>,
    env_lookup: impl Fn(&str) -> Option<String>,
) -> String {
    override_lang
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            pref_lang
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .or_else(|| {
            ["LANGUAGE", "LC_ALL", "LC_CTYPE", "LC_MESSAGES", "LANG"]
                .iter()
                .find_map(|k| {
                    let val = env_lookup(k)?;
                    let trimmed = val.trim();
                    if trimmed.is_empty() {
                        return None;
                    }
                    let candidate = if *k == "LANGUAGE" {
                        trimmed.split(':').next()?.trim()
                    } else {
                        trimmed
                    };
                    // Explicit POSIX/C overrides (e.g. `LC_ALL=C`, `LC_ALL=C.UTF-8`,
                    // `LC_MESSAGES=POSIX`) must stop the lookup and select English rather
                    // than falling through to `LANG`.
                    if is_posix_locale(candidate) {
                        return Some("en".to_owned());
                    }
                    is_valid_locale_env(candidate).then(|| candidate.to_owned())
                })
        })
        .unwrap_or_else(|| "en".into())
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
        let override_lang = std::env::var("CALIBRE_OVERRIDE_LANG").ok();
        let ui_language = resolve_ui_language(
            override_lang.as_deref(),
            preferences["language"].as_str(),
            |k| std::env::var(k).ok(),
        );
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
    if is_posix_locale(s) {
        return "eng".to_owned();
    }
    crate::canonical_language(s, &['_', '-', '.', ',', '@'])
        .unwrap_or("eng")
        .to_owned()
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
    if name == "Edelweiss" {
        needed.push("rating");
    } else {
        needed.push("languages");
    }
    if name == "Amazon.com" {
        needed.push("rating");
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

fn comments_band(comment_len: usize) -> i64 {
    if comment_len == 0 {
        -1
    } else {
        (comment_len as f64).log(1.1).floor() as i64
    }
}

fn is_amazon_id_key(k: &str) -> bool {
    let lower = k.to_ascii_lowercase();
    matches!(lower.as_str(), "asin" | "mobi-asin" | "amazon")
        || lower
            .strip_prefix("amazon_")
            .is_some_and(|r| crate::listings::amazon_suffix(r).is_some())
}

fn identifiers_match(
    query: &BTreeMap<String, String>,
    candidate: &BTreeMap<String, String>,
) -> bool {
    for (qk, qv) in query {
        let qk_lower = qk.to_ascii_lowercase();
        if qk_lower == "isbn" {
            if let Some(q_isbn) = crate::metadata::normalize_isbn(qv)
                && candidate.iter().any(|(ck, cv)| {
                    ck.eq_ignore_ascii_case("isbn")
                        && crate::metadata::normalize_isbn(cv).as_deref() == Some(q_isbn.as_str())
                })
            {
                return true;
            }
        } else if is_amazon_id_key(&qk_lower) {
            if let Some(q_asin) = crate::listings::asin(qv)
                && candidate.iter().any(|(ck, cv)| {
                    is_amazon_id_key(ck)
                        && crate::listings::asin(cv).as_deref() == Some(q_asin.as_str())
                })
            {
                return true;
            }
        } else if candidate
            .iter()
            .any(|(ck, cv)| ck.eq_ignore_ascii_case(&qk_lower) && cv.trim() == qv.trim())
        {
            return true;
        }
    }
    false
}

struct Scored {
    base: [bool; 5],
    comments_band: i64,
    ordinal: usize,
    data: BookMetadata,
}
impl Scored {
    fn new(q: &Lookup, name: &str, item: Candidate, ordinal: usize, ui_lang: &str) -> Self {
        let mut data = item.book;
        if let Some(value) = data.values.get_mut("languages") {
            *value = crate::canonical_languages(value);
        }
        let langs: Vec<&str> = field(&data, "languages")
            .split(", ")
            .filter(|s| !s.is_empty() && *s != "und")
            .collect();
        let base = [
            !identifiers_match(&q.identifiers, &data.identifiers),
            name == "Google" || !item.cached_cover,
            !complete(name, &data),
            !langs.is_empty() && !langs.contains(&ui_lang),
            q.title.is_empty() || cleaned_title(&q.title) != cleaned_title(field(&data, "title")),
        ];
        Self {
            base,
            comments_band: comments_band(field(&data, "comments").trim().chars().count()),
            ordinal,
            data,
        }
    }
    fn sort_key(&self) -> ([bool; 5], Reverse<i64>, usize) {
        (self.base, Reverse(self.comments_band), self.ordinal)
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
        let rounded = (ratings.iter().sum::<f64>() / ratings.len() as f64).round_ties_even();
        if rounded > 0.0 {
            book.insert("rating", rounded.to_string());
        }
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
            if k == "isbn" {
                if book
                    .identifiers
                    .get("isbn")
                    .is_none_or(|existing| v.len() > existing.len())
                {
                    book.identifiers.insert(k.clone(), v.clone());
                }
            } else {
                book.identifiers
                    .entry(k.clone())
                    .or_insert_with(|| v.clone());
            }
        }
    }
    Edition {
        rank: items.iter().map(|s| s.rank).sum::<f64>() / (items.len() as f64),
        source: first.source.clone(),
        book,
    }
}
fn date_sort(s: &str) -> (u8, i64, String) {
    use chrono::NaiveDate;
    let trimmed = s.trim();
    if let Some(iso) = crate::parse_iso_date(trimmed) {
        let parsed = match iso.len() {
            10 => NaiveDate::parse_from_str(&iso, "%Y-%m-%d")
                .ok()
                .map(|d| (0u8, d)),
            7 => crate::parse_year_or_month(&iso)
                .and_then(|(y, m)| NaiveDate::from_ymd_opt(y, m?, 1))
                .map(|d| (1u8, d)),
            4 => crate::parse_year_or_month(&iso)
                .and_then(|(y, _)| NaiveDate::from_ymd_opt(y, 1, 1))
                .map(|d| (2u8, d)),
            _ => None,
        };
        if let Some((precision, date)) = parsed
            && let Some(dt) = date.and_hms_opt(0, 0, 0)
        {
            return (precision, dt.and_utc().timestamp(), s.to_owned());
        }
    }
    (3, i64::MAX, s.to_owned())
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
    let ui_lang = lang(&prefs.ui_language);
    for (source, books) in results {
        let ignored_for_source = prefs
            .sources
            .get(&source)
            .and_then(|v| v["ignore_fields"].as_array());
        let ignore_cover = ignored_for_source.is_some_and(|fields| {
            fields
                .iter()
                .filter_map(Value::as_str)
                .any(|f| f.trim().eq_ignore_ascii_case("cover"))
        });
        let mut scored: Vec<_> = books
            .into_iter()
            .enumerate()
            .map(|(i, mut b)| {
                if ignore_cover {
                    b.cached_cover = false;
                }
                Scored::new(q, &source, b, i, &ui_lang)
            })
            .collect();
        scored.sort_by(Scored::compare);
        let mut seen = HashSet::new();
        for (rank, mut data) in scored
            .into_iter()
            .map(|s| s.data)
            .filter(|b| seen.insert(key(b, false)))
            .enumerate()
        {
            if let Some(fields) = ignored_for_source {
                for raw in fields.iter().filter_map(Value::as_str) {
                    let f = raw.trim();
                    if f.eq_ignore_ascii_case("series") {
                        data.values.remove("series");
                        data.values.remove("series_index");
                    } else if f.eq_ignore_ascii_case("cover") {
                        data.cover = None;
                    } else if f.eq_ignore_ascii_case("identifiers") {
                        data.identifiers.clear();
                    } else if let Some((prefix, rest)) = f.split_once(':') {
                        if prefix.eq_ignore_ascii_case("identifier") {
                            let scheme = rest.trim();
                            if scheme == "*" {
                                data.identifiers.clear();
                            } else if !scheme.is_empty() {
                                data.identifiers
                                    .retain(|k, _| !k.eq_ignore_ascii_case(scheme));
                            }
                        }
                    } else if f.eq_ignore_ascii_case("isbn") {
                        data.identifiers.remove("isbn");
                    } else {
                        data.values.remove(&f.to_ascii_lowercase());
                    }
                }
            }
            if source != "Google"
                && prefs.global["txt_comments"] == true
                && let Some(comment) = data.values.get_mut("comments")
            {
                *comment = crate::identify_map::plain_comments(comment);
            }
            let isbn = data
                .identifiers
                .get("isbn")
                .map(|s| crate::metadata::normalize_isbn(s).unwrap_or_else(|| s.clone()))
                .unwrap_or_default();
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
        .map(|g| grouped(g, &prefs.global))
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
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .filter_map(|s| {
                    if let Some((prefix, rest)) = s.split_once(':') {
                        if prefix.eq_ignore_ascii_case("identifier") {
                            let scheme = rest.trim();
                            return (!scheme.is_empty())
                                .then(|| format!("identifier:{}", scheme.to_ascii_lowercase()));
                        }
                        None
                    } else {
                        Some(s.to_ascii_lowercase())
                    }
                })
                .collect(),
            append_comments: prefs["append_comments"] == true,
        }
    }
}

fn percent_encode_id(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for byte in s.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(char::from(byte));
        } else {
            use std::fmt::Write;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

fn is_uri_or_url_key(key: &str) -> bool {
    key.strip_prefix("uri")
        .or_else(|| key.strip_prefix("url"))
        .is_some_and(|rest| rest.bytes().all(|b| b.is_ascii_digit()))
}

fn decode_identifier_url(val: &str) -> Option<String> {
    for (prefix, scheme) in [
        ("https://", "https://"),
        ("https|//", "https://"),
        ("http://", "http://"),
        ("http|//", "http://"),
    ] {
        if let Some((head, body)) = val.split_at_checked(prefix.len())
            && head.eq_ignore_ascii_case(prefix)
        {
            return Some(format!("{scheme}{}", body.replace('|', ",")));
        }
    }
    None
}

fn check_issn(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter_map(|c| match c {
            '0'..='9' => Some(c),
            'x' | 'X' => Some('X'),
            _ => None,
        })
        .collect();
    let bytes = cleaned.as_bytes();
    if bytes.len() != 8 || bytes.iter().all(|&b| b == b'0') {
        return None;
    }
    let mut sum: u32 = 0;
    for (i, &b) in bytes[..7].iter().enumerate() {
        if !b.is_ascii_digit() {
            return None;
        }
        sum += (8 - i as u32) * u32::from(b - b'0');
    }
    let check = (11 - (sum % 11)) % 11;
    let expected = if check == 10 {
        b'X'
    } else {
        b'0' + check as u8
    };
    (bytes[7] == expected).then_some(cleaned)
}

fn url_display_name(parsed: &Url) -> String {
    if !parsed.authority().is_empty() {
        parsed.authority().to_owned()
    } else {
        parsed.path().to_owned()
    }
}

fn push_id_url(
    out: &mut Vec<(String, String, String)>,
    name: Option<String>,
    id_type: &str,
    raw_url: String,
) -> bool {
    if let Ok(parsed) = Url::parse(&raw_url)
        && matches!(parsed.scheme(), "http" | "https")
    {
        let label = name.unwrap_or_else(|| url_display_name(&parsed));
        out.push((label, id_type.to_owned(), parsed.to_string()));
        return true;
    }
    false
}

fn apply_link_rules(
    out: &mut Vec<(String, String, String)>,
    rules: Option<&Value>,
    id_type: &str,
    val: &str,
    encoded: &str,
) -> bool {
    let Some(entries) = rules.and_then(Value::as_array) else {
        return false;
    };
    let mut added = false;
    for entry in entries {
        let Some(pair) = entry.as_array() else {
            continue;
        };
        let (Some(name), Some(template)) = (
            pair.first().and_then(Value::as_str).map(str::trim),
            pair.get(1).and_then(Value::as_str).map(str::trim),
        ) else {
            continue;
        };
        if name.is_empty() || template.is_empty() {
            continue;
        }
        let expanded = template
            .replace("{id}", encoded)
            .replace("{id_unquoted}", val);
        if push_id_url(out, Some(name.to_owned()), id_type, expanded) {
            added = true;
        }
    }
    added
}

fn amazon_book_url(
    normalized: &BTreeMap<String, &str>,
    amazon_prefs: &Value,
) -> Option<(String, String, String, String)> {
    let mut found: Option<(&str, &str, &str)> = None;
    for (key, &val) in normalized {
        if matches!(key.as_str(), "amazon" | "asin") {
            found = Some((key.as_str(), "com", val));
            break;
        }
        if let Some(region) = key.strip_prefix("amazon_")
            && crate::listings::amazon_suffix(region).is_some()
        {
            found = Some((key.as_str(), region, val));
            break;
        }
    }
    if found.is_none()
        && amazon_prefs["use_mobi_asin"].as_bool().unwrap_or(false)
        && let Some(&val) = normalized.get("mobi-asin")
        && crate::listings::asin(val).is_some()
    {
        let region = amazon_prefs["domain"]
            .as_str()
            .filter(|r| crate::listings::amazon_suffix(r).is_some())
            .unwrap_or("com");
        found = Some(("mobi-asin", region, val));
    }
    let (matched_key, region, val) = found?;
    let suffix = crate::listings::amazon_suffix(region)?;
    let encoded = percent_encode_id(val);
    let (name, id_type) = if region == "com" {
        ("Amazon.com".to_owned(), "amazon".to_owned())
    } else {
        (format!("Amazon.{region}"), format!("amazon_{region}"))
    };
    Some((
        matched_key.to_owned(),
        name,
        id_type,
        format!("https://www.amazon.{suffix}/dp/{encoded}"),
    ))
}

fn urls_from_identifiers_with_prefs(
    ids: &BTreeMap<String, String>,
    id_link_rules: &Value,
    amazon_prefs: &Value,
) -> Vec<(String, String, String)> {
    let mut normalized: BTreeMap<String, &str> = BTreeMap::new();
    for (raw_key, raw_val) in ids {
        let key = raw_key.trim().to_ascii_lowercase();
        let val = raw_val.trim();
        if !key.is_empty() && !val.is_empty() {
            normalized.insert(key, val);
        }
    }
    let mut amazon_match = amazon_book_url(&normalized, amazon_prefs);
    let mut out = Vec::new();
    for (key, &val) in &normalized {
        let decoded_val = val.replace('|', ",");
        let decoded_encoded = percent_encode_id(&decoded_val);
        let encoded = percent_encode_id(val);
        let custom_added = apply_link_rules(
            &mut out,
            id_link_rules.get(key.as_str()),
            key,
            &decoded_val,
            &decoded_encoded,
        );
        let builtin_added = if let Some((_, name, id_type, raw_url)) =
            amazon_match.take_if(|(matched_key, ..)| matched_key == key)
        {
            push_id_url(&mut out, Some(name), &id_type, raw_url)
        } else {
            let builtin = match key.as_str() {
                "isbn" => Some((
                    Some(val.to_owned()),
                    format!("https://www.worldcat.org/isbn/{encoded}"),
                )),
                "google" => Some((
                    Some("Google".to_owned()),
                    format!("https://books.google.com/books?id={encoded}"),
                )),
                "doi" => Some((
                    Some("DOI".to_owned()),
                    format!("https://dx.doi.org/{decoded_val}"),
                )),
                "arxiv" => Some((
                    Some("arXiv".to_owned()),
                    format!("https://arxiv.org/abs/{encoded}"),
                )),
                "oclc" => Some((
                    Some("OCLC".to_owned()),
                    format!("https://www.worldcat.org/oclc/{encoded}"),
                )),
                "issn" => check_issn(val).map(|issn| {
                    let url = format!("https://www.worldcat.org/issn/{issn}");
                    (Some(issn), url)
                }),
                "edelweiss" => Some((
                    Some("Edelweiss".to_owned()),
                    format!("https://www.edelweiss.plus/#sku={encoded}&page=1"),
                )),
                "goodreads" => Some((
                    Some("Goodreads".to_owned()),
                    format!("https://www.goodreads.com/book/show/{encoded}"),
                )),
                other if is_uri_or_url_key(other) => {
                    decode_identifier_url(val).map(|candidate| (None, candidate))
                }
                "http" | "https" if val.starts_with("//") => {
                    Some((None, format!("{key}:{}", val.replace('|', ","))))
                }
                _ => None,
            };
            builtin.is_some_and(|(name, raw_url)| push_id_url(&mut out, name, key, raw_url))
        };
        if !custom_added
            && !builtin_added
            && let Some(raw_url) = decode_identifier_url(val)
        {
            push_id_url(&mut out, None, key, raw_url);
        }
        apply_link_rules(
            &mut out,
            id_link_rules.get("*"),
            key,
            &decoded_val,
            &decoded_encoded,
        );
    }
    out
}

fn urls_from_identifiers_in_dir(
    ids: &BTreeMap<String, String>,
    config_dir: Option<&Path>,
) -> Vec<(String, String, String)> {
    let rules = config_dir
        .and_then(|dir| {
            crate::preferences::read_json_object(&dir.join("metadata_sources/global.json")).ok()
        })
        .and_then(|mut map| map.remove("id_link_rules"))
        .unwrap_or(Value::Null);
    let amazon_prefs = config_dir
        .and_then(|dir| {
            crate::preferences::read_json_object(&dir.join("metadata_sources/Amazon.com.json")).ok()
        })
        .map(Value::Object)
        .unwrap_or(Value::Null);
    urls_from_identifiers_with_prefs(ids, &rules, &amazon_prefs)
}

/// Convert book identifiers into clickable `(display_name, id_type, url)` tuples,
/// reading Calibre's `metadata_sources/global.json` `id_link_rules` and
/// `metadata_sources/Amazon.com.json` preferences alongside built-in templates.
pub fn urls_from_identifiers(ids: &BTreeMap<String, String>) -> Vec<(String, String, String)> {
    urls_from_identifiers_in_dir(ids, crate::config::config_dir().as_deref())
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
        // Comment bands must be non-increasing across all returned editions.
        let returned_lens: Vec<usize> = editions
            .iter()
            .map(|b| b.values.get("comments").map_or(0, String::len))
            .collect();
        let returned_bands: Vec<i64> = returned_lens.iter().map(|&n| comments_band(n)).collect();
        assert!(returned_bands.windows(2).all(|w| w[0] >= w[1]));
        // Empty-comment editions sort after all commented editions.
        let first_empty = returned_lens.iter().position(|&n| n == 0).unwrap();
        assert!(returned_lens[first_empty..].iter().all(|&n| n == 0));
    }

    #[test]
    fn scored_comments_band_preserves_source_relevance_within_band() {
        assert_eq!(comments_band(0), -1);
        assert_eq!(comments_band(1), 0);
        assert_eq!(comments_band(100), 48);
        assert_eq!(comments_band(105), 48);
        assert_eq!(comments_band(110), 49);

        let query = Lookup {
            title: "Night Harbor".into(),
            authors: "A. Reader".into(),
            ..Default::default()
        };
        // 100 chars at ordinal 0 and 105 chars at ordinal 1 share band 48 -> ordinal 0 wins.
        let rel0_100 = Scored::new(
            &query,
            "Google",
            candidate_with_comment("Night Harbor", 100),
            0,
            "eng",
        );
        let rel1_105 = Scored::new(
            &query,
            "Google",
            candidate_with_comment("Night Harbor", 105),
            1,
            "eng",
        );
        assert_eq!(rel0_100.compare(&rel1_105), Ordering::Less);

        // 110 chars at ordinal 1 is band 49 > band 48 -> beats 100 chars at ordinal 0.
        let rel1_110 = Scored::new(
            &query,
            "Google",
            candidate_with_comment("Night Harbor", 110),
            1,
            "eng",
        );
        assert_eq!(rel1_110.compare(&rel0_100), Ordering::Less);

        // Non-empty 1-char comment (band 0) beats empty comment (band -1) even at worse ordinal.
        let rel0_empty = Scored::new(
            &query,
            "Google",
            candidate_with_comment("Night Harbor", 0),
            0,
            "eng",
        );
        let rel1_one = Scored::new(
            &query,
            "Google",
            candidate_with_comment("Night Harbor", 1),
            1,
            "eng",
        );
        assert_eq!(rel1_one.compare(&rel0_empty), Ordering::Less);
    }

    #[test]
    fn lang_normalizes_trimmed_case_insensitive_names_and_codes() {
        assert_eq!(lang("english"), "eng");
        assert_eq!(lang(" English "), "eng");
        assert_eq!(lang(" en "), "eng");
        assert_eq!(lang(" en-US "), "eng");
        assert_eq!(lang("FRENCH"), "fra");
    }

    #[test]
    fn complete_matches_fields_populated_by_each_source() {
        // Edelweiss populates title, authors, tags, pubdate, comments, publisher, rating, isbn, edelweiss (no languages).
        let mut edelweiss = BookMetadata::default();
        for (k, v) in [
            ("title", "Night Harbor"),
            ("authors", "A. Reader"),
            ("tags", "Fiction"),
            ("pubdate", "2024-05-14"),
            ("comments", "A story."),
            ("publisher", "Sail Press"),
        ] {
            edelweiss.insert(k, v.into());
        }
        edelweiss
            .identifiers
            .insert("edelweiss".into(), "SKU1".into());
        edelweiss
            .identifiers
            .insert("isbn".into(), "9780743273565".into());
        assert!(!complete("Edelweiss", &edelweiss));
        edelweiss.insert("rating", "0.8".into());
        assert!(complete("Edelweiss", &edelweiss));

        // Amazon.com populates languages, rating, and series too (ISBN optional).
        let mut amazon = BookMetadata::default();
        for (k, v) in [
            ("title", "Night Harbor"),
            ("authors", "A. Reader"),
            ("tags", "Fiction"),
            ("pubdate", "2024-05-14"),
            ("comments", "A story."),
            ("publisher", "Sail Press"),
            ("languages", "eng"),
            ("rating", "4.5"),
            ("series", "Harbor"),
        ] {
            amazon.insert(k, v.into());
        }
        amazon
            .identifiers
            .insert("amazon".into(), "B012345678".into());
        assert!(complete("Amazon.com", &amazon));

        // Google populates languages + google + isbn (no rating/series).
        let mut google = BookMetadata::default();
        for (k, v) in [
            ("title", "Night Harbor"),
            ("authors", "A. Reader"),
            ("tags", "Fiction"),
            ("pubdate", "2024-05-14"),
            ("comments", "A story."),
            ("publisher", "Sail Press"),
            ("languages", "eng"),
        ] {
            google.insert(k, v.into());
        }
        google.identifiers.insert("google".into(), "vol1".into());
        google
            .identifiers
            .insert("isbn".into(), "9780743273565".into());
        assert!(complete("Google", &google));
    }

    #[test]
    fn identify_editions_honors_ignore_fields_for_identifiers_and_cover() {
        let mut book = BookMetadata::default();
        book.insert("title", "Night Harbor".into());
        book.insert("authors", "A. Reader".into());
        book.identifiers.insert("google".into(), "vol1".into());
        book.identifiers
            .insert("isbn".into(), "9780743273565".into());
        book.identifiers.insert("oclc".into(), "12345".into());
        book.cover = Some(vec![1, 2, 3]);

        // 1. identifier:<scheme> removes only that scheme; "cover" clears cover.
        let mut prefs = IdentifyPreferences::default();
        prefs.sources.insert(
            "Google".into(),
            serde_json::json!({"ignore_fields": ["identifier:isbn", "cover"]}),
        );
        let editions = identify_editions(
            &Lookup::default(),
            vec![(
                "Google".into(),
                vec![Candidate {
                    book: book.clone(),
                    cached_cover: true,
                }],
            )],
            &prefs,
        );
        assert_eq!(editions.len(), 1);
        assert!(!editions[0].identifiers.contains_key("isbn"));
        assert_eq!(
            editions[0].identifiers.get("google").map(String::as_str),
            Some("vol1")
        );
        assert_eq!(
            editions[0].identifiers.get("oclc").map(String::as_str),
            Some("12345")
        );
        assert!(editions[0].cover.is_none());

        // 2. "identifiers" clears all identifiers.
        let mut prefs_all = IdentifyPreferences::default();
        prefs_all.sources.insert(
            "Google".into(),
            serde_json::json!({"ignore_fields": ["identifiers"]}),
        );
        let editions = identify_editions(
            &Lookup::default(),
            vec![(
                "Google".into(),
                vec![Candidate {
                    book,
                    cached_cover: false,
                }],
            )],
            &prefs_all,
        );
        assert!(editions[0].identifiers.is_empty());
    }

    #[test]
    fn desktop_apply_preferences_preserves_cover_and_identifier_entries() {
        let dir = tempfile::tempdir().unwrap();
        let providers = Providers {
            wire: std::sync::Arc::new(crate::http::DummyWire),
            cache: dir.path().join("cache"),
            config: dir.path().join("config"),
            now: std::sync::Arc::new(std::time::SystemTime::now),
            sleep: std::sync::Arc::new(|_| {}),
        };
        std::fs::create_dir_all(providers.config.join("metadata_sources")).unwrap();
        std::fs::write(
            providers.config.join("metadata_sources/global.json"),
            serde_json::json!({
                "ignore_fields": [
                    "cover",
                    "identifiers",
                    "identifier:isbn",
                    "identifier:Amazon",
                    "identifier:*",
                    "identifier:",
                    "other:junk",
                    "tags"
                ],
                "append_comments": true
            })
            .to_string(),
        )
        .unwrap();
        let prefs = providers.desktop_apply_preferences();
        assert!(prefs.append_comments);
        assert!(prefs.ignored.contains("cover"));
        assert!(prefs.ignored.contains("identifiers"));
        assert!(prefs.ignored.contains("tags"));
        assert!(prefs.ignored.contains("identifier:isbn"));
        assert!(prefs.ignored.contains("identifier:amazon"));
        assert!(prefs.ignored.contains("identifier:*"));
        assert!(!prefs.ignored.contains("other:junk"));
        assert!(!prefs.ignored.contains("identifier:"));
    }

    #[test]
    fn urls_from_identifiers_supports_builtins_and_custom_id_link_rules() {
        let ids = BTreeMap::from([
            ("isbn".into(), "9780743273565".into()),
            ("amazon".into(), "B012345678".into()),
            ("google".into(), "harbor123".into()),
            ("doi".into(), "10.1000/182".into()),
            ("arxiv".into(), "2401.12345".into()),
            ("oclc".into(), "123456".into()),
            ("issn".into(), "0378-5955".into()),
            ("edelweiss".into(), "SKU123".into()),
            ("goodreads".into(), "12345".into()),
            ("uri".into(), "https|//example.com/book".into()),
            ("url".into(), "javascript:alert(1)".into()),
        ]);
        let urls = urls_from_identifiers_with_prefs(&ids, &Value::Null, &Value::Null);
        let by_type: HashMap<&str, (&str, &str)> = urls
            .iter()
            .map(|(name, kind, url)| (kind.as_str(), (name.as_str(), url.as_str())))
            .collect();
        assert_eq!(
            by_type["isbn"],
            (
                "9780743273565",
                "https://www.worldcat.org/isbn/9780743273565"
            )
        );
        assert_eq!(
            by_type["amazon"],
            ("Amazon.com", "https://www.amazon.com/dp/B012345678")
        );
        assert_eq!(
            by_type["google"],
            ("Google", "https://books.google.com/books?id=harbor123")
        );
        assert_eq!(by_type["doi"], ("DOI", "https://dx.doi.org/10.1000/182"));
        assert_eq!(
            by_type["arxiv"],
            ("arXiv", "https://arxiv.org/abs/2401.12345")
        );
        assert_eq!(
            by_type["oclc"],
            ("OCLC", "https://www.worldcat.org/oclc/123456")
        );
        assert_eq!(
            by_type["issn"],
            ("03785955", "https://www.worldcat.org/issn/03785955")
        );
        assert_eq!(
            by_type["edelweiss"],
            ("Edelweiss", "https://www.edelweiss.plus/#sku=SKU123&page=1")
        );
        assert_eq!(
            by_type["goodreads"],
            ("Goodreads", "https://www.goodreads.com/book/show/12345")
        );
        assert_eq!(by_type["uri"], ("example.com", "https://example.com/book"));
        assert!(!by_type.contains_key("url"));

        // Regional Amazon identifiers emit Calibre-compatible (name, id_type, url) tuples.
        assert_eq!(
            urls_from_identifiers_with_prefs(
                &BTreeMap::from([("amazon_com".into(), "B000000001".into())]),
                &Value::Null,
                &Value::Null,
            ),
            vec![(
                "Amazon.com".into(),
                "amazon".into(),
                "https://www.amazon.com/dp/B000000001".into()
            )]
        );
        assert_eq!(
            urls_from_identifiers_with_prefs(
                &BTreeMap::from([("amazon_uk".into(), "B000000002".into())]),
                &Value::Null,
                &Value::Null,
            ),
            vec![(
                "Amazon.uk".into(),
                "amazon_uk".into(),
                "https://www.amazon.co.uk/dp/B000000002".into()
            )]
        );
        assert_eq!(
            urls_from_identifiers_with_prefs(
                &BTreeMap::from([("amazon_jp".into(), "B000000003".into())]),
                &Value::Null,
                &Value::Null,
            ),
            vec![(
                "Amazon.jp".into(),
                "amazon_jp".into(),
                "https://www.amazon.co.jp/dp/B000000003".into()
            )]
        );

        // ISSN validation rejects invalid checksums/zeros and accepts X and 0 check digits.
        for (raw, expected) in [
            ("1234-5678", None),
            ("0000-0000", None),
            ("0378-59559", None),
            ("2434-561x", Some("2434561X")),
            ("2049-3630", Some("20493630")),
        ] {
            assert_eq!(check_issn(raw).as_deref(), expected, "issn {raw}");
        }
        assert!(
            urls_from_identifiers_with_prefs(
                &BTreeMap::from([("issn".into(), "1234-5678".into())]),
                &Value::Null,
                &Value::Null,
            )
            .is_empty()
        );

        // Custom id_link_rules run additively alongside built-ins and support wildcards.
        let rules = serde_json::json!({
            "isbn": [["Open Library", "https://openlibrary.org/isbn/{id}"]],
            "custom": [["Custom", "https://example.org/item?q={id}&raw={id_unquoted}"]],
            "*": [["Search", "https://search.example/{id}"]]
        });
        let small = BTreeMap::from([
            ("isbn".into(), "9780743273565".into()),
            ("custom".into(), "a b".into()),
        ]);
        let custom_urls = urls_from_identifiers_with_prefs(&small, &rules, &Value::Null);
        assert!(custom_urls.contains(&(
            "Open Library".into(),
            "isbn".into(),
            "https://openlibrary.org/isbn/9780743273565".into(),
        )));
        assert!(custom_urls.contains(&(
            "9780743273565".into(),
            "isbn".into(),
            "https://www.worldcat.org/isbn/9780743273565".into(),
        )));
        assert!(custom_urls.contains(&(
            "Custom".into(),
            "custom".into(),
            "https://example.org/item?q=a%20b&raw=a%20b".into(),
        )));
        assert!(custom_urls.contains(&(
            "Search".into(),
            "isbn".into(),
            "https://search.example/9780743273565".into(),
        )));
    }

    #[test]
    fn urls_from_identifiers_aligns_mobi_asin_multi_amazon_asin_key_and_doi_with_calibre() {
        let uuid_mobi = BTreeMap::from([(
            "mobi-asin".into(),
            "41e5f701-92f4-4c6e-8782-7320714a5f25".into(),
        )]);
        let valid_mobi = BTreeMap::from([("mobi-asin".into(), "B012345678".into())]);
        let use_mobi_com = serde_json::json!({"use_mobi_asin": true});
        let use_mobi_uk = serde_json::json!({"use_mobi_asin": true, "domain": "uk"});

        // 36-char UUID mobi-asin never emits a broken Amazon link, even with use_mobi_asin=true.
        assert!(
            urls_from_identifiers_with_prefs(&uuid_mobi, &Value::Null, &Value::Null).is_empty()
        );
        assert!(
            urls_from_identifiers_with_prefs(&uuid_mobi, &Value::Null, &use_mobi_com).is_empty()
        );

        // Valid 10-char ASIN mobi-asin is disabled by default (Calibre 9.21.0 default),
        // and honors Amazon.com.json use_mobi_asin + domain when enabled.
        assert!(
            urls_from_identifiers_with_prefs(&valid_mobi, &Value::Null, &Value::Null).is_empty()
        );
        assert_eq!(
            urls_from_identifiers_with_prefs(&valid_mobi, &Value::Null, &use_mobi_com),
            vec![(
                "Amazon.com".into(),
                "amazon".into(),
                "https://www.amazon.com/dp/B012345678".into()
            )]
        );
        assert_eq!(
            urls_from_identifiers_with_prefs(&valid_mobi, &Value::Null, &use_mobi_uk),
            vec![(
                "Amazon.uk".into(),
                "amazon_uk".into(),
                "https://www.amazon.co.uk/dp/B012345678".into()
            )]
        );

        // asin uses id_type = "amazon" matching Calibre 9.21.0.
        assert_eq!(
            urls_from_identifiers_with_prefs(
                &BTreeMap::from([("asin".into(), "B00ASIN123".into())]),
                &Value::Null,
                &Value::Null,
            ),
            vec![(
                "Amazon.com".into(),
                "amazon".into(),
                "https://www.amazon.com/dp/B00ASIN123".into()
            )]
        );

        // Multiple Amazon identifiers emit at most one Amazon URL per book.
        assert_eq!(
            urls_from_identifiers_with_prefs(
                &BTreeMap::from([
                    ("amazon".into(), "B000000001".into()),
                    ("amazon_uk".into(), "B000000002".into()),
                    ("mobi-asin".into(), "B000000003".into()),
                ]),
                &Value::Null,
                &use_mobi_uk,
            ),
            vec![(
                "Amazon.com".into(),
                "amazon".into(),
                "https://www.amazon.com/dp/B000000001".into()
            )]
        );
        assert_eq!(
            urls_from_identifiers_with_prefs(
                &BTreeMap::from([
                    ("amazon_uk".into(), "B000000002".into()),
                    ("amazon_jp".into(), "B000000003".into()),
                ]),
                &Value::Null,
                &Value::Null,
            )
            .len(),
            1
        );

        // DOI keeps `(`, `)`, `:`, `;`, and decoded `,` unencoded, matching Calibre 9.21.0.
        assert_eq!(
            urls_from_identifiers_with_prefs(
                &BTreeMap::from([("doi".into(), "10.1002/(SICI)1097:foo|bar;part=2".into())]),
                &Value::Null,
                &Value::Null,
            ),
            vec![(
                "DOI".into(),
                "doi".into(),
                "https://dx.doi.org/10.1002/(SICI)1097:foo,bar;part=2".into()
            )]
        );

        // Disk-backed config dir loads metadata_sources/Amazon.com.json for use_mobi_asin + domain.
        let dir = tempfile::tempdir().unwrap();
        let ms_dir = dir.path().join("metadata_sources");
        std::fs::create_dir_all(&ms_dir).unwrap();
        std::fs::write(
            ms_dir.join("Amazon.com.json"),
            r#"{"use_mobi_asin": true, "domain": "uk"}"#,
        )
        .unwrap();
        assert_eq!(
            urls_from_identifiers_in_dir(&valid_mobi, Some(dir.path())),
            vec![(
                "Amazon.uk".into(),
                "amazon_uk".into(),
                "https://www.amazon.co.uk/dp/B012345678".into()
            )]
        );
        assert!(urls_from_identifiers_in_dir(&uuid_mobi, Some(dir.path())).is_empty());
    }

    #[test]
    fn urls_from_identifiers_decodes_pipes_handles_numbered_uris_and_url_fallbacks() {
        let rules = serde_json::json!({
            "isbn": [["Open Library", "https://openlibrary.org/isbn/{id}"]],
            "custom": [["Custom", "https://example.org/item?q={id}&raw={id_unquoted}"]],
            "wrapped": [["Wrapped", "https://wrap.example/?u={id}"]]
        });
        let ids = BTreeMap::from([
            ("isbn".into(), "9780743273565".into()),
            ("doi".into(), "10.1000/a|b".into()),
            ("custom".into(), "a b|c".into()),
            ("wrapped".into(), "https://example.com/x|y".into()),
            ("uri".into(), "https|//example.com/p|q".into()),
            ("URI1".into(), "https|//example.com:8080/1|2".into()),
            ("url2".into(), "http://example.com/3|4".into()),
            ("URL10".into(), "HTTP|//example.com/5|6".into()),
            ("https".into(), "//example.com/scheme|body".into()),
            ("homepage".into(), "https://example.com/home|page".into()),
            ("altlink".into(), "http|//example.com/alt|link".into()),
            ("bad_js".into(), "javascript:alert(1)".into()),
            ("bad_file".into(), "file:///etc/passwd".into()),
            ("non_ascii".into(), "café|item".into()),
            ("plain".into(), "12345".into()),
        ]);
        let urls = urls_from_identifiers_with_prefs(&ids, &rules, &Value::Null);

        // Additive custom + built-in for isbn.
        assert!(urls.contains(&(
            "Open Library".into(),
            "isbn".into(),
            "https://openlibrary.org/isbn/9780743273565".into(),
        )));
        assert!(urls.contains(&(
            "9780743273565".into(),
            "isbn".into(),
            "https://www.worldcat.org/isbn/9780743273565".into(),
        )));

        // DOI decodes `|` -> `,` without `%7C` and uses dx.doi.org matching Calibre 9.21.
        assert!(urls.contains(&(
            "DOI".into(),
            "doi".into(),
            "https://dx.doi.org/10.1000/a,b".into(),
        )));

        // id_link_rules decodes `|` -> `,` for both `{id}` (percent-encoded `%2C`) and `{id_unquoted}`.
        assert!(urls.contains(&(
            "Custom".into(),
            "custom".into(),
            "https://example.org/item?q=a%20b%2Cc&raw=a%20b,c".into(),
        )));

        // Key handled by id_link_rules does not duplicate via URL-valued fallback.
        assert!(urls.contains(&(
            "Wrapped".into(),
            "wrapped".into(),
            "https://wrap.example/?u=https%3A//example.com/x%2Cy".into(),
        )));
        assert_eq!(
            urls.iter().filter(|(_, kind, _)| kind == "wrapped").count(),
            1
        );

        // ^ur[il]\d*$ (case-insensitive) decodes scheme `|` -> `:` and body `|` -> `,` and labels by host.
        assert!(urls.contains(&(
            "example.com".into(),
            "uri".into(),
            "https://example.com/p,q".into(),
        )));
        assert!(urls.contains(&(
            "example.com:8080".into(),
            "uri1".into(),
            "https://example.com:8080/1,2".into(),
        )));
        assert!(urls.contains(&(
            "example.com".into(),
            "url2".into(),
            "http://example.com/3,4".into(),
        )));
        assert!(urls.contains(&(
            "example.com".into(),
            "url10".into(),
            "http://example.com/5,6".into(),
        )));
        assert!(urls.contains(&(
            "example.com".into(),
            "https".into(),
            "https://example.com/scheme,body".into(),
        )));

        // Remaining URL-valued identifiers become links with decoded pipes.
        assert!(urls.contains(&(
            "example.com".into(),
            "homepage".into(),
            "https://example.com/home,page".into(),
        )));
        assert!(urls.contains(&(
            "example.com".into(),
            "altlink".into(),
            "http://example.com/alt,link".into(),
        )));

        // Unsafe or non-URL identifiers are excluded.
        for rejected in ["bad_js", "bad_file", "non_ascii", "plain"] {
            assert!(
                !urls.iter().any(|(_, kind, _)| kind == rejected),
                "unexpected link for {rejected}: {urls:?}"
            );
        }
    }

    #[test]
    fn identify_normalizes_multi_language_iso639_2b_ids_dates_and_single_item_ratings() {
        assert_eq!(
            crate::canonical_languages("English, French, ger, dut, chi, gre, cze, fre"),
            "eng, fra, deu, nld, zho, ell, ces"
        );
        assert!(date_sort("2024-05-14") < date_sort("2024-05"));
        assert!(date_sort("2024-05") < date_sort("2024"));
        assert!(date_sort("2024") < date_sort("TBD"));

        // ISBN-10 and ISBN-13 pool together; exact date beats year-only; multi-language preserved.
        let mut g = BookMetadata::default();
        g.insert("title", "Night Harbor".into());
        g.insert("authors", "A. Reader".into());
        g.insert("languages", "English, French".into());
        g.insert("pubdate", "2024".into());
        g.insert("tags", "Fiction, fiction, Mystery".into());
        g.identifiers.insert("isbn".into(), "0743273567".into());
        g.identifiers.insert("google".into(), "g1".into());

        let mut a = BookMetadata::default();
        a.insert("title", "Night Harbor".into());
        a.insert("authors", "A. Reader".into());
        a.insert("languages", "fre".into());
        a.insert("pubdate", "2024-05-14".into());
        a.insert("rating", "0.4".into());
        a.identifiers.insert("isbn".into(), "9780743273565".into());
        a.identifiers.insert("amazon".into(), "B012345678".into());

        let q = Lookup {
            title: "Night Harbor".into(),
            identifiers: BTreeMap::from([("mobi-asin".into(), " b012345678 ".into())]),
            ..Default::default()
        };
        let prefs = IdentifyPreferences {
            ui_language: "en".into(),
            ..Default::default()
        };
        let editions = identify_editions(
            &q,
            vec![
                (
                    "Google".into(),
                    vec![Candidate {
                        book: g,
                        cached_cover: false,
                    }],
                ),
                (
                    "Amazon.com".into(),
                    vec![Candidate {
                        book: a,
                        cached_cover: false,
                    }],
                ),
            ],
            &prefs,
        );
        assert_eq!(editions.len(), 1);
        assert_eq!(editions[0].identifiers["isbn"], "9780743273565");
        assert_eq!(editions[0].values["pubdate"], "2024-05-14");
        assert!(!editions[0].values.contains_key("rating"));
        assert_eq!(editions[0].values["tags"], "Fiction, Mystery");

        // Single-item edition without ISBN still preserves multi-language and avoids rounding 0.4 to "0".
        let mut single = BookMetadata::default();
        single.insert("title", "Solo".into());
        single.insert("authors", "Author".into());
        single.insert("languages", "English, German".into());
        single.insert("rating", "0.4".into());
        single
            .identifiers
            .insert("amazon".into(), "B099999999".into());
        let solo = identify_editions(
            &Lookup::default(),
            vec![(
                "Amazon.com".into(),
                vec![Candidate {
                    book: single,
                    cached_cover: false,
                }],
            )],
            &prefs,
        );
        assert_eq!(solo.len(), 1);
        assert_eq!(solo[0].values["languages"], "eng, deu");
        assert!(!solo[0].values.contains_key("rating"));
    }

    #[test]
    fn identify_preferences_ignores_empty_language_and_reads_language_env() {
        assert_eq!(
            resolve_ui_language(None, Some(""), |k| (k == "LANG")
                .then(|| "de_DE.UTF-8".into())),
            "de_DE.UTF-8"
        );
        assert_eq!(
            resolve_ui_language(None, Some(""), |k| match k {
                "LANGUAGE" => Some("fr:de:en".into()),
                "LANG" => Some("C".into()),
                _ => None,
            }),
            "fr"
        );
        assert_eq!(
            resolve_ui_language(None, Some("   "), |k| (k == "LC_CTYPE")
                .then(|| "ja_JP.UTF-8".into())),
            "ja_JP.UTF-8"
        );
        assert_eq!(
            resolve_ui_language(Some("es"), Some("de"), |_| Some("fr".into())),
            "es"
        );
        assert_eq!(
            resolve_ui_language(None, Some(""), |k| match k {
                "LC_CTYPE" => Some("UTF-8".into()),
                "LANG" => Some("de_DE.UTF-8".into()),
                _ => None,
            }),
            "de_DE.UTF-8"
        );
        assert_eq!(
            resolve_ui_language(None, Some(""), |k| (k == "LC_CTYPE")
                .then(|| "UTF-8".into())),
            "en"
        );
        for encoding in [
            "ISO-8859-1",
            "ISO-8859-15",
            "ISO_8859_1",
            "MAC",
            "Mac",
            "mac",
            "PT-154",
            "MS-ANSI",
            "HZ",
            "HZ-GB",
        ] {
            assert_eq!(
                resolve_ui_language(None, None, |k| match k {
                    "LC_CTYPE" => Some(encoding.into()),
                    "LANG" => Some("de_DE.UTF-8".into()),
                    _ => None,
                }),
                "de_DE.UTF-8",
                "encoding-only LC_CTYPE={encoding} must fall through to LANG"
            );
        }
        // Full language names and BCP-47 variant/extlang locales are accepted.
        for valid in ["german", "ca-ES-valencia", "de-DE-1901", "zh-cmn-Hans-CN"] {
            assert_eq!(
                resolve_ui_language(None, None, |k| (k == "LANG").then(|| valid.into())),
                valid,
                "valid locale {valid} must be accepted"
            );
        }
        assert_eq!(
            crate::canonical_language("DEU", &['_', '-', '.', '@']),
            Some("deu")
        );
        assert_eq!(
            crate::canonical_language("German", &['_', '-', '.', '@']),
            Some("deu")
        );
        // Explicit POSIX/C overrides stop env fallback rather than falling through to LANG.
        for posix in ["C", "C.UTF-8", "POSIX"] {
            assert_eq!(
                resolve_ui_language(None, None, |k| match k {
                    "LC_ALL" => Some(posix.into()),
                    "LANG" => Some("de_DE.UTF-8".into()),
                    _ => None,
                }),
                "en",
                "LC_ALL={posix} must override LANG"
            );
        }
        assert_eq!(
            resolve_ui_language(None, None, |k| match k {
                "LC_MESSAGES" => Some("C".into()),
                "LANG" => Some("de_DE.UTF-8".into()),
                _ => None,
            }),
            "en"
        );
        // Legacy ISO-639-1 codes `iw` (Hebrew) and `in` (Indonesian) are accepted.
        assert_eq!(
            resolve_ui_language(None, None, |k| (k == "LANG").then(|| "iw_IL".into())),
            "iw_IL"
        );
        assert_eq!(
            crate::canonical_language("iw_IL", &['_', '-', '.', '@']),
            Some("heb")
        );
        assert_eq!(
            resolve_ui_language(None, None, |k| (k == "LANG").then(|| "in_ID.UTF-8".into())),
            "in_ID.UTF-8"
        );
        assert_eq!(
            crate::canonical_language("in_ID.UTF-8", &['_', '-', '.', '@']),
            Some("ind")
        );
        assert_eq!(resolve_ui_language(None, Some(""), |_| None), "en");
    }
}
