//! Calibre-compatible annotations storage, FTS5 search, import, and export across all formats.
//!
//! Uses Calibre's native `annotations`, `annotations_fts`, `annotations_fts_stemmed`,
//! and `annotations_dirtied` tables in `metadata.db` so highlights, bookmarks, and notes
//! work identically across every book format (EPUB, KEPUB, PDF, AZW3, MOBI, KFX, FB2,
//! DOCX, ODT, RTF, TXT, MD, HTML, CBZ, etc.) and roundtrip cleanly with stock Calibre.

use crate::{Result, library::Book};
use bindery_formats::annotations::{
    AnnotationKind, ExtractedAnnotation, extract_epub_calibre_bookmarks, extract_pdf_annotations,
    koreader_sidecar_format, parse_calibre_bookmarks, parse_kindle_clippings, parse_koreader_lua,
    to_markdown, to_w3c_json,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use unicode_normalization::UnicodeNormalization;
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
    pub book_uuid: Option<String>,
    pub user_type: String,
    pub user: String,
    pub format: String,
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
            calibre_highlight: None,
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
    pub calibre_highlight: Option<Value>,
    pub timestamp: Option<f64>,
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

fn is_removed_map(map: &serde_json::Map<String, Value>) -> bool {
    match map.get("removed") {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().is_some_and(|v| v != 0),
        _ => false,
    }
}

fn is_removed(raw_data: &Value) -> bool {
    raw_data.as_object().is_some_and(is_removed_map)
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

fn build_searchable_text(db_annot_type: &str, text: &str, notes: &str, title: &str) -> String {
    let n = notes.trim();
    if db_annot_type.eq_ignore_ascii_case("bookmark") {
        let t = title.trim();
        let primary = if !t.is_empty() { t } else { text.trim() };
        return match (primary.is_empty(), n.is_empty()) {
            (false, false) => format!("{primary}\n\x1f\n{n}"),
            (false, true) => primary.to_owned(),
            (true, false) => n.to_owned(),
            (true, true) => String::new(),
        };
    }
    let t = text.trim();
    match (t.is_empty(), n.is_empty()) {
        (false, false) => format!("{t}\n\x1f\n{n}"),
        (false, true) => t.to_owned(),
        (true, false) => n.to_owned(),
        (true, true) => title.trim().to_owned(),
    }
}

fn searchable_text_from_map(db_type: &str, obj: &serde_json::Map<String, Value>) -> String {
    build_searchable_text(
        db_type,
        obj.get("highlighted_text")
            .and_then(Value::as_str)
            .unwrap_or_default(),
        obj.get("notes").and_then(Value::as_str).unwrap_or_default(),
        obj.get("title").and_then(Value::as_str).unwrap_or_default(),
    )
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

const ANNOTATION_COLUMNS: &str = "a.id, a.book, COALESCE(b.title, ''), a.format,
    a.timestamp, a.annot_id, a.annot_type, a.annot_data, a.user_type, a.user, b.uuid";

fn row_to_annotation(r: &rusqlite::Row<'_>) -> rusqlite::Result<Annotation> {
    let db_type: String = r.get(6)?;
    let raw_str: String = r.get(7)?;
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
    let location = match &raw_data["pos"] {
        Value::String(s) if !s.is_empty() => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => raw_data["start_cfi"]
            .as_str()
            .or_else(|| raw_data["spine_name"].as_str())
            .unwrap_or_default()
            .to_owned(),
    };
    Ok(Annotation {
        id: r.get(0)?,
        book_id: r.get(1)?,
        book_title: r.get(2)?,
        format: r.get(3)?,
        timestamp: r.get(4)?,
        annot_id: r.get(5)?,
        user_type: r.get(8)?,
        user: r.get(9)?,
        book_uuid: r.get(10)?,
        annot_type,
        highlighted_text,
        notes,
        title,
        color,
        location,
        raw_data,
    })
}

pub(crate) fn with_write_tx<T>(
    root: &Path,
    f: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<T>,
) -> Result<T> {
    with_write_tx_after(root, f, |_, _| Ok(()))
}

pub(crate) fn with_write_tx_after<T>(
    root: &Path,
    f: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<T>,
    after: impl FnOnce(&T, &crate::journal::LibraryLock) -> Result<()>,
) -> Result<T> {
    crate::journal::recover(root)?;
    let lock = crate::journal::LibraryLock::take(root)?;
    let mut db = crate::connect(root)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let result = f(&tx)?;
    tx.commit()?;
    drop(db);
    after(&result, &lock)?;
    Ok(result)
}

/// List annotations in the library, optionally filtered by book, format, and type.
pub fn list(
    root: &Path,
    book_id: Option<i64>,
    format: Option<&str>,
    annot_type: Option<&str>,
) -> Result<Vec<Annotation>> {
    let db = crate::connect_read(root)?;
    if !db.table_exists(None, "annotations")? {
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
        "SELECT {ANNOTATION_COLUMNS}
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
    if !db.table_exists(None, "annotations")? {
        return Ok(Vec::new());
    }
    let table = if stemmed {
        "annotations_fts_stemmed"
    } else {
        "annotations_fts"
    };
    let sql = format!(
        "SELECT {ANNOTATION_COLUMNS}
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
        out.push(row?);
    }
    Ok(out)
}

struct UpsertKey {
    format: String,
    user: String,
    db_annot_type: &'static str,
    annot_id: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UpsertPolicy {
    Manual,
    Import,
}

fn upsert_in_tx(
    tx: &rusqlite::Transaction<'_>,
    item: &NewAnnotation,
    policy: UpsertPolicy,
) -> Result<Option<UpsertKey>> {
    if item.highlighted_text.trim().is_empty()
        && item.notes.trim().is_empty()
        && item.title.trim().is_empty()
    {
        return Err("Enter highlighted text, bookmark title, or a note.".into());
    }
    let format = normalize_format(&item.format);
    let kind = normalize_kind(&item.annot_type);
    let db_annot_type = normalize_db_type(kind);
    let title_for_search = if db_annot_type == "bookmark" {
        resolved_bookmark_title(item)
    } else {
        item.title.as_str()
    };
    let searchable = build_searchable_text(
        db_annot_type,
        &item.highlighted_text,
        &item.notes,
        title_for_search,
    );
    let user = item.user.as_deref().unwrap_or(DEFAULT_USER).to_owned();
    let incoming_has_ts = item.timestamp.and_then(valid_epoch).is_some();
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
    let mut data = build_annot_data(item, &annot_id, kind, epoch);
    if let Some(Value::Object(native)) = &item.calibre_highlight
        && let Value::Object(map) = &mut data
    {
        map.extend(native.clone());
    }

    if policy == UpsertPolicy::Import
        && let Some((existing_ts, existing_raw)) = tx
            .query_row(
                "SELECT timestamp, annot_data FROM annotations
                 WHERE book = ?1 AND user_type = ?2 AND user = ?3 AND format = ?4
                   AND annot_type = ?5 AND annot_id = ?6",
                params![
                    item.book_id,
                    DEFAULT_USER_TYPE,
                    user,
                    format,
                    db_annot_type,
                    annot_id
                ],
                |r| Ok((r.get::<_, f64>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?
    {
        let existing_val: Value = serde_json::from_str(&existing_raw).unwrap_or_default();
        if is_removed(&existing_val) {
            // Never resurrect a tombstoned annotation unless the incoming source has a
            // strictly newer explicit timestamp.
            if !incoming_has_ts || epoch <= existing_ts {
                return Ok(None);
            }
        } else {
            let existing_text = existing_val["highlighted_text"]
                .as_str()
                .unwrap_or_default();
            let incoming_text = data["highlighted_text"].as_str().unwrap_or_default();
            let existing_title = existing_val["title"].as_str().unwrap_or_default();
            let incoming_title = data["title"].as_str().unwrap_or_default();
            let existing_notes = existing_val["notes"].as_str().unwrap_or_default().trim();
            let incoming_notes = item.notes.trim();
            let text_or_title_changed =
                existing_text != incoming_text || existing_title != incoming_title;
            let adds_missing_note = existing_notes.is_empty() && !incoming_notes.is_empty();
            let erases_local_note = !existing_notes.is_empty() && incoming_notes.is_empty();

            // Preserve local note/color edits on timeless annotations and keep
            // re-importing identical timestamped clippings strictly idempotent.
            if !incoming_has_ts {
                if erases_local_note || (!text_or_title_changed && !adds_missing_note) {
                    return Ok(None);
                }
            } else if epoch < existing_ts
                || (epoch == existing_ts
                    && !adds_missing_note
                    && (!text_or_title_changed || erases_local_note))
            {
                return Ok(None);
            }
        }
    }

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
            DEFAULT_USER_TYPE,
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
    Ok(Some(UpsertKey {
        format,
        user,
        db_annot_type,
        annot_id,
    }))
}

/// Insert or update an annotation for any format on `item.book_id`.
pub fn add(root: &Path, item: &NewAnnotation) -> Result<Annotation> {
    with_write_tx(root, |tx| {
        let key =
            upsert_in_tx(tx, item, UpsertPolicy::Manual)?.ok_or("Annotation could not be saved")?;
        let saved = tx.query_row(
            &format!(
                "SELECT {ANNOTATION_COLUMNS}
             FROM annotations a
             LEFT JOIN books b ON b.id = a.book
             WHERE a.book = ?1 AND a.user_type = ?2 AND a.user = ?3 AND a.format = ?4
               AND a.annot_type = ?5 AND a.annot_id = ?6"
            ),
            params![
                item.book_id,
                DEFAULT_USER_TYPE,
                key.user,
                key.format,
                key.db_annot_type,
                key.annot_id
            ],
            row_to_annotation,
        )?;
        Ok(saved)
    })
}

/// Insert or update a batch of imported annotations in a single journal check,
/// library lock, and SQLite transaction, preserving newer local edits and
/// respecting soft-delete tombstones.
pub fn add_many(root: &Path, items: &[NewAnnotation]) -> Result<usize> {
    if items.is_empty() {
        return Ok(0);
    }
    with_write_tx(root, |tx| {
        let mut written = 0usize;
        for item in items {
            if upsert_in_tx(tx, item, UpsertPolicy::Import)?.is_some() {
                written += 1;
            }
        }
        Ok(written)
    })
}

/// Update an existing annotation's note and/or color.
pub fn update_note(root: &Path, id: i64, notes: &str, color: Option<&str>) -> Result<()> {
    with_write_tx(root, |tx| {
        let (book_id, db_type, raw_str): (i64, String, String) = tx
            .query_row(
                "SELECT book, annot_type, annot_data FROM annotations WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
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
            if !db_type.eq_ignore_ascii_case("bookmark")
                && let Some(c) = color.map(str::trim).filter(|s| !s.is_empty())
            {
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
        let searchable = build_searchable_text(&db_type, text, notes, title);
        let data_str = serde_json::to_string(&data)?;
        tx.execute(
            "UPDATE annotations SET timestamp = ?1, annot_data = ?2, searchable_text = ?3 WHERE id = ?4",
            params![now, data_str, searchable, id],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO annotations_dirtied (book) VALUES (?1)",
            [book_id],
        )?;
        Ok(())
    })
}

/// Soft-delete an annotation by row id using stock Calibre's tombstone format
/// (`{"removed": true, ...}` with empty `searchable_text`) so stock Calibre's viewer
/// respects the deletion instead of resurrecting it from cached book metadata.
pub fn delete(root: &Path, id: i64) -> Result<()> {
    with_write_tx(root, |tx| {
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
        Ok(())
    })
}

pub(crate) fn copy_into(
    src_db: &Connection,
    src_book: i64,
    tx: &Connection,
    dst_book: i64,
) -> Result<usize> {
    if !src_db.table_exists(None, "annotations")? {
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
            "INSERT INTO annotations
                (book, format, user_type, user, timestamp, annot_id, annot_type, annot_data, searchable_text)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(book, user_type, user, format, annot_type, annot_id)
             DO UPDATE SET timestamp = excluded.timestamp,
                           annot_data = excluded.annot_data,
                           searchable_text = excluded.searchable_text
             WHERE excluded.timestamp > annotations.timestamp",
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

/// Export a specific list of annotations in Calibre's `calibre_annotation_collection`
/// JSON format with book, format and user identities for whole-library restores.
pub fn export_calibre_json_for_items(items: &[Annotation]) -> Result<String> {
    let payload: Vec<Value> = items
        .iter()
        .map(|a| {
            let mut obj = a.raw_data.clone();
            let stock_type = normalize_db_type(&a.annot_type);
            if let Some(map) = obj.as_object_mut() {
                normalize_stock_annot_map(&a.annot_type, stock_type, map);
                map.insert("format".into(), Value::String(a.format.clone()));
                map.insert("book_title".into(), Value::String(a.book_title.clone()));
                map.insert("user_type".into(), Value::String(a.user_type.clone()));
                map.insert("user".into(), Value::String(a.user.clone()));
                if let Some(uuid) = a.book_uuid.as_ref().filter(|u| !u.trim().is_empty()) {
                    map.insert("book_uuid".into(), Value::String(uuid.clone()));
                }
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

/// Export a specific list of annotations as Markdown, labeling each book when
/// exporting across multiple books.
pub fn export_markdown_for_items(single_book: bool, items: &[Annotation]) -> String {
    let title = if single_book {
        items
            .first()
            .map(|a| a.book_title.clone())
            .unwrap_or_else(|| "Book annotations".to_owned())
    } else {
        "Library annotations".to_owned()
    };
    let extracted: Vec<ExtractedAnnotation> = items.iter().map(Annotation::to_extracted).collect();
    to_markdown(&title, &extracted)
}

/// Export a specific list of annotations for `book_id` as W3C Web Annotation JSON-LD.
pub fn export_w3c_json_for_items(book_id: i64, items: &[Annotation]) -> Result<String> {
    let extracted: Vec<ExtractedAnnotation> = items.iter().map(Annotation::to_extracted).collect();
    let iri = format!("urn:bindery:book:{book_id}");
    Ok(to_w3c_json(&iri, &extracted)?)
}

fn norm_match_text(s: &str) -> String {
    s.nfc()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

struct CalibreJsonEntry<'a> {
    annot: &'a serde_json::Map<String, Value>,
    removed: bool,
    format: Option<&'a str>,
    user_type: Option<&'a str>,
    user: Option<&'a str>,
    book_id: Option<i64>,
    book_uuid: Option<&'a str>,
    book_title: Option<&'a str>,
}

fn non_empty_map_str<'a>(map: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn unwrap_calibre_json_entry(entry: &Value) -> Option<CalibreJsonEntry<'_>> {
    let outer = entry.as_object()?;
    let (annot, outer_meta) =
        if let Some(inner) = outer.get("annotation").and_then(Value::as_object) {
            (inner, Some(outer))
        } else {
            (outer, None)
        };
    let removed = is_removed_map(annot) || outer_meta.is_some_and(is_removed_map);
    let inherited_str = |key: &str| {
        outer_meta
            .and_then(|o| non_empty_map_str(o, key))
            .or_else(|| non_empty_map_str(annot, key))
    };
    // User identities are opaque. Calibre distinguishes anonymous web users
    // from "viewer" and preserves whitespace in names.
    let identity = |key: &str| {
        outer
            .get(key)
            .and_then(Value::as_str)
            .or_else(|| annot.get(key).and_then(Value::as_str))
    };
    let book_id = outer_meta
        .and_then(|o| o.get("book_id").and_then(Value::as_i64))
        .or_else(|| annot.get("book_id").and_then(Value::as_i64));
    Some(CalibreJsonEntry {
        annot,
        removed,
        format: inherited_str("format"),
        user_type: identity("user_type"),
        user: identity("user"),
        book_id,
        book_uuid: inherited_str("book_uuid"),
        book_title: inherited_str("book_title"),
    })
}

/// Multi-book-aware Calibre JSON importer returning `(imported, unmatched)`.
/// Supports both Bindery's flat `calibre_annotation_collection` format and stock
/// Calibre's nested `{"book_id", "format", "user_type", "user", "annotation": {...}}`
/// Browse Annotations export format.
pub fn import_calibre_json_scoped(
    root: &Path,
    default_book_id: Option<i64>,
    default_format: &str,
    raw_json: &str,
) -> Result<(usize, usize)> {
    let raw_json = raw_json.strip_prefix('\u{feff}').unwrap_or(raw_json);
    let val: Value = serde_json::from_str(raw_json)?;
    let list = val
        .get("annotations")
        .and_then(Value::as_array)
        .or_else(|| val.as_array())
        .ok_or("Expected a Calibre annotations JSON array")?;
    with_write_tx(root, |tx| {
        let mut valid_book_ids: HashSet<i64> = HashSet::new();
        let mut books_by_uuid: HashMap<String, Vec<(i64, String)>> = HashMap::new();
        let mut books_by_title: HashMap<String, Vec<i64>> = HashMap::new();
        let mut book_default_fmt: HashMap<i64, String> = HashMap::new();
        {
            let mut stmt = tx.prepare(
                "SELECT b.id, coalesce(b.uuid, ''), b.title,
                        coalesce((SELECT format FROM data WHERE book = b.id ORDER BY id LIMIT 1), '')
                 FROM books b",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?;
            for row in rows {
                let (bid, uuid, title, fmt) = row?;
                valid_book_ids.insert(bid);
                let nt = norm_match_text(&title);
                let u = uuid.trim().to_ascii_lowercase();
                if !u.is_empty() {
                    books_by_uuid.entry(u).or_default().push((bid, nt.clone()));
                }
                if !nt.is_empty() {
                    books_by_title.entry(nt).or_default().push(bid);
                }
                if !fmt.trim().is_empty() {
                    book_default_fmt.insert(bid, fmt);
                }
            }
        }

        let entry_searchable = |obj: &serde_json::Map<String, Value>| -> String {
            let raw_type = obj
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("highlight");
            searchable_text_from_map(normalize_db_type(raw_type), obj)
        };
        let entry_has_explicit_id = |obj: &serde_json::Map<String, Value>| -> bool {
            ["uuid", "id", "title"]
                .into_iter()
                .any(|k| non_empty_map_str(obj, k).is_some())
        };

        let mut distinct_uuids = HashSet::new();
        let mut distinct_titles = HashSet::new();
        let mut distinct_book_ids = HashSet::new();
        for raw_entry in list {
            let Some(entry) = unwrap_calibre_json_entry(raw_entry) else {
                continue;
            };
            if entry.removed {
                if !entry_has_explicit_id(entry.annot) {
                    continue;
                }
            } else if entry_searchable(entry.annot).is_empty() {
                continue;
            }
            if let Some(u) = entry.book_uuid {
                distinct_uuids.insert(u.to_ascii_lowercase());
            }
            if let Some(t) = entry
                .book_title
                .map(norm_match_text)
                .filter(|s| !s.is_empty())
            {
                distinct_titles.insert(t);
            }
            if let Some(bid) = entry.book_id {
                distinct_book_ids.insert(bid);
            }
        }
        let multi_book = default_book_id.is_none()
            || distinct_uuids.len() > 1
            || distinct_titles.len() > 1
            || distinct_book_ids.len() > 1;

        let mut used_bookmark_ids: HashSet<(i64, String, String, String, String)> = HashSet::new();
        let mut dirtied_books: HashSet<i64> = HashSet::new();
        let mut imported = 0usize;
        let mut unmatched = 0usize;

        for raw_entry in list {
            let Some(entry) = unwrap_calibre_json_entry(raw_entry) else {
                continue;
            };
            let src_obj = entry.annot;
            let raw_type = src_obj
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("highlight");
            let db_annot_type = normalize_db_type(raw_type);
            let title = src_obj
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if entry.removed {
                if !entry_has_explicit_id(src_obj) {
                    continue;
                }
            } else if entry_searchable(src_obj).is_empty() {
                continue;
            }

            let entry_uuid = entry.book_uuid.map(str::to_ascii_lowercase);
            let entry_title_norm = entry
                .book_title
                .map(norm_match_text)
                .filter(|s| !s.is_empty());

            let target_book_id = if multi_book {
                let uuid_hits = entry_uuid.as_deref().and_then(|u| books_by_uuid.get(u));
                if let Some(hits) = uuid_hits {
                    match hits.as_slice() {
                        [(bid, _)] => Some(*bid),
                        many => entry_title_norm
                            .as_deref()
                            .and_then(|nt| {
                                let mut matched = many.iter().filter(|(_, title)| title == nt);
                                let (id, _) = matched.next()?;
                                matched.next().is_none().then_some(*id)
                            })
                            .or_else(|| {
                                entry
                                    .book_id
                                    .filter(|bid| many.iter().any(|(id, _)| id == bid))
                            }),
                    }
                } else if let Some(nt) = entry_title_norm.as_deref() {
                    books_by_title
                        .get(nt)
                        .and_then(|hits| match hits.as_slice() {
                            [bid] => Some(*bid),
                            many => entry.book_id.filter(|bid| many.contains(bid)),
                        })
                } else if entry_uuid.is_none() {
                    entry.book_id.filter(|bid| valid_book_ids.contains(bid))
                } else {
                    None
                }
            } else {
                default_book_id
            };
            let Some(target_book_id) = target_book_id else {
                unmatched += 1;
                continue;
            };

            let fallback_fmt =
                if default_book_id == Some(target_book_id) && !default_format.trim().is_empty() {
                    default_format
                } else {
                    book_default_fmt
                        .get(&target_book_id)
                        .map(String::as_str)
                        .unwrap_or(default_format)
                };
            let format = normalize_format(entry.format.unwrap_or(fallback_fmt));
            let user_type = entry.user_type.unwrap_or(DEFAULT_USER_TYPE);
            let user = entry.user.unwrap_or(DEFAULT_USER);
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
            let mut preserved = src_obj.clone();
            for outer_key in [
                "format",
                "book_title",
                "book_uuid",
                "book_id",
                "user",
                "user_type",
            ] {
                preserved.remove(outer_key);
            }

            let annot_id = if entry.removed {
                let explicit = if db_annot_type == "bookmark" {
                    non_empty_map_str(src_obj, "title")
                        .or_else(|| non_empty_map_str(src_obj, "uuid"))
                        .or_else(|| non_empty_map_str(src_obj, "id"))
                } else {
                    non_empty_map_str(src_obj, "uuid")
                        .or_else(|| non_empty_map_str(src_obj, "id"))
                        .or_else(|| non_empty_map_str(src_obj, "title"))
                };
                let Some(explicit) = explicit else {
                    continue;
                };
                explicit.to_owned()
            } else if db_annot_type == "bookmark" && !title.trim().is_empty() {
                let base = title.trim().to_owned();
                let mut candidate = base.clone();
                if !used_bookmark_ids.insert((
                    target_book_id,
                    user_type.to_owned(),
                    user.to_owned(),
                    format.clone(),
                    candidate.clone(),
                )) {
                    let mut n = 2usize;
                    loop {
                        let next = format!("{base} #{n}");
                        if used_bookmark_ids.insert((
                            target_book_id,
                            user_type.to_owned(),
                            user.to_owned(),
                            format.clone(),
                            next.clone(),
                        )) {
                            candidate = next;
                            break;
                        }
                        n += 1;
                    }
                    preserved.insert("title".into(), Value::String(candidate.clone()));
                }
                candidate
            } else {
                fallback_id()
            };
            normalize_stock_annot_map(raw_type, db_annot_type, &mut preserved);
            if entry.removed {
                preserved.insert("removed".into(), Value::Bool(true));
            }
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
            let final_searchable = if entry.removed {
                String::new()
            } else {
                searchable_text_from_map(db_annot_type, &preserved)
            };
            let data_str = serde_json::to_string(&Value::Object(preserved))?;
            let upsert_sql = if entry.removed {
                "INSERT INTO annotations (book, format, user_type, user, timestamp, annot_id, annot_type, annot_data, searchable_text)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(book, user_type, user, format, annot_type, annot_id)
                 DO UPDATE SET timestamp = excluded.timestamp,
                               annot_data = excluded.annot_data,
                               searchable_text = excluded.searchable_text
                 WHERE excluded.timestamp >= annotations.timestamp"
            } else {
                "INSERT INTO annotations (book, format, user_type, user, timestamp, annot_id, annot_type, annot_data, searchable_text)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(book, user_type, user, format, annot_type, annot_id)
                 DO UPDATE SET timestamp = excluded.timestamp,
                               annot_data = excluded.annot_data,
                               searchable_text = excluded.searchable_text"
            };
            let affected = tx.execute(
                upsert_sql,
                params![
                    target_book_id,
                    format,
                    user_type,
                    user,
                    epoch,
                    annot_id,
                    db_annot_type,
                    data_str,
                    final_searchable,
                ],
            )?;
            if affected > 0 {
                dirtied_books.insert(target_book_id);
                if !entry.removed {
                    imported += 1;
                }
            }
        }
        for bid in dirtied_books {
            tx.execute(
                "INSERT OR IGNORE INTO annotations_dirtied (book) VALUES (?1)",
                [bid],
            )?;
        }
        Ok((imported, unmatched))
    })
}

#[derive(Default)]
struct ExistingImports {
    bookmarks: HashMap<String, Option<String>>,
    by_location: HashMap<String, Vec<(String, Value)>>,
}

impl ExistingImports {
    fn load(tx: &rusqlite::Transaction<'_>, book: i64, format: &str, user: &str) -> Result<Self> {
        let mut stmt = tx.prepare_cached(
            "SELECT annot_type, annot_id, annot_data FROM annotations
             WHERE book = ?1 AND user_type = ?2 AND user = ?3 AND format = ?4
               AND (annot_type = 'bookmark' OR (annot_type = 'highlight' AND
                 (annot_id GLOB 'kindle:*' OR annot_id GLOB 'koreader:*'
                 OR annot_id GLOB 'note:*' OR annot_id GLOB 'highlight:*'
                 OR annot_id GLOB 'underline:*')))",
        )?;
        let mut rows = stmt.query(params![book, DEFAULT_USER_TYPE, user, format])?;
        let mut ids = Self::default();
        while let Some(row) = rows.next()? {
            let id = row.get(1)?;
            let data: Value = serde_json::from_str(&row.get::<_, String>(2)?).unwrap_or_default();
            let pos = data["pos"].as_str().map(str::to_owned);
            if row.get::<_, String>(0)? == "bookmark" {
                ids.bookmarks.insert(id, pos);
            } else {
                ids.by_location
                    .entry(pos.unwrap_or_default())
                    .or_default()
                    .push((id, data));
            }
        }
        Ok(ids)
    }

    // Calibre keys bookmarks by title. A partial sync can omit other
    // bookmarks with that title, so reuse the stored title at this position.
    fn bookmark_title(
        &self,
        item: &NewAnnotation,
        duplicate: bool,
        used: &mut HashSet<String>,
    ) -> String {
        let title = resolved_bookmark_title(item);
        let loc = item.location.trim();
        let mut base = title.to_owned();
        if !loc.is_empty() {
            let located = format!("{title} ({loc})");
            let needs_location = match self.bookmarks.get(title) {
                Some(Some(pos)) => pos != loc,
                Some(None) => false, // Tombstone with no surviving location.
                None => duplicate,
            };
            if needs_location || self.bookmarks.contains_key(&located) {
                base = located;
            }
        }
        let mut candidate = base.clone();
        let mut n = 2;
        while self
            .bookmarks
            .get(&candidate)
            .and_then(Option::as_deref)
            .is_some_and(|p| p != loc)
            || !used.insert(candidate.clone())
        {
            candidate = format!("{base} #{n}");
            n += 1;
        }
        candidate
    }

    // Older file IDs used 64-character prefixes. Mounted readers used 48
    // characters plus a title or sidecar name that can itself contain colons.
    fn legacy_id(&self, item: &NewAnnotation) -> Option<String> {
        let pos = item.location.trim();
        let at_position = self.by_location.get(pos).into_iter().flatten();
        // Tombstones retain only the original ID and timestamp.
        let removed = self
            .by_location
            .get("")
            .into_iter()
            .flatten()
            .filter(|(_, data)| is_removed(data));
        for (id, data) in at_position.chain(removed) {
            let kind = item.annot_type.as_str();
            let (prefix, limit) = match id.split_once(':') {
                Some(("kindle", _)) => (String::new(), 48),
                Some(("koreader", _)) => (format!(":{kind}"), 48),
                Some((label, _)) if label == kind => (kind.to_owned(), 64),
                _ => continue,
            };
            let text: String = item.highlighted_text.chars().take(limit).collect();
            let note: String = item.notes.chars().take(limit).collect();
            let base = format!("{prefix}:{}:{text}:", item.location);
            let matches = |suffix: &str| {
                if prefix == kind {
                    id == suffix
                } else {
                    id.ends_with(suffix)
                }
            };
            let reader_highlight = item.is_reader_highlight();
            if reader_highlight && !is_removed(data) {
                // Active highlights retain the full text and location even if
                // the note has changed since the previous import.
                if !id.contains(&base) {
                    continue;
                }
            } else if !matches(&format!("{base}{note}")) && !(reader_highlight && matches(&base)) {
                continue;
            }
            // A truncated prefix alone is insufficient if the original text
            // is still available. A locally edited note can differ entirely.
            if !is_removed(data) {
                let stored = data["highlighted_text"].as_str().unwrap_or_default();
                if stored != item.highlighted_text.trim() {
                    continue;
                }
                let saved = data["notes"].as_str().unwrap_or_default();
                if !reader_highlight
                    && note.chars().count() == limit
                    && saved.starts_with(&note)
                    && saved != item.notes.trim()
                {
                    continue;
                }
            }
            return Some(id.clone());
        }
        None
    }
}

impl NewAnnotation {
    fn is_reader_highlight(&self) -> bool {
        matches!(self.user.as_deref(), Some("kindle" | "koreader"))
            && !self.location.trim().is_empty()
            && !self.highlighted_text.trim().is_empty()
            && matches!(self.annot_type.as_str(), "highlight" | "underline")
    }

    fn content_id(&self) -> String {
        use sha2::{Digest, Sha256};
        use std::fmt::Write;
        // An attached note may arrive on a later sync. For a standalone
        // note the body itself distinguishes notes at the same location.
        let note = if self.is_reader_highlight() {
            ""
        } else {
            self.notes.trim()
        };
        let mut hash = Sha256::new();
        for part in [
            self.annot_type.as_str(),
            self.location.trim(),
            self.highlighted_text.trim(),
            note,
        ] {
            hash.update((part.len() as u64).to_be_bytes());
            hash.update(part.as_bytes());
        }
        let mut id = String::from("bindery:");
        for b in hash.finalize() {
            let _ = write!(id, "{b:02x}");
        }
        id
    }
}

/// Import file or device annotations, assigning IDs within Calibre's
/// book/format/user scope. Readers with native IDs keep those IDs.
pub fn import_extracted_batch(root: &Path, items: Vec<NewAnnotation>) -> Result<usize> {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for item in items {
        if item.highlighted_text.trim().is_empty()
            && item.notes.trim().is_empty()
            && item.title.trim().is_empty()
        {
            continue;
        }
        let user = item.user.as_deref().unwrap_or(DEFAULT_USER);
        groups
            .entry((
                item.book_id,
                normalize_format(&item.format),
                user.to_owned(),
            ))
            .or_default()
            .push(item);
    }
    if groups.is_empty() {
        return Ok(0);
    }
    with_write_tx(root, |tx| {
        let mut written = 0;
        for ((book, format, user), group) in groups {
            let existing = ExistingImports::load(tx, book, &format, &user)?;
            let mut counts = HashMap::new();
            for item in &group {
                if item.annot_type.trim().eq_ignore_ascii_case("bookmark") {
                    *counts
                        .entry(resolved_bookmark_title(item).to_owned())
                        .or_insert(0) += 1;
                }
            }
            let mut used = HashSet::new();
            for mut item in group {
                if item.annot_type.trim().eq_ignore_ascii_case("bookmark") {
                    let duplicate = counts[resolved_bookmark_title(&item)] > 1;
                    item.title = existing.bookmark_title(&item, duplicate, &mut used);
                    item.annot_id = None;
                } else if let (Some(native), Some(uuid)) = (&item.calibre_highlight, &item.annot_id)
                {
                    // Older scans used a synthetic key. Move only an exact match, retaining
                    // local edits and tombstones. Never replace an existing Calibre row.
                    let old = existing
                        .legacy_id(&item)
                        .unwrap_or_else(|| item.content_id());
                    if tx.execute(
                        "UPDATE OR IGNORE annotations SET annot_id = ?5, annot_data =
                           json_set(json_patch(?6, annot_data), '$.uuid', ?5)
                         WHERE book = ?1 AND user_type = ?2 AND user = ?3 AND format = ?4
                           AND annot_type = 'highlight' AND annot_id = ?7 AND annot_id != ?5",
                        params![
                            book,
                            DEFAULT_USER_TYPE,
                            user,
                            format,
                            uuid,
                            native.to_string(),
                            old
                        ],
                    )? > 0
                    {
                        tx.execute(
                            "INSERT OR IGNORE INTO annotations_dirtied (book) VALUES (?1)",
                            [book],
                        )?;
                    }
                } else if item.annot_id.is_none() {
                    item.annot_id = Some(
                        existing
                            .legacy_id(&item)
                            .unwrap_or_else(|| item.content_id()),
                    );
                }
                if upsert_in_tx(tx, &item, UpsertPolicy::Import)?.is_some() {
                    written += 1;
                }
            }
        }
        Ok(written)
    })
}

fn extracted_item(
    book_id: i64,
    format: &str,
    item: &ExtractedAnnotation,
    user: &str,
) -> NewAnnotation {
    let (title, text) = if item.kind == AnnotationKind::Bookmark {
        (item.text.clone(), String::new())
    } else {
        (String::new(), item.text.clone())
    };
    NewAnnotation {
        book_id,
        format: format.to_owned(),
        annot_type: item.kind.as_label().to_owned(),
        highlighted_text: text,
        notes: item.note.clone(),
        title,
        color: item.color.clone().unwrap_or_else(|| "yellow".to_owned()),
        location: item.location.clone(),
        annot_id: item
            .calibre_highlight
            .as_ref()
            .and_then(|v| v["uuid"].as_str())
            .map(str::to_owned),
        calibre_highlight: item.calibre_highlight.clone(),
        timestamp: item.timestamp.as_deref().and_then(parse_timestamp_str),
        user: Some(user.to_owned()),
    }
}

fn import_extracted(
    root: &Path,
    book_id: i64,
    format: &str,
    items: &[ExtractedAnnotation],
    user: &str,
) -> Result<usize> {
    let batch = items
        .iter()
        .map(|item| extracted_item(book_id, format, item, user))
        .collect();
    import_extracted_batch(root, batch)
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
        let user_type = entry["user_type"].as_str().unwrap_or(DEFAULT_USER_TYPE);
        let user = entry["user"].as_str().unwrap_or(DEFAULT_USER);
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
        } else if let Some(map) = annot.as_object() {
            searchable_text_from_map(db_type, map)
        } else {
            String::new()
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

struct AuthorSegment {
    raw_norm: String,
    flipped_norm: String,
    tokens: Vec<String>,
}

fn author_segments(s: &str) -> Vec<AuthorSegment> {
    s.nfc()
        .collect::<String>()
        .split([';', '&'])
        .filter_map(|seg| {
            let trimmed = seg.trim();
            let raw_norm = norm_match_text(trimmed);
            if raw_norm.is_empty() {
                return None;
            }
            let flipped = match trimmed.split_once(',') {
                Some((last, first)) if !first.trim().is_empty() && !last.trim().is_empty() => {
                    format!("{} {}", first.trim(), last.trim())
                }
                _ => trimmed.to_owned(),
            };
            let flipped_norm = norm_match_text(&flipped);
            let mut tokens: Vec<String> = flipped
                .split(|c: char| !c.is_alphanumeric())
                .filter(|t| !t.is_empty())
                .map(str::to_lowercase)
                .collect();
            tokens.sort();
            tokens.dedup();
            Some(AuthorSegment {
                raw_norm,
                flipped_norm,
                tokens,
            })
        })
        .collect()
}

fn segment_matches(a: &AuthorSegment, b: &AuthorSegment) -> bool {
    if a.raw_norm == b.raw_norm
        || a.flipped_norm == b.flipped_norm
        || a.flipped_norm == b.raw_norm
        || a.raw_norm == b.flipped_norm
    {
        return true;
    }
    if a.tokens.is_empty() || b.tokens.is_empty() {
        return false;
    }
    a.tokens.iter().all(|t| b.tokens.contains(t)) || b.tokens.iter().all(|t| a.tokens.contains(t))
}

fn author_matches_book(authors: &[AuthorSegment], book: &Book) -> bool {
    if authors.is_empty() {
        return true;
    }
    let mut candidates = book
        .authors
        .iter()
        .chain(book.extra.get("author_sort").into_iter().flatten())
        .flat_map(|s| author_segments(s))
        .peekable();
    candidates.peek().is_none()
        || candidates.any(|candidate| authors.iter().any(|a| segment_matches(a, &candidate)))
}

/// Resolve a batch of clippings without normalizing the entire library for each entry.
#[derive(Default)]
pub struct AnnotationBooks<'a> {
    titles: HashMap<String, Vec<&'a Book>>,
    uuids: HashMap<String, Vec<&'a Book>>,
}

impl<'a> AnnotationBooks<'a> {
    pub fn new(books: &'a [Book]) -> Self {
        let mut index = Self::default();
        for book in books {
            index
                .titles
                .entry(norm_match_text(&book.title))
                .or_default()
                .push(book);
            for uuid in book.extra.get("uuid").into_iter().flatten() {
                if !uuid.is_empty() {
                    index
                        .uuids
                        .entry(uuid.to_ascii_lowercase())
                        .or_default()
                        .push(book);
                }
            }
        }
        index
    }

    fn by_title(&self, title: &str, author: Option<&str>, allow_suffix: bool) -> Option<&'a Book> {
        let authors = author.map(author_segments).unwrap_or_default();
        let mut titles = vec![title];
        if allow_suffix {
            // Reader filenames can append a subtitle, edition or author. Never
            // attach a sequel by matching an arbitrary substring.
            for delim in [" - ", " — ", " – ", ": ", " (", " ["] {
                titles.extend(title.match_indices(delim).map(|(i, _)| &title[..i]));
            }
            titles.sort_unstable_by_key(|s| std::cmp::Reverse(s.len()));
        }
        for candidate in titles {
            let key = norm_match_text(candidate);
            if key.is_empty() || (candidate != title && key.len() < 4) {
                continue;
            }
            let mut hits = self
                .titles
                .get(&key)
                .into_iter()
                .flatten()
                .copied()
                .filter(|book| author_matches_book(&authors, book));
            if let Some(book) = hits.next() {
                return hits.next().is_none().then_some(book);
            }
        }
        None
    }

    /// Only a unique UUID or an unambiguous name can identify a reader's book.
    pub fn for_device(
        &self,
        uuid: Option<&str>,
        title: &str,
        author: Option<&str>,
    ) -> Option<&'a Book> {
        let Some(uuid) = uuid else {
            return self.by_title(title, author, true);
        };
        let candidates = self.uuids.get(&uuid.to_ascii_lowercase())?;
        if let [book] = candidates.as_slice() {
            return Some(book);
        }
        let key = norm_match_text(title);
        let authors = author.map(author_segments).unwrap_or_default();
        let mut hits = candidates.iter().copied().filter(|book| {
            !key.is_empty()
                && norm_match_text(&book.title) == key
                && author_matches_book(&authors, book)
        });
        let book = hits.next()?;
        hits.next().is_none().then_some(book)
    }
}

fn import_kindle_clippings_by_title(
    root: &Path,
    default_format: &str,
    items: &[ExtractedAnnotation],
) -> Result<(usize, usize)> {
    let lib = crate::library::Library::open(root)?;
    let books = AnnotationBooks::new(&lib.books);
    let mut batch = Vec::new();
    let mut unmatched = 0usize;
    for item in items {
        if item.text.trim().is_empty() && item.note.trim().is_empty() {
            continue;
        }
        let Some(book) = books.by_title(
            item.book_title.as_deref().unwrap_or_default(),
            item.book_author.as_deref(),
            false,
        ) else {
            unmatched += 1;
            continue;
        };
        let fmt = book
            .formats
            .iter()
            .find(|f| f.name.eq_ignore_ascii_case("AZW3"))
            .or_else(|| book.formats.first())
            .map(|f| f.name.to_ascii_uppercase())
            .unwrap_or_else(|| normalize_format(default_format));
        batch.push(extracted_item(book.id, &fmt, item, "kindle"));
    }
    let imported = import_extracted_batch(root, batch)?;
    Ok((imported, unmatched))
}

/// Multi-book-aware file importer returning `(imported, unmatched)`.
pub fn import_from_file_scoped(
    root: &Path,
    book_id: Option<i64>,
    default_format: &str,
    path: &Path,
) -> Result<(usize, usize)> {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let ext = if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("epub3"))
    {
        "epub3".to_owned()
    } else {
        bindery_formats::format(path).unwrap_or_default()
    };
    if file_name.eq_ignore_ascii_case(".calibre-annotations")
        || matches!(ext.as_str(), "json" | "calibre-annotations")
    {
        let raw = fs::read_to_string(path)?;
        return import_calibre_json_scoped(root, book_id, default_format, &raw);
    }
    match ext.as_str() {
        "pdf" => {
            let bid = book_id.ok_or("Select a specific book to import PDF annotations.")?;
            let items = extract_pdf_annotations(path)?;
            Ok((import_extracted(root, bid, "PDF", &items, "pdf")?, 0))
        }
        ext if bindery_formats::is_epub(ext) => {
            let bid = book_id.ok_or("Select a specific book to import EPUB annotations.")?;
            let items = extract_epub_calibre_bookmarks(path)?;
            Ok((import_extracted(root, bid, ext, &items, DEFAULT_USER)?, 0))
        }
        "lua" => {
            let bid = book_id.ok_or("Select a specific book to import KOReader annotations.")?;
            let bytes = fs::read(path)?;
            let raw = String::from_utf8_lossy(&bytes);
            let items = parse_koreader_lua(&raw);
            let format = match koreader_sidecar_format(file_name) {
                Some(ext) if crate::connect_read(root)?.query_row(
                    "SELECT EXISTS(SELECT 1 FROM data WHERE book = ?1 AND format = ?2 COLLATE NOCASE)",
                    params![bid, ext],
                    |row| row.get::<_, bool>(0),
                )? => ext,
                _ => default_format,
            };
            Ok((import_extracted(root, bid, format, &items, "koreader")?, 0))
        }
        _ => {
            let bytes = fs::read(path)?;
            let raw = String::from_utf8_lossy(&bytes);
            let trimmed = raw.trim_start_matches('\u{feff}').trim_start();
            let is_calibre_b64 = trimmed
                .get(..21)
                .is_some_and(|p| p.eq_ignore_ascii_case("encoding=json+base64:"));
            let is_bookmarks_name = file_name.eq_ignore_ascii_case("calibre_bookmarks.txt");
            if is_bookmarks_name || is_calibre_b64 {
                let bid = book_id
                    .ok_or("Select a specific book to import Calibre bookmark annotations.")?;
                let items = parse_calibre_bookmarks(&bytes);
                return Ok((
                    import_extracted(root, bid, default_format, &items, DEFAULT_USER)?,
                    0,
                ));
            }
            if !raw.contains("==========") {
                let bookmark_items = parse_calibre_bookmarks(&bytes);
                if !bookmark_items.is_empty() {
                    let bid = book_id
                        .ok_or("Select a specific book to import Calibre bookmark annotations.")?;
                    return Ok((
                        import_extracted(root, bid, default_format, &bookmark_items, DEFAULT_USER)?,
                        0,
                    ));
                }
            }
            let items = parse_kindle_clippings(&raw);
            // Clippings can include books with the same title by different authors.
            let mut sources = items
                .iter()
                .filter(|i| !(i.text.trim().is_empty() && i.note.trim().is_empty()))
                .map(|i| (&i.book_title, &i.book_author));
            let single_source = sources
                .next()
                .is_none_or(|first| sources.all(|item| item == first));
            if let Some(bid) = book_id.filter(|_| single_source) {
                Ok((
                    import_extracted(root, bid, default_format, &items, "kindle")?,
                    0,
                ))
            } else {
                import_kindle_clippings_by_title(root, default_format, &items)
            }
        }
    }
}

/// Scan any attached PDF or EPUB/KEPUB formats on `book_id` and import their embedded
/// annotations/bookmarks into `metadata.db`.
pub fn import_book_embedded(root: &Path, book_id: i64) -> Result<usize> {
    let lib = crate::library::Library::open(root)?;
    let book = lib
        .books
        .iter()
        .find(|b| b.id == book_id)
        .ok_or("Book not found in library")?;
    // Finish reading every attachment before committing any of the imports.
    let mut batch = Vec::new();
    for fmt in &book.formats {
        let format = fmt.name.to_ascii_uppercase();
        let (items, user) = match format.as_str() {
            "PDF" => (extract_pdf_annotations(&book.file(root, fmt)?)?, "pdf"),
            ext if bindery_formats::is_epub(ext) => (
                extract_epub_calibre_bookmarks(&book.file(root, fmt)?)?,
                DEFAULT_USER,
            ),
            _ => continue,
        };
        batch.extend(
            items
                .iter()
                .map(|item| extracted_item(book_id, &format, item, user)),
        );
    }
    import_extracted_batch(root, batch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annotations_crud_fts_search_merge_and_exports_work_across_formats() {
        if !crate::run_with_isolated_config(
            "annotations::tests::annotations_crud_fts_search_merge_and_exports_work_across_formats",
            "BINDERY_ANNOT_CRUD_CHILD",
        ) {
            return;
        }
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
        let id1_items = list(&lib, Some(id1), None, None).unwrap();
        let md = export_markdown_for_items(true, &id1_items);
        assert!(md.contains("Fear is the mind-killer."));
        assert!(md.contains("Updated desert wisdom"));
        let w3c = export_w3c_json_for_items(id1, &id1_items).unwrap();
        assert!(w3c.contains("http://www.w3.org/ns/anno.jsonld"));
        let cal_json = export_calibre_json_for_items(&id1_items).unwrap();
        assert!(cal_json.contains("calibre_annotation_collection"));

        // Merge id2 into id1 preserves id2's FB2 annotation!
        crate::bulk::merge_books_with_mode(&lib, id1, &[id2], crate::bulk::MergeMode::DeleteOthers)
            .unwrap();
        assert_eq!(list(&lib, Some(id1), None, None).unwrap().len(), 3);
        assert_eq!(list(&lib, Some(id1), Some("FB2"), None).unwrap().len(), 1);

        // Delete works cleanly and updating a deleted tombstone is rejected without re-indexing.
        delete(&lib, a1.id).unwrap();
        assert_eq!(list(&lib, Some(id1), None, None).unwrap().len(), 2);
        assert!(update_note(&lib, a1.id, "zombie note", None).is_err());
        assert!(search(&lib, "zombie", false, None).unwrap().is_empty());

        // Re-import Calibre JSON restores deleted annotation
        let (reimported, unmatched) =
            import_calibre_json_scoped(&lib, Some(id1), "EPUB", &cal_json).unwrap();
        assert_eq!((reimported, unmatched), (2, 0));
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
                calibre_highlight: None,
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
                calibre_highlight: None,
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
                calibre_highlight: None,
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
                calibre_highlight: None,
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
        let (imported, unmatched) =
            import_from_file_scoped(&lib, Some(book_id), "AZW3", &clip_path).unwrap();
        assert_eq!((imported, unmatched), (1, 0));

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
        let (lua_imported, lua_unmatched) =
            import_from_file_scoped(&lib, Some(book_id), "EPUB", &lua_path).unwrap();
        assert_eq!((lua_imported, lua_unmatched), (1, 0));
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
        let exported = export_calibre_json_for_items(&items).unwrap();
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

        let current = list(&lib, Some(book_id), None, None).unwrap();
        let exported = export_calibre_json_for_items(&current).unwrap();
        assert_eq!(
            import_calibre_json_scoped(&lib, Some(book_id), "EPUB", &exported).unwrap(),
            (2, 0)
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
            import_calibre_json_scoped(&lib, Some(book_id), "EPUB", &payload).unwrap(),
            (3, 0)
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

    fn minimal_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        fn crc32(data: &[u8]) -> u32 {
            let mut crc = 0xffff_ffffu32;
            for &b in data {
                crc ^= u32::from(b);
                for _ in 0..8 {
                    crc = if crc & 1 != 0 {
                        (crc >> 1) ^ 0xedb8_8320
                    } else {
                        crc >> 1
                    };
                }
            }
            !crc
        }
        let mut out = Vec::new();
        let mut central = Vec::new();
        for &(name, data) in entries {
            let offset = out.len() as u32;
            let crc = crc32(data);
            let len = data.len() as u32;
            let name_bytes = name.as_bytes();
            let name_len = name_bytes.len() as u16;
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&name_len.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(data);

            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&len.to_le_bytes());
            central.extend_from_slice(&len.to_le_bytes());
            central.extend_from_slice(&name_len.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name_bytes);
        }
        let cd_offset = out.len() as u32;
        let cd_size = central.len() as u32;
        let count = entries.len() as u16;
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn scanning_embedded_highlights_respects_calibre_ids_ranges_and_deletions() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Library");
        crate::create(&lib).unwrap();
        let uuid = "4cec68f0-6117-4df2-aa03-379c59114d29";
        let payload = json!([{
            "type":"highlight", "uuid":uuid, "highlighted_text":"Fish & Chips",
            "notes":"my note", "start_cfi":"/4/2/1:0", "end_cfi":"/4/2/1:12",
            "spine_index":0, "spine_name":"ch.xhtml",
            "style":{"kind":"decoration","which":"underline"},
            "timestamp":"2026-01-15T16:14:00+00:00"
        }])
        .to_string();
        let epub = dir.path().join("study.epub");
        fs::write(
            &epub,
            minimal_stored_zip(&[
                ("mimetype", b"application/epub+zip"),
                ("META-INF/calibre_bookmarks.txt", payload.as_bytes()),
            ]),
        )
        .unwrap();
        let book = crate::add(
            &lib,
            &epub,
            &crate::Import {
                title: "Study".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let scan = || import_book_embedded(&lib, book).unwrap();
        let rows = || list(&lib, Some(book), Some("EPUB"), None).unwrap();
        assert_eq!(scan(), 1);
        assert_eq!(scan(), 0);
        let row = rows().pop().unwrap();
        assert_eq!(row.annot_id, uuid);
        assert_eq!(row.raw_data["end_cfi"], "/4/2/1:12");
        assert_eq!(row.raw_data["spine_index"], 0);
        assert_eq!(row.annot_type, "underline");
        update_note(&lib, row.id, "corrected", None).unwrap();
        assert_eq!(scan(), 0);
        assert_eq!(rows()[0].notes, "corrected");
        delete(&lib, row.id).unwrap();
        assert_eq!(scan(), 0);
        assert!(rows().is_empty());
        // An explicit Calibre import can restore a deletion. A scan must
        // recognize that same highlight rather than adding a second one.
        import_calibre_json_scoped(&lib, Some(book), "EPUB", &payload).unwrap();
        assert_eq!(scan(), 0);
        assert_eq!(rows().len(), 1);

        let alias = epub.with_extension("epub3");
        fs::copy(&epub, &alias).unwrap();
        let (other, _) = crate::import_file(&lib, &alias).unwrap();
        assert_eq!(import_book_embedded(&lib, other).unwrap(), 1);
        assert_eq!(
            import_from_file_scoped(&lib, Some(other), "EPUB3", &alias).unwrap(),
            (0, 0)
        );
        let highlights = list(&lib, Some(other), None, None).unwrap();
        assert_eq!(highlights.len(), 1);
        assert_eq!(highlights[0].format, "EPUB3");

        // Upgrade a pre-UUID scan in place without losing an edit made since then.
        let old_book = crate::add_checked(
            &lib,
            Some(&epub),
            &crate::Import {
                title: "Old scan".into(),
                ..Default::default()
            },
            true,
        )
        .unwrap()
        .unwrap();
        let mut old = parse_calibre_bookmarks(payload.as_bytes()).pop().unwrap();
        old.calibre_highlight = None;
        import_extracted(&lib, old_book, "EPUB", &[old], DEFAULT_USER).unwrap();
        let saved = || list(&lib, Some(old_book), Some("EPUB"), None).unwrap();
        let old_row = saved().pop().unwrap();
        assert!(old_row.annot_id.starts_with("bindery:"));
        update_note(&lib, old_row.id, "local note", None).unwrap();
        import_book_embedded(&lib, old_book).unwrap();
        let migrated = saved();
        assert_eq!(migrated.len(), 1);
        assert_eq!(migrated[0].id, old_row.id);
        assert_eq!(migrated[0].annot_id, uuid);
        assert_eq!(migrated[0].raw_data["end_cfi"], "/4/2/1:12");
        assert_eq!(migrated[0].notes, "local note");
    }

    #[test]
    fn import_stock_calibre_nested_collection_bom_dotfile_and_calibre_bookmarks() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();
        let b1 = crate::add_checked(
            &lib,
            None,
            &crate::Import {
                title: "Book One".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
            true,
        )
        .unwrap()
        .unwrap();
        let b2 = crate::add_checked(
            &lib,
            None,
            &crate::Import {
                title: "Book Two".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
            true,
        )
        .unwrap()
        .unwrap();

        // 1. Stock Calibre Browse Annotations nested JSON export with UTF-8 BOM and bare `.calibre-annotations` filename.
        let nested_json = format!(
            "\u{feff}{}",
            json!({
                "version": 1,
                "type": "calibre_annotation_collection",
                "annotations": [
                    {
                        "book_id": b1,
                        "format": "EPUB",
                        "user_type": "web",
                        "user": "alice",
                        "annotation": {
                            "type": "highlight",
                            "uuid": "stock-hl-1",
                            "highlighted_text": "Nested Calibre quote",
                            "notes": "Nested note",
                            "style": {"kind": "color", "which": "green"},
                            "timestamp": "2026-04-10T09:00:00+00:00"
                        }
                    },
                    {
                        "book_id": b2,
                        "format": "KEPUB",
                        "user_type": "local",
                        "user": "bob",
                        "annotation": {
                            "type": "bookmark",
                            "title": "Chapter Three",
                            "pos": "epubcfi(/6/6!/4/2)",
                            "timestamp": "2026-04-10T10:00:00+00:00"
                        }
                    }
                ]
            })
        );
        let dotfile = dir.path().join(".calibre-annotations");
        fs::write(&dotfile, &nested_json).unwrap();
        assert_eq!(
            import_from_file_scoped(&lib, None, "TXT", &dotfile).unwrap(),
            (2, 0)
        );
        let b1_items = list(&lib, Some(b1), None, None).unwrap();
        assert_eq!(b1_items.len(), 1);
        assert_eq!(b1_items[0].highlighted_text, "Nested Calibre quote");
        assert_eq!(b1_items[0].notes, "Nested note");
        assert_eq!(b1_items[0].format, "EPUB");
        let b2_items = list(&lib, Some(b2), None, None).unwrap();
        assert_eq!(b2_items.len(), 1);
        assert_eq!(b2_items[0].title, "Chapter Three");
        assert_eq!(b2_items[0].format, "KEPUB");
        {
            let db = crate::connect_read(&lib).unwrap();
            let (ut, u): (String, String) = db
                .query_row(
                    "SELECT user_type, user FROM annotations WHERE book=?1 AND annot_id='stock-hl-1'",
                    [b1],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!((ut.as_str(), u.as_str()), ("web", "alice"));
        }

        // 2. Standalone legacy calibre_bookmarks.txt (both `^` and `*^*`, skipping current-page bookmark).
        let bm_path = dir.path().join("calibre_bookmarks.txt");
        fs::write(
            &bm_path,
            "calibre_current_page_bookmark^0#/2/4\nPrologue^0#/4/2/1:0\nEpilogue*^*spine5*^*0.95\n",
        )
        .unwrap();
        assert_eq!(
            import_from_file_scoped(&lib, Some(b1), "EPUB", &bm_path).unwrap(),
            (2, 0)
        );
        let b1_bms = list(&lib, Some(b1), None, Some("bookmark")).unwrap();
        assert_eq!(b1_bms.len(), 2);
        assert!(b1_bms.iter().any(|a| a.title == "Prologue"));
        assert!(b1_bms.iter().any(|a| a.title == "Epilogue"));

        // 3. Embedded META-INF/calibre_bookmarks.txt inside an attached EPUB via import_book_embedded.
        let epub_bytes = minimal_stored_zip(&[
            ("mimetype", b"application/epub+zip"),
            (
                "META-INF/calibre_bookmarks.txt",
                b"calibre_current_page_bookmark^1#/2/2\nEmbedded Bookmark^2#/4/6/1:0\n",
            ),
        ]);
        let epub_file = dir.path().join("embedded.epub");
        fs::write(&epub_file, &epub_bytes).unwrap();
        crate::attach_format(&lib, b2, &epub_file, true).unwrap();
        // A later unreadable PDF must not leave a partial EPUB import behind.
        let pdf_file = dir.path().join("unreadable.pdf");
        fs::write(&pdf_file, b"not a PDF").unwrap();
        crate::attach_format(&lib, b2, &pdf_file, true).unwrap();
        assert!(import_book_embedded(&lib, b2).is_err());
        assert!(
            list(&lib, Some(b2), Some("EPUB"), Some("bookmark"))
                .unwrap()
                .is_empty()
        );
        crate::remove_format(&lib, b2, "PDF").unwrap();
        assert_eq!(import_book_embedded(&lib, b2).unwrap(), 1);
        let b2_epub_bms = list(&lib, Some(b2), Some("EPUB"), Some("bookmark")).unwrap();
        assert_eq!(b2_epub_bms.len(), 1);
        assert_eq!(b2_epub_bms[0].title, "Embedded Bookmark");
    }
}
