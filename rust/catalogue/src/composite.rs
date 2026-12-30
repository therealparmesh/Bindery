//! Resolve calculated columns from one library snapshot, including references to other columns.
use crate::{Result, custom::Column, template::Context};
use serde_json::{Value, json};
use std::{cell::RefCell, collections::BTreeMap};

thread_local! {
    static ACTIVE_COMPOSITE_KEYS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

struct ActiveCompositeGuard;

impl ActiveCompositeGuard {
    fn enter(key: &str) -> Option<Self> {
        ACTIVE_COMPOSITE_KEYS.with(|active| {
            let mut active = active.borrow_mut();
            if active.iter().any(|existing| existing == key) {
                None
            } else {
                active.push(key.to_owned());
                Some(Self)
            }
        })
    }
}

impl Drop for ActiveCompositeGuard {
    fn drop(&mut self) {
        ACTIVE_COMPOSITE_KEYS.with(|active| {
            active.borrow_mut().pop();
        });
    }
}

pub(crate) fn is_active_composite(key: &str) -> bool {
    ACTIVE_COMPOSITE_KEYS.with(|active| active.borrow().iter().any(|existing| existing == key))
}

#[derive(Clone, Debug)]
struct DateFormats {
    pubdate: String,
    timestamp: String,
    last_modified: String,
}

impl DateFormats {
    fn load() -> Self {
        let tweaks = crate::preferences::read_tweaks();
        let read = |key: &str, default: &str| {
            tweaks
                .get(key)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(default)
                .to_owned()
        };
        Self {
            pubdate: read("gui_pubdate_display_format", "MMM yyyy"),
            timestamp: read("gui_timestamp_display_format", "dd MMM yyyy"),
            last_modified: read("gui_last_modified_display_format", "dd MMM yyyy"),
        }
    }
}

struct Evaluator<'a> {
    data: &'a Value,
    columns: &'a [Column],
    stored: Option<&'a crate::template::Stored>,
    db: Option<&'a rusqlite::Connection>,
    date_formats: &'a DateFormats,
    rendered: RefCell<BTreeMap<String, String>>,
}

impl Evaluator<'_> {
    fn field(&self, key: &str, depth: usize) -> Result<String> {
        let key = key.to_lowercase();
        let key = match key.as_str() {
            "author" => "authors",
            "tag" => "tags",
            "date" => "timestamp",
            "format" => "formats",
            "language" => "languages",
            "sort" => "title_sort",
            k => k,
        };
        let column = self.columns.iter().find(|c| c.key == key);
        if let Some(c) = column.filter(|c| c.kind == "composite") {
            if let Some(existing) = self.data.get(key).and_then(Value::as_str) {
                return Ok(existing.to_owned());
            }
            if let Some(s) = self.rendered.borrow().get(key) {
                return Ok(s.clone());
            }
            if depth >= 64 {
                return Err("Calculated column nesting is too deep".into());
            }
            let Some(_active_guard) = ActiveCompositeGuard::enter(key) else {
                return Ok(format!("RECURSIVE_COMPOSITE FIELD (Metadata) {key}"));
            };
            self.rendered.borrow_mut().insert(
                key.into(),
                format!("RECURSIVE_COMPOSITE FIELD (Metadata) {key}"),
            );
            let lookup = |field: &str| self.field(field, depth + 1);
            let composite_stored = self.stored.map(crate::template::Stored::for_composite);
            let value = Context {
                metadata: self.data,
                stored: composite_stored.as_ref(),
                field: &lookup,
            }
            .render_with_db(
                c.display["composite_template"].as_str().unwrap_or_default(),
                self.db,
            )
            .unwrap_or_else(|e| format!("TEMPLATE ERROR {e}"))
            .trim()
            .to_owned();
            self.rendered.borrow_mut().insert(key.into(), value.clone());
            return Ok(value);
        }
        if key == "series_index"
            && self.data["series"]
                .as_str()
                .is_none_or(|s| s.trim().is_empty())
        {
            return Ok(String::new());
        }
        let v = &self.data[key];
        if v.is_null() {
            if let Some(v) = self.data["identifiers"][key].as_str() {
                return Ok(v.to_owned());
            }
            if column.is_some()
                || self.data.get(key).is_some()
                || matches!(key, "" | "isbn" | "doi" | "lccn" | "issn" | "pages")
            {
                return Ok(String::new());
            }
            return Err(format!("Value: unknown field {key}").into());
        }
        Ok(match v {
            Value::String(s)
                if key == "pubdate"
                    || key == "timestamp"
                    || key == "last_modified"
                    || column.is_some_and(|c| c.kind == "datetime") =>
            {
                parse_calibre_datetime(s)
                    .map(|(dt, offset)| {
                        let default_pattern = match key {
                            "pubdate" => self.date_formats.pubdate.as_str(),
                            "timestamp" => self.date_formats.timestamp.as_str(),
                            "last_modified" => self.date_formats.last_modified.as_str(),
                            _ => "dd MMM yyyy",
                        };
                        let pattern = column
                            .and_then(|c| c.display["date_format"].as_str())
                            .filter(|s| !s.is_empty())
                            .unwrap_or(default_pattern);
                        format_qt_datetime(dt, offset, pattern)
                    })
                    .unwrap_or_default()
            }
            Value::String(s) => s.clone(),
            Value::Bool(b) => if *b { "Yes" } else { "No" }.into(),
            Value::Array(list) => {
                let mut strings: Vec<_> = list
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                if key == "authors" {
                    strings.iter_mut().for_each(|s| *s = s.replace('&', "&&"));
                    strings.join(" & ")
                } else {
                    if column.is_none() {
                        strings.sort_by_cached_key(|s| deunicode::deunicode(s).to_lowercase());
                    } else if column.is_some_and(|c| c.display["is_names"] == true) {
                        strings.iter_mut().for_each(|s| *s = s.replace('&', "&&"));
                    }
                    strings.join(column.map_or(", ", Column::separator))
                }
            }
            Value::Number(n) if key == "rating" => {
                let r = n.as_f64().unwrap_or(0.);
                if r > 0. { r.to_string() } else { String::new() }
            }
            Value::Number(n) if column.is_some_and(|c| c.kind == "rating") => {
                let r = n.as_f64().unwrap_or(0.);
                if r > 0. {
                    (r / 2.).to_string()
                } else {
                    String::new()
                }
            }
            Value::Number(n) => {
                let number = n.as_f64().unwrap_or_default().to_string();
                if let Some(fmt) = column
                    .and_then(|c| c.display["number_format"].as_str())
                    .filter(|f| !f.is_empty())
                {
                    let formatted = crate::template::format_number_template(&number, fmt);
                    if formatted.is_empty() {
                        number
                    } else {
                        formatted
                    }
                } else {
                    number
                }
            }
            Value::Object(items) => items
                .iter()
                .filter_map(|(k, v)| Some(format!("{k}:{}", v.as_str()?)))
                .collect::<Vec<_>>()
                .join(", "),
            Value::Null => String::new(),
        })
    }
}

