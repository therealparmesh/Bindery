//! Calibre-compatible annotations storage, FTS5 search, import, and export across all formats.
//!
//! Uses Calibre's native `annotations`, `annotations_fts`, `annotations_fts_stemmed`,
//! and `annotations_dirtied` tables in `metadata.db` so highlights, bookmarks, and notes
//! work identically across every book format (EPUB, KEPUB, PDF, AZW3, MOBI, KFX, FB2,
//! DOCX, ODT, RTF, TXT, MD, HTML, CBZ, etc.) and roundtrip cleanly with stock Calibre.

use crate::Result;
use bindery_formats::annotations::{
    AnnotationKind, ExtractedAnnotation, extract_pdf_annotations, parse_kindle_clippings,
    parse_koreader_lua, to_markdown, to_w3c_json,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const DEFAULT_USER_TYPE: &str = "local";
const DEFAULT_USER: &str = "viewer";

pub(crate) const STANDARD_ANNOT_TYPES_SQL: &str =
    "LOWER(annot_type) IN ('highlight', 'bookmark', 'note', 'underline')";
pub(crate) const ACTIVE_ANNOT_SQL: &str = "CASE WHEN json_valid(annot_data) THEN COALESCE(json_extract(annot_data, '$.removed'), 0) ELSE 0 END = 0";

#[derive(Debug, Clone, PartialEq)]
pub struct Annotation {
    pub id: i64,
    pub book_id: i64,
    pub book_title: String,
    pub format: String,
    pub user_type: String,
    pub user: String,
    pub timestamp: f64,
    pub annot_id: String,
    pub annot_type: String,
    pub highlighted_text: String,
    pub notes: String,
    pub title: String,
    pub color: String,
    pub location: String,
    pub raw_data: Value,
}

impl Annotation {
    fn to_extracted(&self) -> ExtractedAnnotation {
        let kind = match self.annot_type.as_str() {
            "bookmark" => AnnotationKind::Bookmark,
            "note" => AnnotationKind::Note,
            "underline" => AnnotationKind::Underline,
            _ => AnnotationKind::Highlight,
        };
        let ts = self.raw_data["timestamp"]
            .as_str()
            .map(str::to_owned)
            .filter(|s| !s.is_empty());
        ExtractedAnnotation {
            kind,
            text: if self.highlighted_text.is_empty() {
                self.title.clone()
            } else {
                self.highlighted_text.clone()
            },
            note: self.notes.clone(),
            color: (!self.color.is_empty()).then(|| self.color.clone()),
            location: self.location.clone(),
            author: None,
            timestamp: ts,
            book_title: Some(self.book_title.clone()),
            book_author: None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct NewAnnotation {
    pub book_id: i64,
    pub format: String,
    pub annot_type: String,
    pub highlighted_text: String,
    pub notes: String,
    pub title: String,
    pub color: String,
    pub location: String,
    pub annot_id: Option<String>,
    pub timestamp: Option<f64>,
    pub user_type: Option<String>,
    pub user: Option<String>,
}

fn now_epoch() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn datetime_from_epoch(epoch: f64) -> Option<chrono::DateTime<chrono::Utc>> {
    if !epoch.is_finite() {
        return None;
    }
    let secs_f = epoch.floor();
    if secs_f < (i64::MIN as f64) || secs_f >= (i64::MAX as f64) {
        return None;
    }
    let mut secs = secs_f as i64;
    let mut nanos = ((epoch - secs_f) * 1_000_000_000.0).round() as u32;
    if nanos >= 1_000_000_000 {
        secs = secs.checked_add(1)?;
        nanos -= 1_000_000_000;
    }
    chrono::DateTime::<chrono::Utc>::from_timestamp(secs, nanos)
}

fn valid_epoch(epoch: f64) -> Option<f64> {
    datetime_from_epoch(epoch).map(|_| epoch)
}

fn iso_from_epoch(epoch: f64) -> String {
    datetime_from_epoch(epoch)
        .or_else(|| datetime_from_epoch(now_epoch()))
        .map(|dt| dt.to_rfc3339())
        .unwrap_or_default()
}

fn normalize_format(raw: &str) -> String {
    raw.trim().trim_start_matches('.').to_ascii_uppercase()
}

fn normalize_kind(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "bookmark" => "bookmark",
        "note" => "note",
        "underline" => "underline",
        _ => "highlight",
    }
}

fn is_standard_annot_type(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "highlight" | "bookmark" | "note" | "underline"
    )
}

/// Stock Calibre only permits `annot_type` to be `"highlight"` or `"bookmark"`.
fn normalize_db_type(raw: &str) -> &'static str {
    if raw.trim().eq_ignore_ascii_case("bookmark") {
        "bookmark"
    } else {
        "highlight"
    }
}

fn is_removed(raw_data: &Value) -> bool {
    match raw_data.get("removed") {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().is_some_and(|v| v != 0),
        _ => false,
    }
}

/// Parse a timestamp string (RFC 3339, SQLite/KOReader, or Kindle date/datetime)
/// into a finite, representable UTC epoch timestamp in seconds.
pub fn parse_timestamp_str(raw: &str) -> Option<f64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let iso = crate::metadata::normalize_iso_string(s);
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(&iso) {
        return valid_epoch(dt.timestamp() as f64 + f64::from(dt.timestamp_subsec_nanos()) / 1e9);
    }
    let without_weekday = s.split_once(',').and_then(|(head, rest)| {
        let h = head.trim();
        (!h.is_empty() && h.bytes().all(|b| b.is_ascii_alphabetic())).then(|| rest.trim())
    });
    for candidate in std::iter::once(s).chain(without_weekday) {
        for fmt in [
            "%Y-%m-%dT%H:%M:%S%.f",
            "%Y-%m-%d %H:%M:%S%.f",
            "%Y-%m-%dT%H:%M",
            "%Y-%m-%d %H:%M",
            "%B %d, %Y %I:%M:%S %p",
            "%B %d, %Y, %I:%M %p",
            "%B %d, %Y %I:%M %p",
            "%B %d, %Y %H:%M:%S",
            "%d %B %Y %H:%M:%S",
            "%d %B %Y %I:%M:%S %p",
        ] {
            if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(candidate, fmt) {
                let utc = dt.and_utc();
                return valid_epoch(
                    utc.timestamp() as f64 + f64::from(utc.timestamp_subsec_nanos()) / 1e9,
                );
            }
        }
        for fmt in ["%Y-%m-%d", "%B %d, %Y", "%b %d, %Y", "%d %B %Y"] {
            if let Ok(d) = chrono::NaiveDate::parse_from_str(candidate, fmt)
                && let Some(dt) = d.and_hms_opt(0, 0, 0)
            {
                return valid_epoch(dt.and_utc().timestamp() as f64);
            }
        }
    }
    None
}

fn parse_timestamp_epoch(value: &Value) -> Option<f64> {
    if let Some(n) = value.as_f64().and_then(valid_epoch) {
        return Some(n);
    }
    parse_timestamp_str(value.as_str()?)
}

fn build_searchable_text(text: &str, notes: &str, title: &str) -> String {
    let mut parts = Vec::new();
    for s in [text.trim(), notes.trim(), title.trim()] {
        if !s.is_empty() && !parts.contains(&s) {
            parts.push(s);
        }
    }
    parts.join("\n")
}

fn resolved_bookmark_title(item: &NewAnnotation) -> &str {
    if !item.title.trim().is_empty() {
        item.title.trim()
    } else if !item.highlighted_text.trim().is_empty() {
        item.highlighted_text.trim()
    } else {
        "Bookmark"
    }
}

fn build_annot_data(item: &NewAnnotation, annot_id: &str, kind: &str, epoch: f64) -> Value {
    let ts_iso = iso_from_epoch(epoch);
    let color = if item.color.trim().is_empty() {
        "yellow"
    } else {
        item.color.trim()
    };
    match kind {
        "bookmark" => {
            let title = resolved_bookmark_title(item);
            let pos = item.location.trim();
            let mut obj = serde_json::Map::new();
            obj.insert("type".into(), json!("bookmark"));
            obj.insert("title".into(), json!(title));
            obj.insert("notes".into(), json!(item.notes.trim()));
            if pos.starts_with("epubcfi(") {
                obj.insert("pos_type".into(), json!("epubcfi"));
            } else if pos.contains('.')
                && pos.parse::<f64>().is_ok_and(|f| (0.0..=1.0).contains(&f))
            {
                obj.insert("pos_type".into(), json!("frac"));
            }
            obj.insert("pos".into(), json!(pos));
            obj.insert("timestamp".into(), json!(ts_iso));
            Value::Object(obj)
        }
        "underline" => {
            let trimmed_color = item.color.trim();
            let lower_color = trimmed_color.to_ascii_lowercase();
            let which = match lower_color.as_str() {
                "wavy" => "wavy",
                "strikeout" => "strikeout",
                _ => "underline",
            };
            let mut obj = serde_json::Map::new();
            obj.insert("uuid".into(), json!(annot_id));
            obj.insert("type".into(), json!("highlight"));
            obj.insert(
                "highlighted_text".into(),
                json!(item.highlighted_text.trim()),
            );
            obj.insert("notes".into(), json!(item.notes.trim()));
            obj.insert(
                "style".into(),
                json!({
                    "kind": "decoration",
                    "which": which,
                }),
            );
            if !trimmed_color.is_empty()
                && !matches!(lower_color.as_str(), "underline" | "wavy" | "strikeout")
            {
                obj.insert("color".into(), json!(trimmed_color));
            }
            obj.insert("pos".into(), json!(item.location.trim()));
            obj.insert("timestamp".into(), json!(ts_iso));
            Value::Object(obj)
        }
        "note" => json!({
            "uuid": annot_id,
            "type": "highlight",
            "highlighted_text": item.highlighted_text.trim(),
            "notes": item.notes.trim(),
            "style": {
                "kind": "color",
                "which": color,
            },
            "pos": item.location.trim(),
            "timestamp": ts_iso,
            "bindery_kind": "note",
        }),
        _ => json!({
            "uuid": annot_id,
            "type": "highlight",
            "highlighted_text": item.highlighted_text.trim(),
            "notes": item.notes.trim(),
            "style": {
                "kind": "color",
                "which": color,
            },
            "pos": item.location.trim(),
            "timestamp": ts_iso,
        }),
    }
}

fn row_to_annotation(r: &rusqlite::Row<'_>) -> rusqlite::Result<Annotation> {
    let db_type: String = r.get(8)?;
    let raw_str: String = r.get(9)?;
    let raw_data: Value = serde_json::from_str(&raw_str).unwrap_or_else(|_| json!({}));
    let highlighted_text = raw_data["highlighted_text"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let notes = raw_data["notes"].as_str().unwrap_or_default().to_owned();
    let title = raw_data["title"].as_str().unwrap_or_default().to_owned();
    let style_kind = raw_data["style"]["kind"].as_str().unwrap_or_default();
    let style_which = raw_data["style"]["which"].as_str().unwrap_or_default();
    let annot_type = if db_type.eq_ignore_ascii_case("bookmark") {
        "bookmark".to_owned()
    } else if raw_data
        .get("bindery_kind")
        .and_then(Value::as_str)
        .is_some_and(|k| k.eq_ignore_ascii_case("note"))
        || db_type.eq_ignore_ascii_case("note")
    {
        "note".to_owned()
    } else if raw_data
        .get("bindery_kind")
        .and_then(Value::as_str)
        .is_some_and(|k| k.eq_ignore_ascii_case("underline"))
        || db_type.eq_ignore_ascii_case("underline")
        || (style_kind.eq_ignore_ascii_case("decoration")
            && matches!(
                style_which.to_ascii_lowercase().as_str(),
                "underline" | "wavy" | "strikeout"
            ))
    {
        "underline".to_owned()
    } else {
        "highlight".to_owned()
    };
    let color = if style_kind.eq_ignore_ascii_case("decoration") {
        raw_data["color"].as_str().unwrap_or_default().to_owned()
    } else {
        raw_data["style"]["which"]
            .as_str()
            .or_else(|| raw_data["color"].as_str())
            .unwrap_or_default()
            .to_owned()
    };
    let location = raw_data["pos"]
        .as_str()
        .or_else(|| raw_data["start_cfi"].as_str())
        .or_else(|| raw_data["spine_name"].as_str())
        .unwrap_or_default()
        .to_owned();
    Ok(Annotation {
        id: r.get(0)?,
        book_id: r.get(1)?,
        book_title: r.get(2)?,
        format: r.get(3)?,
        user_type: r.get(4)?,
        user: r.get(5)?,
        timestamp: r.get(6)?,
        annot_id: r.get(7)?,
        annot_type,
        highlighted_text,
        notes,
        title,
        color,
        location,
        raw_data,
    })
}

fn has_annotations_table(db: &Connection) -> bool {
    db.query_row(
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name='annotations'",
        [],
        |r| r.get::<_, i64>(0),
    )
    .optional()
    .ok()
    .flatten()
    .is_some()
}

/// List annotations in the library, optionally filtered by book, format, and type.
pub fn list(
    root: &Path,
    book_id: Option<i64>,
    format: Option<&str>,
    annot_type: Option<&str>,
) -> Result<Vec<Annotation>> {
    let db = crate::connect_read(root)?;
    if !has_annotations_table(&db) {
        return Ok(Vec::new());
    }
    let fmt_filter = format
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"))
        .map(str::to_ascii_uppercase);
    let type_filter = annot_type
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"))
        .map(str::to_ascii_lowercase);
    let db_type_filter = type_filter
        .as_deref()
        .filter(|t| *t == "bookmark")
        .map(str::to_owned);
    let sql = format!(
        "SELECT a.id, a.book, COALESCE(b.title, ''), a.format, a.user_type, a.user,
                a.timestamp, a.annot_id, a.annot_type, a.annot_data
         FROM annotations a
         LEFT JOIN books b ON b.id = a.book
         WHERE (?1 IS NULL OR a.book = ?1)
           AND (?2 IS NULL OR UPPER(a.format) = ?2)
           AND {STANDARD_ANNOT_TYPES_SQL}
           AND (?3 IS NULL OR LOWER(a.annot_type) = ?3)
           AND {ACTIVE_ANNOT_SQL}
         ORDER BY a.timestamp DESC, a.id DESC"
    );
    let mut stmt = db.prepare(&sql)?;
    let rows = stmt.query_map(
        params![book_id, fmt_filter, db_type_filter],
        row_to_annotation,
    )?;
    let mut out = Vec::new();
    for row in rows {
        let ann = row?;
        if is_removed(&ann.raw_data) {
            continue;
        }
        if let Some(tf) = type_filter.as_deref()
            && !ann.annot_type.eq_ignore_ascii_case(tf)
        {
            continue;
        }
        out.push(ann);
    }
    Ok(out)
}

fn sanitize_fts_query(raw: &str) -> String {
    let tokens: Vec<String> = raw
        .split_whitespace()
        .filter_map(|tok| {
            let trimmed = tok.trim_matches(|c: char| !c.is_alphanumeric() && c != '_' && c != '*');
            let is_prefix = trimmed.ends_with('*');
            let core = trimmed.trim_matches('*');
            if core.is_empty() {
                return None;
            }
            let escaped = core.replace('"', "\"\"");
            if is_prefix {
                Some(format!("\"{escaped}\"*"))
            } else {
                Some(format!("\"{escaped}\""))
            }
        })
        .collect();
    tokens.join(" ")
}

/// Full-text search across stored annotations using Calibre's FTS5 tables
/// (`annotations_fts` or `annotations_fts_stemmed`).
pub fn search(
    root: &Path,
    query: &str,
    stemmed: bool,
    book_id: Option<i64>,
) -> Result<Vec<Annotation>> {
    let fts_query = sanitize_fts_query(query);
    if fts_query.is_empty() {
        return list(root, book_id, None, None);
    }
    let db = crate::connect_read(root)?;
    if !has_annotations_table(&db) {
        return Ok(Vec::new());
    }
    let table = if stemmed {
        "annotations_fts_stemmed"
    } else {
        "annotations_fts"
    };
    let sql = format!(
        "SELECT a.id, a.book, COALESCE(b.title, ''), a.format, a.user_type, a.user,
                a.timestamp, a.annot_id, a.annot_type, a.annot_data
         FROM {table} f
         JOIN annotations a ON a.id = f.rowid
         LEFT JOIN books b ON b.id = a.book
         WHERE {table} MATCH ?1
           AND (?2 IS NULL OR a.book = ?2)
           AND {STANDARD_ANNOT_TYPES_SQL}
           AND {ACTIVE_ANNOT_SQL}
         ORDER BY bm25({table}), a.timestamp DESC"
    );
    let mut stmt = db.prepare(&sql)?;
    let rows = stmt.query_map(params![fts_query, book_id], row_to_annotation)?;
    let mut out = Vec::new();
    for row in rows {
        let ann = row?;
        if !is_removed(&ann.raw_data) {
            out.push(ann);
        }
    }
    Ok(out)
}

struct UpsertKey {
    format: String,
    user_type: String,
    user: String,
    db_annot_type: &'static str,
    annot_id: String,
}

fn upsert_in_tx(tx: &rusqlite::Transaction<'_>, item: &NewAnnotation) -> Result<UpsertKey> {
    let searchable = build_searchable_text(&item.highlighted_text, &item.notes, &item.title);
    if searchable.is_empty() {
        return Err("Enter highlighted text, bookmark title, or a note.".into());
    }
    let format = normalize_format(&item.format);
    let kind = normalize_kind(&item.annot_type);
    let db_annot_type = normalize_db_type(kind);
    let user_type = item
        .user_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_USER_TYPE)
        .to_owned();
    let user = item
        .user
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_USER)
        .to_owned();
    let epoch = item
        .timestamp
        .and_then(valid_epoch)
        .unwrap_or_else(now_epoch);
    let annot_id = item
        .annot_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            if db_annot_type == "bookmark" {
                resolved_bookmark_title(item).to_owned()
            } else {
                Uuid::new_v4().to_string()
            }
        });
    let data = build_annot_data(item, &annot_id, kind, epoch);
    let data_str = serde_json::to_string(&data)?;

    tx.execute(
        "INSERT INTO annotations (book, format, user_type, user, timestamp, annot_id, annot_type, annot_data, searchable_text)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(book, user_type, user, format, annot_type, annot_id)
         DO UPDATE SET timestamp = excluded.timestamp,
                       annot_data = excluded.annot_data,
                       searchable_text = excluded.searchable_text",
        params![
            item.book_id,
            format,
            user_type,
            user,
            epoch,
            annot_id,
            db_annot_type,
            data_str,
            searchable,
        ],
    )?;
    tx.execute(
        "INSERT OR IGNORE INTO annotations_dirtied (book) VALUES (?1)",
        [item.book_id],
    )?;
    Ok(UpsertKey {
        format,
        user_type,
        user,
        db_annot_type,
        annot_id,
    })
}