/// Rendering is deferred until every stored field is available. Each composite is evaluated once.
pub(crate) fn evaluate(
    data: &mut Value,
    columns: &[Column],
    stored: &crate::template::Stored,
    db: Option<&rusqlite::Connection>,
) {
    if !columns.iter().any(|c| c.kind == "composite") {
        return;
    }
    let date_formats = DateFormats::load();
    evaluate_with_formats(data, columns, stored, db, &date_formats);
}

fn evaluate_with_formats(
    data: &mut Value,
    columns: &[Column],
    stored: &crate::template::Stored,
    db: Option<&rusqlite::Connection>,
    date_formats: &DateFormats,
) {
    let stored = stored.for_composite();
    let evaluator = Evaluator {
        stored: Some(&stored),
        data,
        columns,
        db,
        date_formats,
        rendered: Default::default(),
    };
    for c in columns.iter().filter(|c| c.kind == "composite") {
        let _ = evaluator.field(&c.key, 0);
    }
    for (key, value) in evaluator.rendered.into_inner() {
        data[&key] = json!(value);
        if data["user_metadata"].get(&key).is_some() {
            data["user_metadata"][&key]["#value#"] = json!(value);
        }
    }
}

/// Build a JSON metadata snapshot from an in-memory `library::Book`.
pub(crate) fn book_value(
    book: &crate::library::Book,
    columns: &[Column],
    include_composites: bool,
) -> Value {
    let mut data = json!({
        "id": book.id,
        "title": book.title,
        "authors": book.authors,
        "tags": book.tags,
        "series": book.series,
        "series_sort": "",
        "path": book.directory.to_string_lossy().replace('\\', "/"),
        "last_modified": book.modified,
        "formats": book.formats.iter().map(|f| &f.name).collect::<Vec<_>>(),
        "languages": [],
        "has_cover": false,
        "identifiers": {},
        "annotation_count": book.extra
            .get("annotation_count")
            .and_then(|v| v.first())
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or_else(|| book.extra.get("annotations").map_or(0, |v| v.len() as i64)),
    });
    for key in [
        "publisher",
        "comments",
        "isbn",
        "uuid",
        "author_sort",
        "title_sort",
        "rating",
        "series_index",
        "timestamp",
        "pubdate",
        "pages",
        "size",
    ] {
        data[key] = Value::Null;
    }
    for (key, values) in &book.extra {
        let first = values.first().map(String::as_str).unwrap_or("");
        match key.as_str() {
            "identifiers" => {
                for v in values {
                    if let Some((k, val)) = v.split_once(':') {
                        data["identifiers"][k.to_lowercase()] = val.into()
                    }
                }
            }
            "date" => data["timestamp"] = first.into(),
            "languages" | "annotations" => data[key] = json!(values),
            "annotation_count" => {
                if let Ok(n) = first.parse::<i64>() {
                    data[key] = json!(n);
                }
            }
            "size" => data[key] = json!(first.parse::<i64>().ok()),
            "pages" => data[key] = json!(first.parse::<i64>().ok().filter(|&p| p > 0)),
            "rating" | "series_index" => data[key] = json!(first.parse::<f64>().ok()),
            "cover" => data["has_cover"] = json!(true),
            k if !k.starts_with('#') => data[key] = first.into(),
            _ => {}
        }
    }
    for c in columns {
        let items = book.extra.get(&c.key);
        let first = items.and_then(|v| v.first());
        data[&c.key] = match (c.kind.as_str(), first) {
            ("int" | "rating", Some(v)) => json!(v.parse::<i64>().ok()),
            ("float", Some(v)) => json!(v.parse::<f64>().ok()),
            ("bool", Some(v)) => json!(v != "0"),
            ("composite", _) if !include_composites => Value::Null,
            ("composite", _) => {
                if c.multiple {
                    let joined = items
                        .map(|v| {
                            if c.display["is_names"] == true {
                                bindery_formats::join_authors(v)
                            } else {
                                v.join(c.separator())
                            }
                        })
                        .unwrap_or_default();
                    json!(joined)
                } else {
                    json!(first.map(String::as_str).unwrap_or(""))
                }
            }
            (_, _) if c.multiple => json!(items.cloned().unwrap_or_default()),
            _ => json!(first),
        };
        if c.kind == "series" {
            let key = format!("{}_index", c.key);
            data[&key] = json!(
                book.extra
                    .get(&key)
                    .and_then(|v| v.first())
                    .and_then(|v| v.parse::<f64>().ok())
            );
        }
        let is_multiple = if c.multiple {
            json!({
                "ui_to_list": c.separator().trim(),
                "list_to_ui": c.separator(),
                "cache_to_list": c.cache_separator(),
            })
        } else {
            json!({})
        };
        data["user_metadata"][&c.key] = json!({
            "datatype": c.kind,
            "display": c.display,
            "is_multiple": is_multiple,
        });
    }
    data
}

/// Format a single metadata field from an already-loaded book metadata JSON snapshot
/// (used by GPM `with <book_id>: ... htiw` when switching active books).
pub(crate) fn format_metadata_field(
    data: &Value,
    columns: &[Column],
    stored: Option<&crate::template::Stored>,
    db: Option<&rusqlite::Connection>,
    key: &str,
) -> Result<String> {
    let date_formats = DateFormats::load();
    let evaluator = Evaluator {
        stored,
        data,
        columns,
        db,
        date_formats: &date_formats,
        rendered: Default::default(),
    };
    evaluator.field(key, 0)
}

/// Evaluate an arbitrary Calibre template (simple or GPM `program:...`) against a book's metadata.
pub(crate) fn render_book_template(
    data: &Value,
    columns: &[Column],
    stored: Option<&crate::template::Stored>,
    template: &str,
) -> Result<String> {
    let date_formats = DateFormats::load();
    let evaluator = Evaluator {
        stored,
        data,
        columns,
        db: None,
        date_formats: &date_formats,
        rendered: Default::default(),
    };
    let lookup = |field: &str| evaluator.field(field, 0);
    Context {
        metadata: data,
        stored,
        field: &lookup,
    }
    .render(template)
}

/// Build the renderer input from the bulk-loaded snapshot, without querying SQLite once per book.
pub(crate) fn book_fields_batch(
    books: &mut [crate::library::Book],
    columns: &[Column],
    stored: &crate::template::Stored,
    db: Option<&rusqlite::Connection>,
) {
    if !columns.iter().any(|c| c.kind == "composite") {
        return;
    }
    let date_formats = DateFormats::load();
    for book in books {
        let mut data = book_value(book, columns, false);
        evaluate_with_formats(&mut data, columns, stored, db, &date_formats);
        for c in columns.iter().filter(|c| c.kind == "composite") {
            let text = data[&c.key].as_str().unwrap_or_default();
            let values = if c.multiple {
                if c.display["is_names"] == true {
                    crate::split_authors(text)
                } else {
                    text.split(c.cache_separator())
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                        .map(str::to_string)
                        .collect()
                }
            } else if text.is_empty() {
                vec![]
            } else {
                vec![text.to_string()]
            };
            book.extra.insert(c.key.clone(), values);
        }
    }
}

pub(crate) fn parse_calibre_datetime(
    raw: &str,
) -> Option<(chrono::NaiveDateTime, Option<chrono::FixedOffset>)> {
    use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime};
    let s = raw.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("none") {
        return None;
    }
    let iso = crate::metadata::normalize_iso_string(s);
    if let Ok(dt) = DateTime::parse_from_rfc3339(&iso) {
        let naive = dt.naive_local();
        return (naive.year() > 101).then_some((naive, Some(*dt.offset())));
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
    ] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(&iso, fmt) {
            return (dt.year() > 101).then_some((dt, None));
        }
    }
    for fmt in [
        "%d %b %Y %H:%M:%S",
        "%d %B %Y %H:%M:%S",
        "%d %b %Y %H:%M",
        "%d %B %Y %H:%M",
    ] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(s, fmt) {
            return (dt.year() > 101).then_some((dt, None));
        }
    }
    for fmt in [
        "%Y-%m-%d",
        "%Y/%m/%d",
        "%m/%d/%Y",
        "%d %b %Y",
        "%d %B %Y",
        "%b %d, %Y",
        "%B %d, %Y",
    ] {
        if let Ok(d) = NaiveDate::parse_from_str(s, fmt) {
            return (d.year() > 101).then(|| (d.and_hms_opt(0, 0, 0).expect("midnight"), None));
        }
    }
    let with_day = format!("1 {s}");
    for fmt in ["%d %b %Y", "%d %B %Y"] {
        if let Ok(d) = NaiveDate::parse_from_str(&with_day, fmt) {
            return (d.year() > 101).then(|| (d.and_hms_opt(0, 0, 0).expect("midnight"), None));
        }
    }
    if s.len() == 7
        && let Ok(d) = NaiveDate::parse_from_str(&format!("{s}-01"), "%Y-%m-%d")
    {
        return (d.year() > 101).then(|| (d.and_hms_opt(0, 0, 0).expect("midnight"), None));
    }
    if s.len() == 4
        && let Ok(year) = s.parse::<i32>()
        && year > 101
        && let Some(d) = NaiveDate::from_ymd_opt(year, 1, 1)
    {
        return Some((d.and_hms_opt(0, 0, 0).expect("midnight"), None));
    }
    None
}

fn pattern_uses_ampm(pattern: &str) -> bool {
    let mut chars = pattern.char_indices().peekable();
    let mut in_quote = false;
    while let Some((i, ch)) = chars.next() {
        if ch == '\'' {
            in_quote = !in_quote;
            continue;
        }
        if !in_quote {
            if ch == '%' && chars.peek().is_some_and(|(_, c)| c.is_ascii_alphabetic()) {
                chars.next();
                continue;
            }
            if pattern[i..].starts_with("ap")
                || pattern[i..].starts_with("AP")
                || pattern[i..].starts_with("aP")
                || pattern[i..].starts_with("Ap")
            {
                return true;
            }
        }
    }
    false
}