/// Insert or update an annotation for any format on `item.book_id`.
pub fn add(root: &Path, item: &NewAnnotation) -> Result<Annotation> {
    crate::journal::recover(root)?;
    let _lock = crate::journal::LibraryLock::take(root)?;
    let mut db = crate::connect(root)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let key = upsert_in_tx(&tx, item)?;
    let saved = tx.query_row(
        "SELECT a.id, a.book, COALESCE(b.title, ''), a.format, a.user_type, a.user,
                a.timestamp, a.annot_id, a.annot_type, a.annot_data
         FROM annotations a
         LEFT JOIN books b ON b.id = a.book
         WHERE a.book = ?1 AND a.user_type = ?2 AND a.user = ?3 AND a.format = ?4
           AND a.annot_type = ?5 AND a.annot_id = ?6",
        params![
            item.book_id,
            key.user_type,
            key.user,
            key.format,
            key.db_annot_type,
            key.annot_id
        ],
        row_to_annotation,
    )?;
    tx.commit()?;
    Ok(saved)
}

/// Insert or update a batch of annotations in a single journal check, library lock,
/// and SQLite transaction.
pub fn add_many(root: &Path, items: &[NewAnnotation]) -> Result<usize> {
    if items.is_empty() {
        return Ok(0);
    }
    crate::journal::recover(root)?;
    let _lock = crate::journal::LibraryLock::take(root)?;
    let mut db = crate::connect(root)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for item in items {
        upsert_in_tx(&tx, item)?;
    }
    tx.commit()?;
    Ok(items.len())
}

/// Update an existing annotation's note and/or color.
pub fn update_note(root: &Path, id: i64, notes: &str, color: Option<&str>) -> Result<()> {
    crate::journal::recover(root)?;
    let _lock = crate::journal::LibraryLock::take(root)?;
    let mut db = crate::connect(root)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (book_id, raw_str): (i64, String) = tx
        .query_row(
            "SELECT book, annot_data FROM annotations WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or("Annotation not found")?;
    let now = now_epoch();
    let mut data: Value = serde_json::from_str(&raw_str).unwrap_or_else(|_| json!({}));
    if is_removed(&data) {
        return Err("Annotation not found".into());
    }
    if let Some(obj) = data.as_object_mut() {
        obj.insert("notes".into(), Value::String(notes.trim().to_owned()));
        if let Some(c) = color.map(str::trim).filter(|s| !s.is_empty()) {
            let is_decoration = obj
                .get("style")
                .and_then(|s| s.get("kind"))
                .and_then(Value::as_str)
                .is_some_and(|k| k.eq_ignore_ascii_case("decoration"));
            if is_decoration {
                obj.insert("color".into(), Value::String(c.to_owned()));
            } else {
                obj.insert("style".into(), json!({ "kind": "color", "which": c }));
            }
        }
        obj.insert("timestamp".into(), Value::String(iso_from_epoch(now)));
    }
    let text = data["highlighted_text"].as_str().unwrap_or_default();
    let title = data["title"].as_str().unwrap_or_default();
    let searchable = build_searchable_text(text, notes, title);
    let data_str = serde_json::to_string(&data)?;
    tx.execute(
        "UPDATE annotations SET timestamp = ?1, annot_data = ?2, searchable_text = ?3 WHERE id = ?4",
        params![now, data_str, searchable, id],
    )?;
    tx.execute(
        "INSERT OR IGNORE INTO annotations_dirtied (book) VALUES (?1)",
        [book_id],
    )?;
    tx.commit()?;
    Ok(())
}

/// Soft-delete an annotation by row id using stock Calibre's tombstone format
/// (`{"removed": true, ...}` with empty `searchable_text`) so stock Calibre's viewer
/// respects the deletion instead of resurrecting it from cached book metadata.
pub fn delete(root: &Path, id: i64) -> Result<()> {
    crate::journal::recover(root)?;
    let _lock = crate::journal::LibraryLock::take(root)?;
    let mut db = crate::connect(root)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    struct DeleteRow {
        book_id: i64,
        format: String,
        user_type: String,
        user: String,
        annot_id: String,
        annot_type: String,
        raw_str: String,
    }
    let row = tx
        .query_row(
            "SELECT book, format, user_type, user, annot_id, annot_type, annot_data
             FROM annotations WHERE id = ?1",
            [id],
            |r| {
                Ok(DeleteRow {
                    book_id: r.get(0)?,
                    format: r.get(1)?,
                    user_type: r.get(2)?,
                    user: r.get(3)?,
                    annot_id: r.get(4)?,
                    annot_type: r.get(5)?,
                    raw_str: r.get(6)?,
                })
            },
        )
        .optional()?;
    if let Some(DeleteRow {
        book_id,
        format,
        user_type,
        user,
        annot_id,
        annot_type,
        raw_str,
    }) = row
    {
        let is_standard = is_standard_annot_type(&annot_type);
        let db_type = if is_standard {
            normalize_db_type(&annot_type)
        } else {
            annot_type.as_str()
        };
        let collides = db_type != annot_type.as_str()
            && tx.query_row(
                "SELECT EXISTS(
                     SELECT 1 FROM annotations
                     WHERE book = ?1 AND user_type = ?2 AND user = ?3
                       AND format = ?4 AND annot_type = ?5 AND annot_id = ?6 AND id <> ?7
                 )",
                params![book_id, user_type, user, format, db_type, annot_id, id],
                |r| r.get::<_, bool>(0),
            )?;
        if collides {
            tx.execute("DELETE FROM annotations WHERE id = ?1", [id])?;
        } else {
            let now = now_epoch();
            let ts_iso = iso_from_epoch(now);
            let raw_data: Value = serde_json::from_str(&raw_str).unwrap_or_else(|_| json!({}));
            let tombstone = if is_standard {
                if db_type == "bookmark" {
                    let title = raw_data["title"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&annot_id);
                    json!({
                        "removed": true,
                        "timestamp": ts_iso,
                        "type": "bookmark",
                        "title": title,
                    })
                } else {
                    let uuid = raw_data["uuid"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&annot_id);
                    json!({
                        "removed": true,
                        "timestamp": ts_iso,
                        "type": "highlight",
                        "uuid": uuid,
                    })
                }
            } else {
                let mut obj = match raw_data {
                    Value::Object(map) => map,
                    _ => serde_json::Map::new(),
                };
                obj.insert("removed".into(), Value::Bool(true));
                obj.insert("timestamp".into(), Value::String(ts_iso));
                obj.entry("type".to_owned())
                    .or_insert_with(|| Value::String(db_type.to_owned()));
                Value::Object(obj)
            };
            let tombstone_str = serde_json::to_string(&tombstone)?;
            tx.execute(
                "UPDATE annotations SET timestamp = ?1, annot_type = ?2, annot_data = ?3, searchable_text = '' WHERE id = ?4",
                params![now, db_type, tombstone_str, id],
            )?;
        }
        tx.execute(
            "INSERT OR IGNORE INTO annotations_dirtied (book) VALUES (?1)",
            [book_id],
        )?;
    }
    tx.commit()?;
    Ok(())
}

pub(crate) fn copy_into(
    src_db: &Connection,
    src_book: i64,
    tx: &Connection,
    dst_book: i64,
) -> Result<usize> {
    if !has_annotations_table(src_db) {
        return Ok(0);
    }
    let sql = format!(
        "SELECT format, user_type, user, timestamp, annot_id, annot_type, annot_data, searchable_text
         FROM annotations
         WHERE book = ?1
           AND {ACTIVE_ANNOT_SQL}"
    );
    let mut stmt = src_db.prepare(&sql)?;
    type RowTuple = (String, String, String, f64, String, String, String, String);
    let items = stmt.query_map([src_book], |r| -> rusqlite::Result<RowTuple> {
        Ok((
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
            r.get(6)?,
            r.get(7)?,
        ))
    })?;
    let mut copied = 0usize;
    for item in items {
        let (format, user_type, user, timestamp, annot_id, annot_type, annot_data, searchable_text) =
            item?;
        let parsed_opt = serde_json::from_str::<Value>(&annot_data).ok();
        if let Some(ref parsed) = parsed_opt
            && is_removed(parsed)
        {
            continue;
        }
        let (db_type, normalized_data) = if is_standard_annot_type(&annot_type) {
            let db_type = normalize_db_type(&annot_type);
            let normalized = if let Some(Value::Object(mut map)) = parsed_opt {
                if normalize_stock_annot_map(&annot_type, db_type, &mut map) {
                    serde_json::to_string(&map)?
                } else {
                    annot_data
                }
            } else {
                annot_data
            };
            (db_type.to_owned(), normalized)
        } else {
            (annot_type, annot_data)
        };
        copied += tx.execute(
            "INSERT OR IGNORE INTO annotations
                (book, format, user_type, user, timestamp, annot_id, annot_type, annot_data, searchable_text)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                dst_book,
                format,
                user_type,
                user,
                timestamp,
                annot_id,
                db_type,
                normalized_data,
                searchable_text,
            ],
        )?;
    }
    if copied > 0 {
        tx.execute(
            "INSERT OR IGNORE INTO annotations_dirtied (book) VALUES (?1)",
            [dst_book],
        )?;
    }
    Ok(copied)
}

fn normalize_stock_annot_map(
    annot_type: &str,
    db_type: &str,
    map: &mut serde_json::Map<String, Value>,
) -> bool {
    let legacy_note = annot_type.trim().eq_ignore_ascii_case("note")
        || map
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|t| t.trim().eq_ignore_ascii_case("note"));
    let legacy_underline = annot_type.trim().eq_ignore_ascii_case("underline")
        || map
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|t| t.trim().eq_ignore_ascii_case("underline"));
    let mut changed = false;
    if map
        .get("type")
        .and_then(Value::as_str)
        .is_none_or(|t| t != db_type)
    {
        map.insert("type".into(), Value::String(db_type.to_owned()));
        changed = true;
    }
    if db_type == "highlight" {
        if legacy_note
            && !map
                .get("bindery_kind")
                .and_then(Value::as_str)
                .is_some_and(|k| k.eq_ignore_ascii_case("note"))
        {
            map.insert("bindery_kind".into(), Value::String("note".into()));
            changed = true;
        } else if legacy_underline {
            let has_decoration_style = map
                .get("style")
                .and_then(|s| s.get("kind"))
                .and_then(Value::as_str)
                .is_some_and(|k| k.eq_ignore_ascii_case("decoration"));
            if !has_decoration_style {
                let which = map
                    .get("style")
                    .and_then(|s| s.get("which"))
                    .and_then(Value::as_str)
                    .map(str::to_ascii_lowercase)
                    .filter(|w| matches!(w.as_str(), "underline" | "wavy" | "strikeout"))
                    .unwrap_or_else(|| "underline".to_owned());
                map.insert(
                    "style".into(),
                    json!({ "kind": "decoration", "which": which }),
                );
                changed = true;
            }
        }
    }
    changed
}

/// Export annotations in Calibre's `calibre_annotation_collection` JSON format.
pub fn export_calibre_json(root: &Path, book_id: Option<i64>) -> Result<String> {
    let items = list(root, book_id, None, None)?;
    let payload: Vec<Value> = items
        .into_iter()
        .map(|a| {
            let mut obj = a.raw_data;
            let stock_type = normalize_db_type(&a.annot_type);
            if let Some(map) = obj.as_object_mut() {
                normalize_stock_annot_map(&a.annot_type, stock_type, map);
                map.insert("format".into(), Value::String(a.format));
                map.insert("book_title".into(), Value::String(a.book_title));
            }
            obj
        })
        .collect();
    Ok(serde_json::to_string_pretty(&json!({
        "version": 1,
        "type": "calibre_annotation_collection",
        "annotations": payload,
    }))?)
}

/// Export annotations for a book or the whole library as Markdown.
pub fn export_markdown(root: &Path, book_id: Option<i64>) -> Result<String> {
    let items = list(root, book_id, None, None)?;
    let title = if book_id.is_some() {
        items
            .first()
            .map(|a| a.book_title.clone())
            .unwrap_or_else(|| "Book annotations".to_owned())
    } else {
        "Library annotations".to_owned()
    };
    let extracted: Vec<ExtractedAnnotation> = items.iter().map(Annotation::to_extracted).collect();
    Ok(to_markdown(&title, &extracted))
}

/// Export a book's annotations as W3C Web Annotation JSON-LD via native
/// `bindery_formats::annotations::to_w3c_json`.
pub fn export_w3c_json(root: &Path, book_id: i64) -> Result<String> {
    let items = list(root, Some(book_id), None, None)?;
    let extracted: Vec<ExtractedAnnotation> = items.iter().map(Annotation::to_extracted).collect();
    let iri = format!("urn:bindery:book:{book_id}");
    Ok(to_w3c_json(&iri, &extracted)?)
}