pub(crate) fn format_qt_datetime(
    dt: chrono::NaiveDateTime,
    offset: Option<chrono::FixedOffset>,
    pattern: &str,
) -> String {
    use chrono::{Datelike, Timelike};
    let pattern = if pattern.is_empty() {
        "dd MMM yyyy"
    } else {
        pattern
    };
    if pattern.eq_ignore_ascii_case("iso") {
        let base = dt.format(if dt.nanosecond() / 1000 == 0 {
            "%Y-%m-%dT%H:%M:%S"
        } else {
            "%Y-%m-%dT%H:%M:%S%.6f"
        });
        return match offset {
            Some(off) => format!("{base}{off}"),
            None => format!("{base}+00:00"),
        };
    }
    const MONTHS_FULL: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    const MONTHS_SHORT: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    const DAYS_FULL: [&str; 7] = [
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
    ];
    const DAYS_SHORT: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

    let use_12h = pattern_uses_ampm(pattern);
    let hour24 = dt.hour();
    let hour12 = match hour24 % 12 {
        0 => 12,
        h => h,
    };
    let is_pm = hour24 >= 12;
    let month_idx = (dt.month() - 1) as usize;
    let weekday_idx = dt.weekday().num_days_from_monday() as usize;

    let mut out = String::with_capacity(pattern.len() + 16);
    let mut rest = pattern;
    while !rest.is_empty() {
        if let Some(after_quote) = rest.strip_prefix('\'') {
            if let Some(after_escaped) = after_quote.strip_prefix('\'') {
                out.push('\'');
                rest = after_escaped;
                continue;
            }
            if let Some(end) = after_quote.find('\'') {
                out.push_str(&after_quote[..end]);
                rest = &after_quote[end + 1..];
                continue;
            }
        }
        // Keep strftime-style `%X` sequences literal so strings like `%H:%M:%S` never panic or corrupt.
        if rest.starts_with('%') {
            let mut chars = rest.chars();
            let pct = chars.next().unwrap();
            if let Some(next) = chars.next()
                && next.is_ascii_alphabetic()
            {
                out.push(pct);
                out.push(next);
                rest = chars.as_str();
                continue;
            }
        }
        let matched = if let Some(r) = rest.strip_prefix("yyyy") {
            out.push_str(&format!("{:04}", dt.year()));
            Some(r)
        } else if let Some(r) = rest.strip_prefix("yy") {
            out.push_str(&format!("{:02}", dt.year().rem_euclid(100)));
            Some(r)
        } else if let Some(r) = rest.strip_prefix("MMMM") {
            out.push_str(MONTHS_FULL[month_idx]);
            Some(r)
        } else if let Some(r) = rest.strip_prefix("MMM") {
            out.push_str(MONTHS_SHORT[month_idx]);
            Some(r)
        } else if let Some(r) = rest.strip_prefix("MM") {
            out.push_str(&format!("{:02}", dt.month()));
            Some(r)
        } else if let Some(r) = rest.strip_prefix('M') {
            out.push_str(&dt.month().to_string());
            Some(r)
        } else if let Some(r) = rest.strip_prefix("dddd") {
            out.push_str(DAYS_FULL[weekday_idx]);
            Some(r)
        } else if let Some(r) = rest.strip_prefix("ddd") {
            out.push_str(DAYS_SHORT[weekday_idx]);
            Some(r)
        } else if let Some(r) = rest.strip_prefix("dd") {
            out.push_str(&format!("{:02}", dt.day()));
            Some(r)
        } else if let Some(r) = rest.strip_prefix('d') {
            out.push_str(&dt.day().to_string());
            Some(r)
        } else if let Some(r) = rest.strip_prefix("hh") {
            let h = if use_12h { hour12 } else { hour24 };
            out.push_str(&format!("{h:02}"));
            Some(r)
        } else if let Some(r) = rest.strip_prefix('h') {
            let h = if use_12h { hour12 } else { hour24 };
            out.push_str(&h.to_string());
            Some(r)
        } else if let Some(r) = rest.strip_prefix("mm") {
            out.push_str(&format!("{:02}", dt.minute()));
            Some(r)
        } else if let Some(r) = rest.strip_prefix('m') {
            out.push_str(&dt.minute().to_string());
            Some(r)
        } else if let Some(r) = rest.strip_prefix("ss") {
            out.push_str(&format!("{:02}", dt.second()));
            Some(r)
        } else if let Some(r) = rest.strip_prefix('s') {
            out.push_str(&dt.second().to_string());
            Some(r)
        } else if let Some(r) = rest
            .strip_prefix("AP")
            .or_else(|| rest.strip_prefix("aP"))
            .or_else(|| rest.strip_prefix("Ap"))
        {
            out.push_str(if is_pm { "PM" } else { "AM" });
            Some(r)
        } else if let Some(r) = rest.strip_prefix("ap") {
            out.push_str(if is_pm { "pm" } else { "am" });
            Some(r)
        } else {
            None
        };
        if let Some(next_rest) = matched {
            rest = next_rest;
        } else {
            let mut chars = rest.chars();
            if let Some(ch) = chars.next() {
                out.push(ch);
                rest = chars.as_str();
            }
        }
    }
    out
}