/// Import annotations from a Calibre annotation JSON export (`calibre_annotation_collection`
/// or raw JSON array), preserving stock Calibre's `annot_data` fields (`start_cfi`, `end_cfi`,
/// `spine_index`, `spine_name`, `toc_family_titles`, `pos_type`, `style`, original `timestamp`, etc.).
pub fn import_calibre_json(
    root: &Path,
    book_id: i64,
    default_format: &str,
    raw_json: &str,
) -> Result<usize> {
    let val: Value = serde_json::from_str(raw_json)?;
    let list = val
        .get("annotations")
        .and_then(Value::as_array)
        .or_else(|| val.as_array())
        .ok_or("Expected a Calibre annotations JSON array")?;
    crate::journal::recover(root)?;
    let _lock = crate::journal::LibraryLock::take(root)?;
    let mut db = crate::connect(root)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut imported = 0usize;
    for entry in list {
        if is_removed(entry) {
            continue;
        }
        let Some(src_obj) = entry.as_object() else {
            continue;
        };
        let raw_type = src_obj
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("highlight");
        let db_annot_type = normalize_db_type(raw_type);
        let format = normalize_format(
            src_obj
                .get("format")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(default_format),
        );
        let highlighted_text = src_obj
            .get("highlighted_text")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let notes = src_obj
            .get("notes")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let title = src_obj
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let searchable = build_searchable_text(highlighted_text, notes, title);
        if searchable.is_empty() {
            continue;
        }
        let epoch = src_obj
            .get("timestamp")
            .and_then(parse_timestamp_epoch)
            .unwrap_or_else(now_epoch);
        let fallback_id = || {
            ["uuid", "id"]
                .into_iter()
                .find_map(|key| {
                    src_obj
                        .get(key)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| Uuid::new_v4().to_string())
        };
        let annot_id = if db_annot_type == "bookmark" && !title.trim().is_empty() {
            title.trim().to_owned()
        } else {
            fallback_id()
        };
        let mut preserved = src_obj.clone();
        preserved.remove("format");
        preserved.remove("book_title");
        normalize_stock_annot_map(raw_type, db_annot_type, &mut preserved);
        if db_annot_type == "highlight"
            && !preserved
                .get("uuid")
                .is_some_and(|v| v.as_str().is_some_and(|s| !s.trim().is_empty()))
        {
            preserved.insert("uuid".into(), Value::String(annot_id.clone()));
        }
        if !preserved
            .get("timestamp")
            .is_some_and(|v| v.as_str().is_some_and(|s| !s.trim().is_empty()))
        {
            preserved.insert("timestamp".into(), Value::String(iso_from_epoch(epoch)));
        }
        let data_str = serde_json::to_string(&Value::Object(preserved))?;
        tx.execute(
            "INSERT INTO annotations (book, format, user_type, user, timestamp, annot_id, annot_type, annot_data, searchable_text)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(book, user_type, user, format, annot_type, annot_id)
             DO UPDATE SET timestamp = excluded.timestamp,
                           annot_data = excluded.annot_data,
                           searchable_text = excluded.searchable_text",
            params![
                book_id,
                format,
                DEFAULT_USER_TYPE,
                DEFAULT_USER,
                epoch,
                annot_id,
                db_annot_type,
                data_str,
                searchable,
            ],
        )?;
        imported += 1;
    }
    if imported > 0 {
        tx.execute(
            "INSERT OR IGNORE INTO annotations_dirtied (book) VALUES (?1)",
            [book_id],
        )?;
    }
    tx.commit()?;
    Ok(imported)
}

fn import_extracted(
    root: &Path,
    book_id: i64,
    format: &str,
    items: &[ExtractedAnnotation],
    user: &str,
) -> Result<usize> {
    // Skip empty items before counting bookmark titles so skipped empty bookmarks
    // never trigger needless ` ({loc})` disambiguation.
    let non_empty: Vec<&ExtractedAnnotation> = items
        .iter()
        .filter(|item| !(item.text.trim().is_empty() && item.note.trim().is_empty()))
        .collect();
    // Count duplicate bookmark titles so we only append ` ({loc})` when needed for uniqueness.
    let mut bookmark_title_counts = std::collections::HashMap::<String, usize>::new();
    for item in &non_empty {
        if item.kind == AnnotationKind::Bookmark {
            let base = if item.text.trim().is_empty() {
                "Bookmark"
            } else {
                item.text.trim()
            };
            *bookmark_title_counts.entry(base.to_owned()).or_default() += 1;
        }
    }
    let mut used_bookmark_ids = std::collections::HashSet::<String>::new();
    let mut batch = Vec::with_capacity(non_empty.len());
    for item in non_empty {
        let (title, text) = if item.kind == AnnotationKind::Bookmark {
            (item.text.clone(), String::new())
        } else {
            (String::new(), item.text.clone())
        };
        let (final_title, stable_id) = if item.kind == AnnotationKind::Bookmark {
            let base = if title.trim().is_empty() {
                "Bookmark".to_owned()
            } else {
                title.trim().to_owned()
            };
            let mut candidate = if bookmark_title_counts.get(&base).copied().unwrap_or(0) > 1
                && !item.location.trim().is_empty()
            {
                format!("{base} ({})", item.location.trim())
            } else {
                base
            };
            if !used_bookmark_ids.insert(candidate.clone()) {
                let mut n = 2usize;
                loop {
                    let next = format!("{candidate} #{n}");
                    if used_bookmark_ids.insert(next.clone()) {
                        candidate = next;
                        break;
                    }
                    n += 1;
                }
            }
            (candidate.clone(), candidate)
        } else {
            let sid = format!(
                "{}:{}:{}:{}",
                item.kind.as_label(),
                item.location,
                text.chars().take(64).collect::<String>(),
                item.note.chars().take(64).collect::<String>()
            );
            (title, sid)
        };
        let timestamp = item.timestamp.as_deref().and_then(parse_timestamp_str);
        batch.push(NewAnnotation {
            book_id,
            format: format.to_owned(),
            annot_type: item.kind.as_label().to_owned(),
            highlighted_text: text,
            notes: item.note.clone(),
            title: final_title,
            color: item.color.clone().unwrap_or_else(|| "yellow".to_owned()),
            location: item.location.clone(),
            annot_id: Some(stable_id),
            timestamp,
            user: Some(user.to_owned()),
            ..Default::default()
        });
    }
    add_many(root, &batch)
}

/// Serialize all annotations for `book_id` (including tombstones) into stock Calibre's
/// `metadata.opf` `<meta name="calibre:annotation">` JSON payload format:
/// `{"format": ..., "user_type": ..., "user": ..., "annotation": {...}}`.
pub(crate) fn serialize_for_opf(db: &Connection, book_id: i64) -> Result<Vec<String>> {
    let Ok(mut stmt) = db.prepare(
        "SELECT format, user_type, user, annot_data
         FROM annotations
         WHERE book = ?1
         ORDER BY id",
    ) else {
        return Ok(Vec::new());
    };
    let rows = stmt.query_map([book_id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (fmt, user_type, user, raw_data) = row?;
        let Ok(annot) = serde_json::from_str::<Value>(&raw_data) else {
            continue;
        };
        let payload = json!({
            "format": fmt,
            "user_type": user_type,
            "user": user,
            "annotation": annot,
        });
        out.push(serde_json::to_string(&payload)?);
    }
    Ok(out)
}

/// Restore stock Calibre `<meta name="calibre:annotation">` entries from a `metadata.opf`
/// sidecar into the `annotations` table inside an active database recovery transaction.
pub(crate) fn restore_opf_annotations(
    tx: &Connection,
    book_id: i64,
    entries: &[Value],
) -> Result<()> {
    for entry in entries {
        let Some(annot) = entry.get("annotation").filter(|v| v.is_object()) else {
            continue;
        };
        let format = entry["format"]
            .as_str()
            .map(|s| s.trim().to_ascii_uppercase())
            .unwrap_or_default();
        let user_type = entry["user_type"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_USER_TYPE);
        let user = entry["user"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_USER);
        let raw_type = annot["type"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("highlight")
            .to_ascii_lowercase();
        let db_type = match raw_type.as_str() {
            "bookmark" => "bookmark",
            "highlight" | "note" | "underline" => "highlight",
            _ => raw_type.as_str(),
        };
        let non_empty_str = |v: &Value| {
            v.as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        let annot_id = if db_type == "bookmark" {
            non_empty_str(&annot["title"]).or_else(|| non_empty_str(&annot["uuid"]))
        } else {
            non_empty_str(&annot["uuid"]).or_else(|| non_empty_str(&annot["title"]))
        }
        .unwrap_or_else(|| Uuid::new_v4().to_string());
        let timestamp = annot
            .get("timestamp")
            .and_then(parse_timestamp_epoch)
            .unwrap_or_else(now_epoch);
        let removed = is_removed(annot);
        let searchable = if removed {
            String::new()
        } else {
            build_searchable_text(
                annot["highlighted_text"].as_str().unwrap_or_default(),
                annot["notes"].as_str().unwrap_or_default(),
                annot["title"].as_str().unwrap_or_default(),
            )
        };
        let data_str = if matches!(raw_type.as_str(), "note" | "underline")
            && let Some(mut map) = annot.as_object().cloned()
        {
            normalize_stock_annot_map(&raw_type, db_type, &mut map);
            serde_json::to_string(&map)?
        } else {
            serde_json::to_string(annot)?
        };
        tx.execute(
            "INSERT INTO annotations (book, format, user_type, user, timestamp, annot_id, annot_type, annot_data, searchable_text)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(book, user_type, user, format, annot_type, annot_id)
             DO UPDATE SET timestamp = excluded.timestamp,
                           annot_data = excluded.annot_data,
                           searchable_text = excluded.searchable_text
             WHERE excluded.timestamp >= annotations.timestamp",
            params![
                book_id,
                format,
                user_type,
                user,
                timestamp,
                annot_id,
                db_type,
                data_str,
                searchable,
            ],
        )?;
    }
    Ok(())
}

/// Import annotations from a file (`.pdf`, `.json`/`.calibre-annotations`, Kindle `.txt`,
/// or KOReader `.lua`) onto a book in the library.
pub fn import_from_file(
    root: &Path,
    book_id: i64,
    default_format: &str,
    path: &Path,
) -> Result<usize> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match ext.as_str() {
        "pdf" => {
            let items = extract_pdf_annotations(path)?;
            import_extracted(root, book_id, "PDF", &items, "pdf")
        }
        "json" | "calibre-annotations" => {
            let raw = fs::read_to_string(path)?;
            import_calibre_json(root, book_id, default_format, &raw)
        }
        "lua" => {
            let bytes = fs::read(path)?;
            let raw = String::from_utf8_lossy(&bytes);
            let items = parse_koreader_lua(&raw);
            import_extracted(root, book_id, default_format, &items, "koreader")
        }
        _ => {
            let bytes = fs::read(path)?;
            let raw = String::from_utf8_lossy(&bytes);
            let items = parse_kindle_clippings(&raw);
            import_extracted(root, book_id, default_format, &items, "kindle")
        }
    }
}

/// Scan any attached PDF formats on `book_id` and import their embedded annotations
/// into `metadata.db`.
pub fn import_book_embedded(root: &Path, book_id: i64) -> Result<usize> {
    let lib = crate::library::Library::open(root)?;
    let book = lib
        .books
        .iter()
        .find(|b| b.id == book_id)
        .ok_or("Book not found in library")?;
    let mut total = 0usize;
    for fmt in &book.formats {
        if fmt.name.eq_ignore_ascii_case("pdf") {
            let path = book.file(root, fmt)?;
            let items = extract_pdf_annotations(&path)?;
            total += import_extracted(root, book_id, "PDF", &items, "pdf")?;
        }
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annotations_crud_fts_search_merge_and_exports_work_across_formats() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("AnnLib");
        crate::create(&lib).unwrap();
        let f1 = dir.path().join("book1.epub");
        let f2 = dir.path().join("book2.fb2");
        fs::write(&f1, b"epub").unwrap();
        fs::write(&f2, b"fb2").unwrap();
        let id1 = crate::add(
            &lib,
            &f1,
            &crate::Import {
                title: "Dune".into(),
                authors: vec!["Frank Herbert".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let id2 = crate::add(
            &lib,
            &f2,
            &crate::Import {
                title: "Dune Companion".into(),
                authors: vec!["Frank Herbert".into()],
                ..Default::default()
            },
        )
        .unwrap();

        // Add annotations across multiple distinct formats (EPUB, KFX, FB2, PDF).
        let a1 = add(
            &lib,
            &NewAnnotation {
                book_id: id1,
                format: "epub".into(),
                annot_type: "highlight".into(),
                highlighted_text: "Fear is the mind-killer.".into(),
                notes: "Bene Gesserit litany".into(),
                color: "yellow".into(),
                location: "ch1:p2".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let _a2 = add(
            &lib,
            &NewAnnotation {
                book_id: id1,
                format: "kfx".into(),
                annot_type: "bookmark".into(),
                title: "Arrakis arrival".into(),
                location: "loc:420".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let _a3 = add(
            &lib,
            &NewAnnotation {
                book_id: id2,
                format: "fb2".into(),
                annot_type: "note".into(),
                notes: "Sandworm ecology notes".into(),
                ..Default::default()
            },
        )
        .unwrap();

        assert_eq!(list(&lib, Some(id1), None, None).unwrap().len(), 2);
        assert_eq!(list(&lib, Some(id1), Some("KFX"), None).unwrap().len(), 1);

        // FTS5 search + stemmed search
        let hits = search(&lib, "litany", false, None).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, a1.id);

        // Library search query annotations:true / annotations:sandworm
        let opened = crate::library::Library::open(&lib).unwrap();
        let matching_all = opened.search("annotations:true");
        assert!(matching_all.matches(&opened.books[0]));
        let matching_word = opened.search("annotations:sandworm");
        assert_eq!(
            opened
                .books
                .iter()
                .filter(|b| matching_word.matches(b))
                .count(),
            1
        );

        // Update note & re-search
        update_note(&lib, a1.id, "Updated desert wisdom", Some("green")).unwrap();
        assert_eq!(search(&lib, "wisdom", false, None).unwrap().len(), 1);

        // Exports (Markdown, W3C JSON-LD, Calibre JSON) + re-import
        let md = export_markdown(&lib, Some(id1)).unwrap();
        assert!(md.contains("Fear is the mind-killer."));
        assert!(md.contains("Updated desert wisdom"));
        let w3c = export_w3c_json(&lib, id1).unwrap();
        assert!(w3c.contains("http://www.w3.org/ns/anno.jsonld"));
        let cal_json = export_calibre_json(&lib, Some(id1)).unwrap();
        assert!(cal_json.contains("calibre_annotation_collection"));

        // Merge id2 into id1 preserves id2's FB2 annotation!
        crate::bulk::merge_books(&lib, id1, &[id2], true).unwrap();
        assert_eq!(list(&lib, Some(id1), None, None).unwrap().len(), 3);
        assert_eq!(list(&lib, Some(id1), Some("FB2"), None).unwrap().len(), 1);

        // Delete works cleanly and updating a deleted tombstone is rejected without re-indexing.
        delete(&lib, a1.id).unwrap();
        assert_eq!(list(&lib, Some(id1), None, None).unwrap().len(), 2);
        assert!(update_note(&lib, a1.id, "zombie note", None).is_err());
        assert!(search(&lib, "zombie", false, None).unwrap().is_empty());

        // Re-import Calibre JSON restores deleted annotation
        let reimported = import_calibre_json(&lib, id1, "EPUB", &cal_json).unwrap();
        assert_eq!(reimported, 2);
        assert_eq!(list(&lib, Some(id1), None, None).unwrap().len(), 3);
    }

    #[test]
    fn import_extracted_bookmarks_keep_distinct_ids_and_copy_normalizes_legacy_rows() {
        let dir = tempfile::tempdir().unwrap();
        let src_lib = dir.path().join("SrcAnnLib");
        let dst_lib = dir.path().join("DstAnnLib");
        crate::create(&src_lib).unwrap();
        crate::create(&dst_lib).unwrap();
        let f1 = dir.path().join("b1.epub");
        fs::write(&f1, b"epub").unwrap();
        let src_id = crate::add(
            &src_lib,
            &f1,
            &crate::Import {
                title: "Source Book".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let dst_id = crate::add(
            &dst_lib,
            &f1,
            &crate::Import {
                title: "Dest Book".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
        )
        .unwrap();

        // Two distinct bookmarks with the same/empty location must not overwrite each other.
        let extracted = vec![
            ExtractedAnnotation {
                kind: AnnotationKind::Bookmark,
                text: "Chapter 1".into(),
                note: String::new(),
                color: None,
                location: String::new(),
                author: None,
                timestamp: Some("2026-04-01T12:30:00Z".into()),
                book_title: None,
                book_author: None,
            },
            ExtractedAnnotation {
                kind: AnnotationKind::Bookmark,
                text: "Chapter 2".into(),
                note: String::new(),
                color: None,
                location: String::new(),
                author: None,
                timestamp: Some("2026-04-02 14:22:00".into()),
                book_title: None,
                book_author: None,
            },
        ];
        assert_eq!(
            import_extracted(&src_lib, src_id, "EPUB", &extracted, "koreader").unwrap(),
            2
        );
        let bookmarks = list(&src_lib, Some(src_id), None, Some("bookmark")).unwrap();
        assert_eq!(bookmarks.len(), 2);
        assert_ne!(bookmarks[0].annot_id, bookmarks[1].annot_id);
        let ch1 = bookmarks.iter().find(|b| b.title == "Chapter 1").unwrap();
        let ch2 = bookmarks.iter().find(|b| b.title == "Chapter 2").unwrap();
        assert_eq!(
            ch1.raw_data["timestamp"].as_str(),
            Some("2026-04-01T12:30:00+00:00")
        );
        assert_eq!(
            ch2.raw_data["timestamp"].as_str(),
            Some("2026-04-02T14:22:00+00:00")
        );

        // Insert legacy `"note"` and `"underline"` rows into src_db and copy to dst_db.
        {
            let db = crate::connect(&src_lib).unwrap();
            db.execute(
                "INSERT INTO annotations (book, format, user_type, user, timestamp, annot_id, annot_type, annot_data, searchable_text)
                 VALUES (?1, 'EPUB', 'local', 'viewer', 100.0, 'legacy-note-1', 'note', ?2, 'Passage\nThought')",
                params![
                    src_id,
                    json!({
                        "uuid": "legacy-note-1",
                        "type": "note",
                        "highlighted_text": "Passage",
                        "notes": "Thought"
                    })
                    .to_string(),
                ],
            )
            .unwrap();
            db.execute(
                "INSERT INTO annotations (book, format, user_type, user, timestamp, annot_id, annot_type, annot_data, searchable_text)
                 VALUES (?1, 'EPUB', 'local', 'viewer', 101.0, 'legacy-ul-1', 'underline', ?2, 'Line')",
                params![
                    src_id,
                    json!({
                        "uuid": "legacy-ul-1",
                        "type": "underline",
                        "highlighted_text": "Line"
                    })
                    .to_string(),
                ],
            )
            .unwrap();
        }
        assert_eq!(
            copy_into(
                &crate::connect_read(&src_lib).unwrap(),
                src_id,
                &crate::connect(&dst_lib).unwrap(),
                dst_id
            )
            .unwrap(),
            4
        );

        // Verify raw SQL + JSON are stock-Calibre-safe AND Bindery preserves note/underline kinds.
        let dst_db = crate::connect_read(&dst_lib).unwrap();
        let (note_db_type, note_json): (String, String) = dst_db
            .query_row(
                "SELECT annot_type, annot_data FROM annotations WHERE book=?1 AND annot_id='legacy-note-1'",
                [dst_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        let note_val: Value = serde_json::from_str(&note_json).unwrap();
        assert_eq!(note_db_type, "highlight");
        assert_eq!(note_val["type"], "highlight");
        assert_eq!(note_val["bindery_kind"], "note");

        let (ul_db_type, ul_json): (String, String) = dst_db
            .query_row(
                "SELECT annot_type, annot_data FROM annotations WHERE book=?1 AND annot_id='legacy-ul-1'",
                [dst_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        let ul_val: Value = serde_json::from_str(&ul_json).unwrap();
        assert_eq!(ul_db_type, "highlight");
        assert_eq!(ul_val["type"], "highlight");
        assert_eq!(ul_val["style"]["kind"], "decoration");

        let copied_list = list(&dst_lib, Some(dst_id), None, None).unwrap();
        assert!(
            copied_list
                .iter()
                .any(|a| a.annot_id == "legacy-note-1" && a.annot_type == "note")
        );
        assert!(
            copied_list
                .iter()
                .any(|a| a.annot_id == "legacy-ul-1" && a.annot_type == "underline")
        );
    }

    #[test]
    fn timestamps_handle_weekday_datetime_subseconds_and_invalid_epochs_and_skip_empty_bookmarks() {
        // Weekday + datetime and compact ISO offsets (+0000 / -0500) parse cleanly.
        let epoch = parse_timestamp_str("Monday, April 1, 2026 10:01:00 AM").unwrap();
        assert_eq!(iso_from_epoch(epoch), "2026-04-01T10:01:00+00:00");
        assert_eq!(
            iso_from_epoch(parse_timestamp_str("2026-04-01 10:01:00+0000").unwrap()),
            "2026-04-01T10:01:00+00:00"
        );
        assert_eq!(
            iso_from_epoch(parse_timestamp_str("2026-04-01T05:01:00-0500").unwrap()),
            "2026-04-01T10:01:00+00:00"
        );

        // Subsecond nanos are preserved in ISO serialization.
        let with_subsec = epoch + 0.25;
        assert_eq!(iso_from_epoch(with_subsec), "2026-04-01T10:01:00.250+00:00");

        // Non-finite and out-of-range epochs are rejected and fall back safely.
        assert!(parse_timestamp_epoch(&json!(1e30)).is_none());
        assert!(valid_epoch(f64::NAN).is_none());
        assert!(valid_epoch(f64::INFINITY).is_none());
        assert!(valid_epoch(1e20).is_none());
        assert!(!iso_from_epoch(f64::NAN).is_empty());
        assert!(!iso_from_epoch(1e30).is_empty());

        // Skipped empty bookmarks must not cause a single real bookmark to get ` ({loc})`.
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("BmLib");
        crate::create(&lib).unwrap();
        let f = dir.path().join("book.epub");
        fs::write(&f, b"epub").unwrap();
        let book_id = crate::add(
            &lib,
            &f,
            &crate::Import {
                title: "Book".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
        )
        .unwrap();

        let extracted = vec![
            ExtractedAnnotation {
                kind: AnnotationKind::Bookmark,
                text: String::new(),
                note: String::new(),
                color: None,
                location: "p1".into(),
                author: None,
                timestamp: None,
                book_title: None,
                book_author: None,
            },
            ExtractedAnnotation {
                kind: AnnotationKind::Bookmark,
                text: "Bookmark".into(),
                note: String::new(),
                color: None,
                location: "p2".into(),
                author: None,
                timestamp: None,
                book_title: None,
                book_author: None,
            },
        ];
        assert_eq!(
            import_extracted(&lib, book_id, "EPUB", &extracted, "kindle").unwrap(),
            1
        );
        let bms = list(&lib, Some(book_id), None, Some("bookmark")).unwrap();
        assert_eq!(bms.len(), 1);
        assert_eq!(bms[0].annot_id, "Bookmark");
        assert_eq!(bms[0].title, "Bookmark");

        // Non-finite epoch on add falls back to now_epoch() without panicking or storing NaN.
        let saved = add(
            &lib,
            &NewAnnotation {
                book_id,
                format: "EPUB".into(),
                annot_type: "highlight".into(),
                highlighted_text: "Safe timestamp".into(),
                timestamp: Some(f64::NAN),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(saved.timestamp.is_finite());
        assert!(
            saved.raw_data["timestamp"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
        );

        // OPF restore handles empty-string primary IDs, numeric tombstones, last-read types,
        // duplicate timestamp ordering, and backup_metadata prunes orphan dirtied rows.
        let mut conn = crate::connect(&lib).unwrap();
        {
            let tx = conn.transaction().unwrap();
            let entries = vec![
                json!({
                    "format": "EPUB",
                    "user_type": "local",
                    "user": "viewer",
                    "annotation": {
                        "type": "bookmark",
                        "title": "   ",
                        "uuid": "bm-fallback-uuid",
                        "timestamp": "2026-04-02T10:00:00Z"
                    }
                }),
                json!({
                    "format": "EPUB",
                    "user_type": "local",
                    "user": "viewer",
                    "annotation": {
                        "type": "highlight",
                        "uuid": "dup-id",
                        "removed": 1,
                        "highlighted_text": "Should stay tombstoned",
                        "timestamp": "2026-04-03T10:00:00Z"
                    }
                }),
                json!({
                    "format": "EPUB",
                    "user_type": "local",
                    "user": "viewer",
                    "annotation": {
                        "type": "highlight",
                        "uuid": "dup-id",
                        "highlighted_text": "Older duplicate must not resurrect",
                        "timestamp": "2026-04-01T10:00:00Z"
                    }
                }),
                json!({
                    "format": "EPUB",
                    "user_type": "local",
                    "user": "viewer",
                    "annotation": {
                        "type": "last-read",
                        "uuid": "lr-1",
                        "pos": "epubcfi(/2/4)",
                        "timestamp": "2026-04-02T10:00:00Z"
                    }
                }),
            ];
            restore_opf_annotations(&tx, book_id, &entries).unwrap();
            tx.execute(
                "INSERT OR IGNORE INTO annotations_dirtied (book) VALUES (999999)",
                [],
            )
            .unwrap();
            tx.commit().unwrap();
        }
        let (dup_data, dup_search): (String, String) = conn
            .query_row(
                "SELECT annot_data, searchable_text FROM annotations WHERE book=?1 AND annot_id='dup-id'",
                [book_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(dup_data.contains("\"removed\":1"));
        assert_eq!(dup_search, "");
        let bm_id: String = conn
            .query_row(
                "SELECT annot_id FROM annotations WHERE book=?1 AND annot_id='bm-fallback-uuid'",
                [book_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(bm_id, "bm-fallback-uuid");
        let lr_type: String = conn
            .query_row(
                "SELECT annot_type FROM annotations WHERE book=?1 AND annot_id='lr-1'",
                [book_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(lr_type, "last-read");
        drop(conn);

        crate::backup_metadata(&lib, false).unwrap();
        let conn = crate::connect(&lib).unwrap();
        let orphans: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM annotations_dirtied WHERE book = 999999",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(orphans, 0);
    }

    #[test]
    fn update_note_preserves_underline_decoration_and_clippings_decode_lossily() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();
        let book_id = crate::add_checked(
            &lib,
            None,
            &crate::Import {
                title: "Notes Book".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
            true,
        )
        .unwrap()
        .unwrap();

        let created = add(
            &lib,
            &NewAnnotation {
                book_id,
                format: "EPUB".into(),
                annot_type: "underline".into(),
                highlighted_text: "Underlined passage".into(),
                notes: "initial".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(created.annot_type, "underline");

        update_note(&lib, created.id, "updated note", Some("blue")).unwrap();
        let items = list(&lib, Some(book_id), None, None).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].annot_type, "underline");
        assert_eq!(items[0].notes, "updated note");
        assert_eq!(items[0].color, "blue");
        assert_eq!(items[0].raw_data["style"]["kind"], "decoration");

        // Non-UTF-8 bytes in Kindle My Clippings.txt decode lossily instead of failing.
        let clip_path = dir.path().join("My Clippings.txt");
        let mut raw = b"Notes Book (Author)\r\n- Your Highlight on Location 10-12 | Added on Monday, January 1, 2024 12:00:00 PM\r\n\r\nValid text ".to_vec();
        raw.extend_from_slice(&[0xff, 0xfe]);
        raw.extend_from_slice(b" tail\r\n==========\r\n");
        fs::write(&clip_path, raw).unwrap();
        let imported = import_from_file(&lib, book_id, "AZW3", &clip_path).unwrap();
        assert_eq!(imported, 1);

        // Creating an underline with an explicit color preserves both decoration style and color.
        let colored = add(
            &lib,
            &NewAnnotation {
                book_id,
                format: "EPUB".into(),
                annot_type: "underline".into(),
                highlighted_text: "Colored underline".into(),
                color: "green".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(colored.annot_type, "underline");
        assert_eq!(colored.color, "green");
        assert_eq!(colored.raw_data["style"]["kind"], "decoration");
        assert_eq!(colored.raw_data["style"]["which"], "underline");

        // Non-UTF-8 bytes in KOReader .lua sidecars decode lossily instead of failing.
        let lua_path = dir.path().join("metadata.epub.lua");
        let mut lua_raw = br#"return {
    ["annotations"] = {
        [1] = {
            ["drawer"] = "lighten",
            ["text"] = "KOReader text "#
            .to_vec();
        lua_raw.extend_from_slice(&[0xff, 0xfe]);
        lua_raw.extend_from_slice(
            br#" tail",
            ["note"] = "sidecar note",
            ["datetime"] = "2024-05-01 10:00:00",
        },
    },
}
"#,
        );
        fs::write(&lua_path, lua_raw).unwrap();
        let lua_imported = import_from_file(&lib, book_id, "EPUB", &lua_path).unwrap();
        assert_eq!(lua_imported, 1);
    }

    #[test]
    fn last_read_malformed_json_and_opf_legacy_note_underline_preserve_integrity() {
        let dir = tempfile::tempdir().unwrap();
        let src_lib = dir.path().join("SrcLib");
        let dst_lib = dir.path().join("DstLib");
        crate::create(&src_lib).unwrap();
        crate::create(&dst_lib).unwrap();
        let src_id = crate::add_checked(
            &src_lib,
            None,
            &crate::Import {
                title: "Source".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
            true,
        )
        .unwrap()
        .unwrap();
        let dst_id = crate::add_checked(
            &dst_lib,
            None,
            &crate::Import {
                title: "Dest".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
            true,
        )
        .unwrap()
        .unwrap();

        let mut conn = crate::connect(&src_lib).unwrap();
        {
            let tx = conn.transaction().unwrap();
            let entries = vec![
                json!({
                    "format": "EPUB",
                    "user_type": "local",
                    "user": "viewer",
                    "annotation": {
                        "type": "last-read",
                        "uuid": "lr-keep",
                        "pos": "epubcfi(/6/4!/4/2)",
                        "timestamp": "2026-04-02T10:00:00Z"
                    }
                }),
                json!({
                    "format": "EPUB",
                    "user_type": "local",
                    "user": "viewer",
                    "annotation": {
                        "type": "note",
                        "uuid": "opf-note-1",
                        "highlighted_text": "Noted text",
                        "notes": "Marginalia",
                        "timestamp": "2026-04-02T11:00:00Z"
                    }
                }),
                json!({
                    "format": "EPUB",
                    "user_type": "local",
                    "user": "viewer",
                    "annotation": {
                        "type": "underline",
                        "uuid": "opf-ul-1",
                        "highlighted_text": "Underlined text",
                        "timestamp": "2026-04-02T12:00:00Z"
                    }
                }),
            ];
            restore_opf_annotations(&tx, src_id, &entries).unwrap();
            // Also insert a row with malformed JSON and give last-read searchable text
            // to verify Library::open() and annotations: search tolerate malformed JSON
            // and exclude non-standard annotation types.
            tx.execute(
                "UPDATE annotations SET searchable_text = 'Last read secret' WHERE book=?1 AND annot_id='lr-keep'",
                [src_id],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO annotations (book, format, user_type, user, timestamp, annot_id, annot_type, annot_data, searchable_text)
                 VALUES (?1, 'EPUB', 'local', 'viewer', 10.0, 'bad-json', 'highlight', '{not-json', 'Broken JSON searchable')",
                [src_id],
            )
            .unwrap();
            tx.commit().unwrap();
        }
        drop(conn);

        // Library::open() succeeds with malformed JSON and excludes last-read from annotations: search.
        let opened = crate::library::Library::open(&src_lib).unwrap();
        let match_marginalia = opened.search_checked("annotations:Marginalia").unwrap();
        let match_bad_json = opened
            .search_checked("annotations:\"Broken JSON searchable\"")
            .unwrap();
        let match_last_read = opened
            .search_checked("annotations:\"Last read secret\"")
            .unwrap();
        assert!(
            opened
                .books
                .iter()
                .any(|b| b.id == src_id && match_marginalia.matches(b))
        );
        assert!(
            opened
                .books
                .iter()
                .any(|b| b.id == src_id && match_bad_json.matches(b))
        );
        assert!(
            !opened
                .books
                .iter()
                .any(|b| b.id == src_id && match_last_read.matches(b))
        );

        // list(), search(), and export_calibre_json() exclude last-read and tolerate malformed JSON.
        let items = list(&src_lib, Some(src_id), None, None).unwrap();
        assert!(!items.iter().any(|a| a.annot_id == "lr-keep"));
        assert!(
            items
                .iter()
                .any(|a| a.annot_id == "opf-note-1" && a.annot_type == "note")
        );
        assert!(
            items
                .iter()
                .any(|a| a.annot_id == "opf-ul-1" && a.annot_type == "underline")
        );
        assert!(items.iter().any(|a| a.annot_id == "bad-json"));
        let hits = search(&src_lib, "Marginalia", false, Some(src_id)).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].annot_id, "opf-note-1");
        let exported = export_calibre_json(&src_lib, Some(src_id)).unwrap();
        assert!(!exported.contains("lr-keep"));

        // copy_into preserves last-read verbatim and tolerates malformed JSON rows.
        assert_eq!(
            copy_into(
                &crate::connect_read(&src_lib).unwrap(),
                src_id,
                &crate::connect(&dst_lib).unwrap(),
                dst_id,
            )
            .unwrap(),
            4
        );
        let dst_db = crate::connect_read(&dst_lib).unwrap();
        let (copied_lr_type, copied_lr_data): (String, String) = dst_db
            .query_row(
                "SELECT annot_type, annot_data FROM annotations WHERE book=?1 AND annot_id='lr-keep'",
                [dst_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(copied_lr_type, "last-read");
        assert!(copied_lr_data.contains("\"last-read\""));
        let lr_row_id: i64 = dst_db
            .query_row(
                "SELECT id FROM annotations WHERE book=?1 AND annot_id='lr-keep'",
                [dst_id],
                |r| r.get(0),
            )
            .unwrap();
        drop(dst_db);

        // delete() on a non-standard row preserves its annot_type instead of rewriting to highlight.
        delete(&dst_lib, lr_row_id).unwrap();
        let dst_db = crate::connect_read(&dst_lib).unwrap();
        let (deleted_lr_type, deleted_lr_data): (String, String) = dst_db
            .query_row(
                "SELECT annot_type, annot_data FROM annotations WHERE id=?1",
                [lr_row_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(deleted_lr_type, "last-read");
        let deleted_val: Value = serde_json::from_str(&deleted_lr_data).unwrap();
        assert_eq!(deleted_val["removed"], true);
        assert_eq!(deleted_val["type"], "last-read");
    }

    #[test]
    fn delete_colliding_legacy_rows_and_import_underline_and_blank_uuid() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();
        let book_id = crate::add_checked(
            &lib,
            None,
            &crate::Import {
                title: "Legacy".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
            true,
        )
        .unwrap()
        .unwrap();

        // Seed legacy 'note' and 'underline' rows, then export and re-import to create
        // normalized 'highlight' rows sharing the same annot_id.
        let (legacy_note_id, legacy_ul_id) = {
            let db = crate::connect(&lib).unwrap();
            db.execute(
                "INSERT INTO annotations (book, format, user_type, user, timestamp, annot_id, annot_type, annot_data, searchable_text)
                 VALUES (?1, 'EPUB', 'local', 'viewer', 100.0, 'shared-note', 'note', ?2, 'Note text')",
                params![
                    book_id,
                    json!({
                        "uuid": "shared-note",
                        "type": "note",
                        "highlighted_text": "Note text",
                    })
                    .to_string(),
                ],
            )
            .unwrap();
            let note_id = db.last_insert_rowid();
            db.execute(
                "INSERT INTO annotations (book, format, user_type, user, timestamp, annot_id, annot_type, annot_data, searchable_text)
                 VALUES (?1, 'epub', 'local', 'viewer', 101.0, 'shared-ul', 'underline', ?2, 'UL text')",
                params![
                    book_id,
                    json!({
                        "uuid": "shared-ul",
                        "type": "underline",
                        "highlighted_text": "UL text",
                    })
                    .to_string(),
                ],
            )
            .unwrap();
            (note_id, db.last_insert_rowid())
        };

        let exported = export_calibre_json(&lib, Some(book_id)).unwrap();
        assert_eq!(
            import_calibre_json(&lib, book_id, "EPUB", &exported).unwrap(),
            2
        );
        {
            let db = crate::connect(&lib).unwrap();
            db.execute("DELETE FROM annotations_dirtied", []).unwrap();
        }

        // Deleting the legacy rows must delete them cleanly instead of hitting UNIQUE constraint failed.
        delete(&lib, legacy_note_id).unwrap();
        delete(&lib, legacy_ul_id).unwrap();
        {
            let db = crate::connect_read(&lib).unwrap();
            let remaining_legacy: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM annotations WHERE id IN (?1, ?2)",
                    params![legacy_note_id, legacy_ul_id],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(remaining_legacy, 0);
            let dirtied: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM annotations_dirtied WHERE book = ?1",
                    [book_id],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(dirtied, 1);
        }
        let remaining = list(&lib, Some(book_id), None, None).unwrap();
        assert_eq!(remaining.len(), 2);

        // import_calibre_json preserves underline even with non-decoration/null style and fills blank uuid.
        let payload = json!({
            "version": 1,
            "type": "calibre_annotation_collection",
            "annotations": [
                {
                    "type": "underline",
                    "uuid": "",
                    "highlighted_text": "Color style underline",
                    "style": { "kind": "color", "which": "yellow" }
                },
                {
                    "type": "underline",
                    "uuid": "   ",
                    "highlighted_text": "Null style underline",
                    "style": null
                },
                {
                    "type": "highlight",
                    "uuid": "",
                    "id": "fallback-id-42",
                    "highlighted_text": "Fallback id highlight"
                }
            ]
        })
        .to_string();
        assert_eq!(
            import_calibre_json(&lib, book_id, "EPUB", &payload).unwrap(),
            3
        );

        let all = list(&lib, Some(book_id), None, None).unwrap();
        for text in ["Color style underline", "Null style underline"] {
            let ann = all
                .iter()
                .find(|a| a.highlighted_text == text)
                .unwrap_or_else(|| panic!("missing imported annotation {text}"));
            assert_eq!(ann.annot_type, "underline");
            assert_eq!(ann.raw_data["type"], "highlight");
            assert_eq!(ann.raw_data["style"]["kind"], "decoration");
            assert_eq!(ann.raw_data["uuid"].as_str(), Some(ann.annot_id.as_str()));
            assert!(!ann.annot_id.trim().is_empty());
        }
        let fb = all
            .iter()
            .find(|a| a.highlighted_text == "Fallback id highlight")
            .unwrap();
        assert_eq!(fb.annot_id, "fallback-id-42");
        assert_eq!(fb.raw_data["uuid"], "fallback-id-42");
    }
}