#[cfg(test)]
fn format_date(d: chrono::NaiveDate, pattern: &str) -> String {
    format_qt_datetime(d.and_hms_opt(0, 0, 0).expect("midnight"), None, pattern)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_date_handles_qt_tokens_and_literal_percent_without_panicking() {
        let d = chrono::NaiveDate::from_ymd_opt(2024, 3, 5).unwrap();
        assert_eq!(format_date(d, "dd MMM yyyy"), "05 Mar 2024");
        assert_eq!(format_date(d, "yyyy-MM-dd"), "2024-03-05");
        assert_eq!(format_date(d, "MMMM dd, yyyy"), "March 05, 2024");
        assert_eq!(format_date(d, "yyyy %H:%M:%S %Q %"), "2024 %H:%M:%S %Q %");
        assert_eq!(format_date(d, "100% dd/MM/yyyy"), "100% 05/03/2024");

        let (dt, off) = parse_calibre_datetime("2024-03-05 14:07:09+02:00").unwrap();
        assert_eq!(format_qt_datetime(dt, off, "yy/M/d"), "24/3/5");
        assert_eq!(
            format_qt_datetime(dt, off, "yyyy-MM-dd HH:mm:ss"),
            "2024-03-05 HH:07:09"
        );
        assert_eq!(
            format_qt_datetime(dt, off, "yyyy-MM-dd H:m:s"),
            "2024-03-05 H:7:9"
        );
        assert_eq!(
            format_qt_datetime(dt, off, "yyyy-MM-dd hh:mm:ss"),
            "2024-03-05 14:07:09"
        );
        assert_eq!(format_qt_datetime(dt, off, "hh:mm:ss ap"), "02:07:09 pm");
        assert_eq!(format_qt_datetime(dt, off, "hh:mm AP"), "02:07 PM");
        assert_eq!(format_qt_datetime(dt, off, "hh:mm aP"), "02:07 PM");
        assert_eq!(format_qt_datetime(dt, off, "hh:mm Ap"), "02:07 PM");
        assert_eq!(format_qt_datetime(dt, off, "hh:mm"), "14:07");
        assert_eq!(
            format_qt_datetime(dt, off, "iso"),
            "2024-03-05T14:07:09+02:00"
        );
        let (midnight, off0) = parse_calibre_datetime("2024-03-05 00:05:00+00:00").unwrap();
        assert_eq!(format_qt_datetime(midnight, off0, "hh:mm AP"), "12:05 AM");
        // Loose formats shared with Calibre format_date and search template_date
        let (d_us, _) = parse_calibre_datetime("03/05/2024").unwrap();
        assert_eq!(format_qt_datetime(d_us, None, "yyyy-MM-dd"), "2024-03-05");
        let (d_dmy_hms, _) = parse_calibre_datetime("05 Mar 2024 14:07:09").unwrap();
        assert_eq!(
            format_qt_datetime(d_dmy_hms, None, "yyyy-MM-dd hh:mm:ss"),
            "2024-03-05 14:07:09"
        );
        let (d_dmy_hm, _) = parse_calibre_datetime("05 Mar 2024 14:07").unwrap();
        assert_eq!(
            format_qt_datetime(d_dmy_hm, None, "yyyy-MM-dd hh:mm"),
            "2024-03-05 14:07"
        );
        let (d_iso_hm, _) = parse_calibre_datetime("2024-03-05 14:07").unwrap();
        assert_eq!(
            format_qt_datetime(d_iso_hm, None, "yyyy-MM-dd hh:mm"),
            "2024-03-05 14:07"
        );
    }

    #[test]
    fn composite_evaluator_does_not_panic_on_percent_date_format() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, "hello").unwrap();
        let id = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Date Test".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let mut db = crate::connect(&root).unwrap();
        let tx = db.transaction().unwrap();
        tx.execute(
            "INSERT INTO custom_columns(label,name,datatype,is_multiple,editable,display,normalized) VALUES('readdate','Read Date','datetime',0,1,?,0)",
            [json!({"date_format": "yyyy-MM-dd %H:%M:%S %"}).to_string()],
        )
        .unwrap();
        let date_col_id = tx.last_insert_rowid();
        tx.execute(
            &format!("CREATE TABLE custom_column_{date_col_id}(id INTEGER PRIMARY KEY, book INTEGER NOT NULL, value TIMESTAMP NOT NULL, UNIQUE(book))"),
            [],
        )
        .unwrap();
        tx.execute(
            &format!("INSERT INTO custom_column_{date_col_id}(book, value) VALUES(?, ?)"),
            rusqlite::params![id, "2024-07-19 00:00:00+00:00"],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO custom_columns(label,name,datatype,is_multiple,editable,display,normalized) VALUES('datecomp','Date Comp','composite',0,1,?,0)",
            [json!({"composite_template": "{#readdate}"}).to_string()],
        )
        .unwrap();
        tx.commit().unwrap();
        drop(db);

        let meta = crate::metadata(&root, id).unwrap();
        assert_eq!(meta["#datecomp"], "2024-07-19 %H:%M:%S %");
    }

    #[test]
    fn composite_number_format_and_is_names_escaping_work() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, "hello").unwrap();
        let id = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Format Test".into(),
                authors: vec!["Smith & Jones".into(), "Ada".into()],
                ..Default::default()
            },
        )
        .unwrap();
        crate::custom::create(
            &root,
            "price",
            "Price",
            "float",
            false,
            json!({"number_format": "${0:,.2f} USD"}),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "price_label",
            "Price Label",
            "composite",
            false,
            json!({"composite_template": "{#price}"}),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "people",
            "People",
            "composite",
            true,
            json!({"composite_template": "{authors}", "is_names": true}),
        )
        .unwrap();
        crate::edit(
            &root,
            id,
            &BTreeMap::from([("#price".into(), "1234.5".into())]),
            None,
        )
        .unwrap();

        let meta = crate::metadata(&root, id).unwrap();
        assert_eq!(meta["#price_label"], "$1,234.50 USD");

        let lib = crate::library::Library::open(&root).unwrap();
        assert!(
            lib.search_checked(r#"template:"{#people}#@#:t:=Smith && Jones & Ada""#)
                .unwrap()
                .matches(&lib.books[0])
        );
    }

    #[test]
    fn book_value_lowercases_identifiers_and_uses_i64_for_size_and_pages() {
        let book = crate::library::Book {
            id: 7,
            title: "Spec".into(),
            authors: vec!["Ada".into()],
            tags: vec![],
            series: Some("Vol".into()),
            modified: "2024-01-01T00:00:00Z".into(),
            formats: vec![],
            directory: std::path::PathBuf::from("Ada/Spec (7)"),
            extra: BTreeMap::from([
                ("identifiers".into(), vec!["DOI:10.1234/abc".into()]),
                ("size".into(), vec!["1024".into()]),
                ("pages".into(), vec!["320".into()]),
                ("rating".into(), vec!["4.5".into()]),
                ("series_index".into(), vec!["2.5".into()]),
            ]),
        };
        let data = book_value(&book, &[], true);
        assert_eq!(data["identifiers"]["doi"], "10.1234/abc");
        assert_eq!(data["size"], json!(1024i64));
        assert_eq!(data["pages"], json!(320i64));
        assert_eq!(data["rating"], json!(4.5f64));
        assert_eq!(data["series_index"], json!(2.5f64));
        assert_eq!(
            render_book_template(&data, &[], None, "{doi}").unwrap(),
            "10.1234/abc"
        );
        assert_eq!(
            render_book_template(&data, &[], None, "program: select($identifiers, 'doi')").unwrap(),
            "10.1234/abc"
        );
        assert_eq!(
            render_book_template(&data, &[], None, "program: $$size & '/' & $$pages").unwrap(),
            "1024/320"
        );
        assert_eq!(data["path"], "Ada/Spec (7)");
    }

    #[test]
    fn pass6_composite_and_template_search_resolve_path_and_sort() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, "hello").unwrap();

        let id1 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "The Dune".into(),
                authors: vec!["Frank Herbert".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let id2 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "A Foundation".into(),
                authors: vec!["Isaac Asimov".into()],
                fields: BTreeMap::from([("title_sort".into(), "Custom Sort".into())]),
                ..Default::default()
            },
        )
        .unwrap();

        crate::custom::create(
            &root,
            "comp_path",
            "Comp Path",
            "composite",
            false,
            json!({"composite_template": "{path}"}),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "comp_sort",
            "Comp Sort",
            "composite",
            false,
            json!({"composite_template": "{sort}"}),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "comp_gpm",
            "Comp GPM",
            "composite",
            false,
            json!({
                "composite_template": "program: strcat(field('sort'), '|', raw_field('sort'), '|', field_exists('sort'), '|', field('path'), '|', raw_field('path'), '|', field_exists('path'))"
            }),
        )
        .unwrap();

        let meta1 = crate::metadata(&root, id1).unwrap();
        let meta2 = crate::metadata(&root, id2).unwrap();
        let path1 = meta1["path"].as_str().unwrap().to_owned();
        let path2 = meta2["path"].as_str().unwrap().to_owned();
        assert!(!path1.is_empty());
        assert!(!path2.is_empty());

        let expected_gpm1 = format!("Dune, The|Dune, The|1|{path1}|{path1}|1");
        let expected_gpm2 = format!("Custom Sort|Custom Sort|1|{path2}|{path2}|1");
        assert_eq!(meta1["#comp_path"], path1);
        assert_eq!(meta1["#comp_sort"], "Dune, The");
        assert_eq!(meta1["#comp_gpm"], expected_gpm1);
        assert_eq!(meta2["#comp_path"], path2);
        assert_eq!(meta2["#comp_sort"], "Custom Sort");
        assert_eq!(meta2["#comp_gpm"], expected_gpm2);

        let lib = crate::library::Library::open(&root).unwrap();
        let b1 = lib.books.iter().find(|b| b.id == id1).unwrap();
        let b2 = lib.books.iter().find(|b| b.id == id2).unwrap();

        // Library::open() batch-evaluated composites resolve {path} and {sort} without TEMPLATE ERROR.
        assert_eq!(b1.extra.get("#comp_path"), Some(&vec![path1.clone()]));
        assert_eq!(b1.extra.get("#comp_sort"), Some(&vec!["Dune, The".into()]));
        assert_eq!(b1.extra.get("#comp_gpm"), Some(&vec![expected_gpm1]));
        assert_eq!(b2.extra.get("#comp_path"), Some(&vec![path2.clone()]));
        assert_eq!(
            b2.extra.get("#comp_sort"),
            Some(&vec!["Custom Sort".into()])
        );
        assert_eq!(b2.extra.get("#comp_gpm"), Some(&vec![expected_gpm2]));

        // template: searches resolve {path}, {sort}, raw_field, and field_exists cleanly.
        let q_path1 = lib
            .search_checked(&format!(r#"template:"{{path}}#@#:t:={path1}""#))
            .unwrap();
        assert!(q_path1.matches(b1));
        assert!(!q_path1.matches(b2));

        let q_sort1 = lib
            .search_checked(r#"template:"{sort}#@#:t:=Dune, The""#)
            .unwrap();
        assert!(q_sort1.matches(b1));
        assert!(!q_sort1.matches(b2));

        let q_sort2 = lib
            .search_checked(r#"template:"{sort}#@#:t:=Custom Sort""#)
            .unwrap();
        assert!(!q_sort2.matches(b1));
        assert!(q_sort2.matches(b2));

        let q_raw_path = lib
            .search_checked(&format!(
                r#"template:"program: raw_field('path')#@#:t:={path2}""#
            ))
            .unwrap();
        assert!(!q_raw_path.matches(b1));
        assert!(q_raw_path.matches(b2));

        let q_raw_sort = lib
            .search_checked(r#"template:"program: raw_field('sort')#@#:t:=Dune, The""#)
            .unwrap();
        assert!(q_raw_sort.matches(b1));
        assert!(!q_raw_sort.matches(b2));

        let q_exists = lib
            .search_checked(
                r#"template:"program: strcat(field_exists('path'), field_exists('sort'))#@#:t:=11""#,
            )
            .unwrap();
        assert!(q_exists.matches(b1));
        assert!(q_exists.matches(b2));

        // Windows-style backslashes in book.directory normalize to forward slashes in book_value.
        let mut win_book = b1.clone();
        win_book.directory = std::path::PathBuf::from(r"Frank Herbert\The Dune (1)");
        let win_data = book_value(&win_book, &[], true);
        assert_eq!(win_data["path"], "Frank Herbert/The Dune (1)");
    }

    #[test]
    fn pass7_metadata_composites_virtual_libraries_isbn_and_series_index() {
        if !crate::run_with_isolated_config(
            "composite::tests::pass7_metadata_composites_virtual_libraries_isbn_and_series_index",
            "BINDERY_PASS7_COMPOSITE_TEST",
        ) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, "hello").unwrap();

        crate::custom::create(&root, "my_date", "My Date", "datetime", false, json!({})).unwrap();
        crate::custom::create(
            &root,
            "editors",
            "Editors",
            "text",
            true,
            json!({"is_names": true}),
        )
        .unwrap();
        crate::custom::create(&root, "my_rating", "My Rating", "rating", false, json!({})).unwrap();

        let id1 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Dune".into(),
                authors: vec!["Frank Herbert".into()],
                fields: BTreeMap::from([
                    ("tags".into(), "Sci-Fi".into()),
                    ("series".into(), "Dune".into()),
                    ("series_index".into(), "2.5".into()),
                    ("identifiers".into(), "isbn:9780441172719".into()),
                    ("#my_date".into(), "2021-07-15T12:00:00+00:00".into()),
                    ("#editors".into(), "Alice & Bob".into()),
                    ("#my_rating".into(), "8".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();
        let id2 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Standalone".into(),
                authors: vec!["Ada Lovelace".into()],
                ..Default::default()
            },
        )
        .unwrap();

        crate::saved::update_virtual_library(&root, "SciFiVL", Some("tags:Sci-Fi")).unwrap();

        crate::custom::create(
            &root,
            "comp_date",
            "Comp Date",
            "composite",
            false,
            json!({"composite_template": "program: format_date_field('#my_date', 'yyyy')"}),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "comp_a",
            "Comp A",
            "composite",
            false,
            json!({"composite_template": "alpha, beta"}),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "comp_for",
            "Comp For",
            "composite",
            false,
            json!({"composite_template": "program: r = ''; for x in '#comp_a': r = strcat(r, '[', x, ']') rof; r"}),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "comp_editors",
            "Comp Editors",
            "composite",
            false,
            json!({"composite_template": "program: raw_field('#editors')"}),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "comp_rating",
            "Comp Rating",
            "composite",
            false,
            json!({"composite_template": "program: raw_field('#my_rating')"}),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "comp_vl",
            "Comp VL",
            "composite",
            false,
            json!({"composite_template": "program: virtual_libraries()"}),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "comp_bc_blocked",
            "Comp BC Blocked",
            "composite",
            false,
            json!({"composite_template": "program: book_count('tags:Sci-Fi', 0)"}),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "comp_bv_blocked",
            "Comp BV Blocked",
            "composite",
            false,
            json!({"composite_template": "program: book_values('title', 'tags:Sci-Fi', ',', 0)"}),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "comp_isbn",
            "Comp ISBN",
            "composite",
            false,
            json!({"composite_template": "program: strcat(raw_field('isbn'), '|', $$isbn, '|', raw_field('isbn', 'MISSING'))"}),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "comp_sidx",
            "Comp Sidx",
            "composite",
            false,
            json!({"composite_template": "program: strcat(raw_field('series_index'), '|', $$series_index, '|', raw_field('series_index', '0'))"}),
        )
        .unwrap();

        let meta1 = crate::metadata(&root, id1).unwrap();
        let meta1_defs = crate::metadata_with_definitions(&root, id1, true).unwrap();
        let meta2 = crate::metadata(&root, id2).unwrap();
        let lib = crate::library::Library::open(&root).unwrap();
        let b1 = lib.books.iter().find(|b| b.id == id1).unwrap();
        let b2 = lib.books.iter().find(|b| b.id == id2).unwrap();

        // Bug 1: definitions == false keeps user_metadata absent from the returned JSON,
        // yet evaluates composites identically to definitions == true and Library::open().
        assert!(meta1.get("user_metadata").is_none());
        assert!(meta1_defs.get("user_metadata").is_some());
        assert!(meta2.get("user_metadata").is_none());

        for (key, expected) in [
            ("#comp_date", "2021"),
            ("#comp_for", "[alpha][beta]"),
            ("#comp_editors", "Alice & Bob"),
            ("#comp_rating", "8"),
            ("#comp_vl", "SciFiVL"),
            ("#comp_isbn", "9780441172719|9780441172719|9780441172719"),
            ("#comp_sidx", "2.5|2.5|2.5"),
        ] {
            assert_eq!(meta1[key], expected, "metadata(id1)[{key}]");
            assert_eq!(
                meta1_defs[key], expected,
                "metadata_with_definitions(id1)[{key}]"
            );
            assert_eq!(
                b1.extra
                    .get(key)
                    .and_then(|v| v.first())
                    .map(String::as_str),
                Some(expected),
                "Library::open(id1)[{key}]"
            );
        }

        // Bug 2: virtual_libraries() works by default in composites while book_count / book_values
        // remain gated by allow_template_database_functions_in_composites.
        for key in ["#comp_bc_blocked", "#comp_bv_blocked"] {
            let v = meta1[key].as_str().unwrap();
            assert!(
                v.contains("cannot be used in a composite column"),
                "{key} should remain blocked under default tweaks, got: {v}"
            );
            assert_eq!(
                b1.extra
                    .get(key)
                    .and_then(|vals| vals.first())
                    .map(String::as_str),
                Some(v),
                "Library::open(id1)[{key}]"
            );
        }

        // Book 2 has no virtual library match, no ISBN, and no series (SQLite default series_index = 1.0).
        for (key, expected) in [
            ("#comp_vl", ""),
            ("#comp_isbn", "None|None|MISSING"),
            ("#comp_sidx", "None|None|0"),
        ] {
            assert_eq!(meta2[key], expected, "metadata(id2)[{key}]");
            assert_eq!(
                b2.extra
                    .get(key)
                    .and_then(|v| v.first())
                    .map(String::as_str)
                    .unwrap_or(""),
                expected,
                "Library::open(id2)[{key}]"
            );
        }
    }

    #[test]
    fn pass8_raw_field_unset_strings_for_loop_fields_and_field_exists_parity() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, "hello").unwrap();

        let id_full = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Dune".into(),
                authors: vec!["Frank Herbert".into()],
                fields: BTreeMap::from([
                    ("series".into(), "Dune".into()),
                    ("series_index".into(), "2.5".into()),
                    ("publisher".into(), "Chilton".into()),
                    ("comments".into(), "<p>Spice</p>".into()),
                    ("rating".into(), "4".into()),
                    ("identifiers".into(), "isbn:9780441172719".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();
        let id_empty = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Standalone".into(),
                authors: vec!["Ada Lovelace".into()],
                ..Default::default()
            },
        )
        .unwrap();

        for (label, template) in [
            (
                "raw_series",
                "program: strcat(raw_field('series'), '|', $$series, '|', raw_field('series', 'MISSING'))",
            ),
            (
                "raw_publisher",
                "program: strcat(raw_field('publisher'), '|', $$publisher, '|', raw_field('publisher', 'MISSING'))",
            ),
            (
                "raw_comments",
                "program: strcat(raw_field('comments'), '|', $$comments, '|', raw_field('comments', 'MISSING'))",
            ),
            ("for_isbn", "program: for x in 'isbn': x rof"),
            ("for_isbn_lit", "program: for x in 'Isbn': x rof"),
            ("exists_isbn", "program: field_exists('isbn')"),
            ("for_sidx", "program: for x in 'series_index': x rof"),
            ("for_rating", "program: for x in 'rating': x rof"),
        ] {
            crate::custom::create(
                &root,
                label,
                label,
                "composite",
                false,
                json!({"composite_template": template}),
            )
            .unwrap();
        }

        let meta_full = crate::metadata(&root, id_full).unwrap();
        let meta_full_defs = crate::metadata_with_definitions(&root, id_full, true).unwrap();
        let meta_empty = crate::metadata(&root, id_empty).unwrap();
        let meta_empty_defs = crate::metadata_with_definitions(&root, id_empty, true).unwrap();
        let lib = crate::library::Library::open(&root).unwrap();
        let book_full = lib.books.iter().find(|b| b.id == id_full).unwrap();
        let book_empty = lib.books.iter().find(|b| b.id == id_empty).unwrap();

        for (key, expected) in [
            ("#raw_series", "Dune|Dune|Dune"),
            ("#raw_publisher", "Chilton|Chilton|Chilton"),
            ("#raw_comments", "<p>Spice</p>|<p>Spice</p>|<p>Spice</p>"),
            ("#for_isbn", "9780441172719"),
            ("#for_isbn_lit", "Isbn"),
            ("#exists_isbn", ""),
            ("#for_sidx", "2.5"),
            ("#for_rating", "8"),
        ] {
            assert_eq!(meta_full[key], expected, "metadata(full)[{key}]");
            assert_eq!(
                meta_full_defs[key], expected,
                "metadata_with_definitions(full)[{key}]"
            );
            assert_eq!(
                book_full
                    .extra
                    .get(key)
                    .and_then(|v| v.first())
                    .map(String::as_str)
                    .unwrap_or(""),
                expected,
                "Library::open(full)[{key}]"
            );
        }

        for (key, expected) in [
            ("#raw_series", "None|None|MISSING"),
            ("#raw_publisher", "None|None|MISSING"),
            ("#raw_comments", "None|None|MISSING"),
            ("#for_isbn", ""),
            ("#for_isbn_lit", "Isbn"),
            ("#exists_isbn", ""),
            ("#for_sidx", ""),
            ("#for_rating", ""),
        ] {
            assert_eq!(meta_empty[key], expected, "metadata(empty)[{key}]");
            assert_eq!(
                meta_empty_defs[key], expected,
                "metadata_with_definitions(empty)[{key}]"
            );
            assert_eq!(
                book_empty
                    .extra
                    .get(key)
                    .and_then(|v| v.first())
                    .map(String::as_str)
                    .unwrap_or(""),
                expected,
                "Library::open(empty)[{key}]"
            );
        }
    }

    #[test]
    fn pass9_raw_field_empty_composite_never_returns_none_or_default() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, "hello").unwrap();

        let id = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Empty Composite Book".into(),
                authors: vec!["Ada Lovelace".into()],
                ..Default::default()
            },
        )
        .unwrap();

        crate::custom::create(&root, "unset_text", "Unset Text", "text", false, json!({})).unwrap();
        crate::custom::create(
            &root,
            "empty",
            "Empty Composite",
            "composite",
            false,
            json!({"composite_template": "program: ''"}),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "check",
            "Check Empty Composite",
            "composite",
            false,
            json!({
                "composite_template": "program: strcat(raw_field('#empty'), '|', $$#empty, '|', raw_field('#empty', 'MISSING'))"
            }),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "check_unset",
            "Check Unset Text",
            "composite",
            false,
            json!({
                "composite_template": "program: strcat(raw_field('#unset_text'), '|', $$#unset_text, '|', raw_field('#unset_text', 'MISSING'))"
            }),
        )
        .unwrap();

        let meta = crate::metadata(&root, id).unwrap();
        let meta_defs = crate::metadata_with_definitions(&root, id, true).unwrap();
        let lib = crate::library::Library::open(&root).unwrap();
        let book = lib.books.iter().find(|b| b.id == id).unwrap();

        for (key, expected) in [("#check", "||"), ("#check_unset", "None|None|MISSING")] {
            assert_eq!(meta[key], expected, "metadata()[{key}]");
            assert_eq!(
                meta_defs[key], expected,
                "metadata_with_definitions(true)[{key}]"
            );
            assert_eq!(
                book.extra
                    .get(key)
                    .and_then(|v| v.first())
                    .map(String::as_str)
                    .unwrap_or(""),
                expected,
                "Library::open()[{key}]"
            );
        }

        // template: search agrees identically for both empty composite and unset non-composite.
        assert!(
            lib.search_checked(
                r#"template:"program: strcat(raw_field('#empty'), '|', $$#empty, '|', raw_field('#empty', 'MISSING'))#@#:t:=||""#,
            )
            .unwrap()
            .matches(book)
        );
        assert!(
            lib.search_checked(
                r#"template:"program: strcat(raw_field('#unset_text'), '|', $$#unset_text, '|', raw_field('#unset_text', 'MISSING'))#@#:t:=None|None|MISSING""#,
            )
            .unwrap()
            .matches(book)
        );
    }

    #[test]
    fn pass10_user_categories_matches_composite_columns_across_all_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, "hello").unwrap();

        let id = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Golden Book".into(),
                authors: vec!["Ada Lovelace".into()],
                ..Default::default()
            },
        )
        .unwrap();

        // Create #uc before #bucket and #multi_bucket so #uc evaluates while they are still unset.
        crate::custom::create(
            &root,
            "uc",
            "User Categories",
            "composite",
            false,
            json!({"composite_template": "program: user_categories()"}),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "bucket",
            "Bucket",
            "composite",
            false,
            json!({"composite_template": "program: 'Gold'"}),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "multi_bucket",
            "Multi Bucket",
            "composite",
            true,
            json!({"composite_template": "program: 'Bronze, Platinum'"}),
        )
        .unwrap();

        {
            let db = crate::connect(&root).unwrap();
            db.execute(
                "INSERT OR REPLACE INTO preferences(key, val) VALUES ('user_categories', ?1)",
                [json!({
                    "Favorites": [["Gold", "#bucket", 0]],
                    "TopTier": [["Platinum", "#multi_bucket", 0]],
                    "Other": [["Silver", "#bucket", 0]],
                })
                .to_string()],
            )
            .unwrap();
        }

        let expected = "Favorites, TopTier";
        let meta = crate::metadata(&root, id).unwrap();
        let meta_defs = crate::metadata_with_definitions(&root, id, true).unwrap();
        let lib = crate::library::Library::open(&root).unwrap();
        let book = lib.books.iter().find(|b| b.id == id).unwrap();

        assert_eq!(meta["#uc"], expected, "metadata()[#uc]");
        assert_eq!(
            meta_defs["#uc"], expected,
            "metadata_with_definitions(true)[#uc]"
        );
        assert_eq!(
            book.extra
                .get("#uc")
                .and_then(|v| v.first())
                .map(String::as_str)
                .unwrap_or(""),
            expected,
            "Library::open()[#uc]"
        );

        assert!(
            lib.search_checked(r#"template:"program: user_categories()#@#:t:=Favorites, TopTier""#)
                .unwrap()
                .matches(book)
        );
        assert!(
            lib.search_checked(r#"template:"{#uc}#@#:t:=Favorites, TopTier""#)
                .unwrap()
                .matches(book)
        );
    }
}
