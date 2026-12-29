//! Sync library metadata (series, subtitle, book stats, core metadata) into
//! a Kobo reader's `.kobo/KoboReader.sqlite` `content` table.
use crate::DeviceBook;
use crate::folder::{self, nullable_bool_false, nullable_bool_true, nullable_text};
use rusqlite::{Connection, OpenFlags, OptionalExtension, types::Value as Sql};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::BTreeMap, io, path::Path};

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(deserialize_with = "nullable_bool_true")]
    pub update_device_metadata: bool,
    #[serde(deserialize_with = "nullable_bool_true")]
    pub update_series: bool,
    #[serde(deserialize_with = "nullable_bool_false")]
    pub force_series_id: bool,
    #[serde(deserialize_with = "nullable_bool_false")]
    pub update_core_metadata: bool,
    #[serde(deserialize_with = "nullable_bool_false")]
    pub update_purchased_kepubs: bool,
    #[serde(deserialize_with = "nullable_bool_false")]
    pub update_subtitle: bool,
    #[serde(deserialize_with = "nullable_text")]
    pub subtitle_template: String,
    #[serde(deserialize_with = "nullable_bool_false")]
    pub use_series_index_template: bool,
    #[serde(deserialize_with = "nullable_text")]
    pub series_index_template: String,
    #[serde(deserialize_with = "nullable_bool_false")]
    pub update_bookstats: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            update_device_metadata: true,
            update_series: true,
            force_series_id: false,
            update_core_metadata: false,
            update_purchased_kepubs: false,
            update_subtitle: false,
            subtitle_template: String::new(),
            use_series_index_template: false,
            series_index_template: String::new(),
            update_bookstats: false,
        }
    }
}

impl Settings {
    fn load_raw_for_device(device: &str) -> io::Result<Value> {
        folder::config_file(&format!("device_drivers_{device}.py.json"))
    }

    pub fn from_raw(raw: Value) -> io::Result<Self> {
        if raw.is_null() {
            return Ok(Self::default());
        }
        serde_json::from_value(raw).map_err(io::Error::other)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub matched: usize,
    pub updated: usize,
}

fn formatted(value: &Value, sep: &str) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .map(|v| formatted(v, sep))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(sep),
        Value::Bool(b) => if *b { "Yes" } else { "No" }.into(),
        other => other.to_string(),
    }
}

fn format_datetime(value: &Value) -> String {
    match folder::device_timestamp_str(value) {
        Some(s) if !bindery_catalogue::is_undefined_datetime(s) => s.to_owned(),
        _ => String::new(),
    }
}

fn template_field(metadata: &Value, key: &str) -> String {
    let key = key.to_lowercase();
    match key.as_str() {
        "authors" | "author" => formatted(&metadata["authors"], " & "),
        "rating" => match metadata["rating"].as_f64() {
            Some(n) if n.is_finite() && n > 0.0 => format_series_index(n),
            _ => String::new(),
        },
        "pubdate" | "timestamp" | "last_modified" | "date" => {
            let field = if key == "date" {
                "timestamp"
            } else {
                key.as_str()
            };
            format_datetime(&metadata[field])
        }
        "id" => metadata["id"]
            .as_i64()
            .or_else(|| metadata["application_id"].as_i64())
            .map(|n| n.to_string())
            .unwrap_or_default(),
        "isbn" => metadata["identifiers"]["isbn"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        "identifiers" => metadata["identifiers"]
            .as_object()
            .map(|ids| {
                ids.iter()
                    .filter_map(|(k, v)| Some(format!("{k}:{}", v.as_str()?)))
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default(),
        "series_index" => {
            if metadata["series"]
                .as_str()
                .is_none_or(|s| s.trim().is_empty())
            {
                String::new()
            } else if let Some(n) = metadata["series_index"].as_f64() {
                format_series_index(n)
            } else {
                formatted(&metadata["series_index"], ", ")
            }
        }
        k if k.starts_with('#') => {
            if let Some(base) = k.strip_suffix("_index")
                && let Some(meta) = metadata["user_metadata"].get(base)
                && meta["datatype"] == "series"
            {
                if meta["#value#"].as_str().is_none_or(|s| s.trim().is_empty()) {
                    return String::new();
                }
                return match meta["#extra#"].as_f64() {
                    Some(n) => format_series_index(n),
                    None => formatted(&meta["#extra#"], ", "),
                };
            }
            let meta = &metadata["user_metadata"][k];
            match meta["datatype"].as_str() {
                Some("rating") => match meta["#value#"].as_f64() {
                    Some(n) if n.is_finite() && n > 0.0 => format_series_index(n / 2.0),
                    _ => String::new(),
                },
                Some("datetime") => format_datetime(&meta["#value#"]),
                _ => {
                    let sep = if meta["display"]["is_names"] == true {
                        " & "
                    } else {
                        ", "
                    };
                    formatted(&meta["#value#"], sep)
                }
            }
        }
        k => formatted(&metadata[k], ", "),
    }
}

pub(crate) fn template_globals(
    version: &crate::kobo_covers::KoboVersion,
    dbversion: i64,
) -> BTreeMap<String, String> {
    let fw = version.display_firmware_version();
    BTreeMap::from([
        ("serial_number".into(), version.serial_number.clone()),
        ("firmware_version".into(), fw.clone()),
        ("display_firmware_version".into(), fw),
        (
            "dbversion".into(),
            if dbversion > 0 {
                dbversion.to_string()
            } else {
                String::new()
            },
        ),
    ])
}

pub(crate) fn render_template_with_globals(
    template: &str,
    metadata: &Value,
    stored: Option<&bindery_catalogue::template::Stored>,
    globals: Option<&BTreeMap<String, String>>,
) -> io::Result<String> {
    let trimmed = template.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let lookup = |name: &str| Ok(template_field(metadata, name));
    let ctx = bindery_catalogue::template::Context {
        metadata,
        field: &lookup,
        stored,
    };
    match globals {
        Some(g) => ctx.render_with_globals(trimmed, g),
        None => ctx.render(trimmed),
    }
    .map_err(io::Error::other)
}

/// KoboTouch uses Python's default `:g` precision for the display number.
fn kobo_series_number(value: f64) -> String {
    let scientific = format!("{value:.5e}");
    let Some((digits, exponent)) = scientific.split_once('e') else {
        return String::new();
    };
    let exponent: i32 = exponent.parse().expect("formatted decimal exponent");
    let trim = |text: &str| text.trim_end_matches('0').trim_end_matches('.').to_owned();
    match exponent {
        -4..=4 => trim(&format!("{value:.prec$}", prec = (5 - exponent) as usize)),
        5 => format!("{value:.0}"),
        _ => format!("{}e{exponent:+03}", trim(digits)),
    }
}

fn format_series_index(value: f64) -> String {
    if !value.is_finite() {
        return String::new();
    }
    if (value.fract()).abs() < 1e-9 {
        format!("{}", value.round() as i64)
    } else {
        let s = format!("{value:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

/// Only allow UUID-less `application_id` resolution when `driveinfo.calibre`
/// does not record a different library UUID (scanned books already require a
/// UUID before setting `application_id`, so this also protects explicit callers).
pub(crate) fn allow_application_id(root: &Path, lib_db: &Connection) -> bool {
    let Ok(info) =
        folder::read_device_json::<Value>(root, "driveinfo.calibre", Some(".driveinfo.calibre"))
    else {
        return true;
    };
    let Some(last_lib) = info["last_library_uuid"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return true;
    };
    let Ok(Some(lib_uuid)) = lib_db
        .query_row("SELECT uuid FROM library_id LIMIT 1", [], |r| {
            r.get::<_, Option<String>>(0)
        })
        .optional()
    else {
        return true;
    };
    lib_uuid
        .as_deref()
        .map(str::trim)
        .is_none_or(|u| u.is_empty() || u.eq_ignore_ascii_case(last_lib))
}

pub(crate) fn resolve_library_book(
    lib_db: &Connection,
    library: &Path,
    book: &DeviceBook,
    allow_app_id: bool,
) -> io::Result<Option<(i64, Value)>> {
    let mut id = None;
    let book_uuid = book
        .uuid
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(uuid) = book_uuid {
        id = lib_db
            .query_row(
                "SELECT id FROM books WHERE uuid = ? COLLATE NOCASE",
                [uuid],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .map_err(io::Error::other)?;
        // A book carrying a UUID that is absent from this library must not collide
        // with another library's book sharing the same integer id or title.
        if id.is_none() {
            return Ok(None);
        }
    }
    if id.is_none()
        && allow_app_id
        && let Some(app_id) = book.application_id
    {
        let exists: bool = lib_db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM books WHERE id = ?)",
                [app_id],
                |r| r.get(0),
            )
            .map_err(io::Error::other)?;
        if exists {
            id = Some(app_id);
        }
    }
    if id.is_none() && !book.title.trim().is_empty() {
        let mut stmt = lib_db
            .prepare("SELECT id FROM books WHERE lower(title) = lower(?) LIMIT 2")
            .map_err(io::Error::other)?;
        let matches: Vec<i64> = stmt
            .query_map([book.title.trim()], |r| r.get(0))
            .map_err(io::Error::other)?
            .collect::<Result<_, _>>()
            .map_err(io::Error::other)?;
        if matches.len() == 1 {
            let candidate = matches[0];
            let device_authors: Vec<String> = book
                .authors
                .iter()
                .map(|a| a.trim().to_lowercase())
                .filter(|a| !a.is_empty() && a != "unknown")
                .collect();
            let author_ok = if device_authors.is_empty() {
                true
            } else {
                let mut astmt = lib_db
                    .prepare(
                        "SELECT a.name FROM authors a JOIN books_authors_link l ON a.id = l.author WHERE l.book = ?",
                    )
                    .map_err(io::Error::other)?;
                let lib_authors: Vec<String> = astmt
                    .query_map([candidate], |r| r.get::<_, String>(0))
                    .map_err(io::Error::other)?
                    .collect::<Result<Vec<String>, _>>()
                    .map_err(io::Error::other)?
                    .into_iter()
                    .map(|a| a.replace('|', ",").trim().to_lowercase())
                    .filter(|a| !a.is_empty())
                    .collect();
                lib_authors.is_empty() || lib_authors.iter().any(|la| device_authors.contains(la))
            };
            if author_ok {
                id = Some(candidate);
            }
        }
    }
    let Some(id) = id else {
        return Ok(None);
    };
    let mut meta = bindery_catalogue::metadata(library, id).map_err(io::Error::other)?;
    let custom =
        bindery_catalogue::custom::device_fields(library, Some(id)).map_err(io::Error::other)?;
    meta["user_metadata"] = Value::Object(custom);
    meta["id"] = serde_json::json!(id);
    meta["application_id"] = serde_json::json!(id);
    Ok(Some((id, meta)))
}

pub(crate) fn find_content_id(
    conn: &Connection,
    book: &DeviceBook,
    storage: Option<folder::Storage>,
) -> rusqlite::Result<Option<String>> {
    let mut candidates = Vec::new();
    if let Some(kobo) = &book.kobo
        && !kobo.content_id.is_empty()
    {
        candidates.push(kobo.content_id.clone());
    }
    let rel = book.path.replace('\\', "/");
    let rel = rel.trim_start_matches('/');
    if !rel.is_empty() {
        match storage {
            Some(slot @ folder::Storage::Main) => {
                candidates.push(crate::kobo_db::content_id(slot, rel));
                candidates.push(format!("/mnt/onboard/{rel}"));
            }
            Some(slot @ (folder::Storage::CardA | folder::Storage::CardB)) => {
                candidates.push(crate::kobo_db::content_id(slot, rel));
                candidates.push(format!("/mnt/sd/{rel}"));
            }
            None => {
                candidates.push(crate::kobo_db::content_id(folder::Storage::Main, rel));
                candidates.push(crate::kobo_db::content_id(folder::Storage::CardA, rel));
                candidates.push(format!("/mnt/onboard/{rel}"));
                candidates.push(format!("/mnt/sd/{rel}"));
            }
        }
    }
    for candidate in candidates {
        let found: Option<String> = conn
            .query_row(
                "SELECT ContentID FROM content WHERE ContentID = ? AND BookID IS NULL LIMIT 1",
                [&candidate],
                |r| r.get(0),
            )
            .optional()?;
        if found.is_some() {
            return Ok(found);
        }
    }
    Ok(None)
}

fn content_columns(conn: &Connection) -> rusqlite::Result<BTreeMap<String, String>> {
    let mut stmt = conn.prepare("PRAGMA table_info(content)")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
    let mut map = BTreeMap::new();
    for col in rows {
        let col = col?;
        map.insert(col.to_ascii_lowercase(), col);
    }
    Ok(map)
}

fn book_stat(rendered: &str) -> Option<Sql> {
    let s = rendered.trim();
    if s.is_empty() {
        return Some(Sql::Null);
    }
    if let Ok(n) = s.parse::<i64>() {
        return Some(Sql::Integer(n));
    }
    // SQLite retains fractional estimates even in INTEGER-affinity columns.
    s.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .map(Sql::Real)
}

fn clean_pubdate(raw: Option<&str>) -> Option<String> {
    use chrono::Datelike;
    let s = raw?.trim();
    if bindery_catalogue::is_undefined_datetime(s) {
        return None;
    }
    if let Some(utc) = folder::parse_device_timestamp(s) {
        return (utc.year() > 101).then(|| utc.format("%Y-%m-%dT%H:%M:%SZ").to_string());
    }
    let iso = s.replace(' ', "T");
    if let Ok(date) = chrono::NaiveDate::parse_from_str(&iso, "%Y-%m-%d") {
        return (date.year() > 101).then(|| format!("{date}T00:00:00Z"));
    }
    Some(iso)
}

// A sideloaded book belongs in the same series as its store editions.
fn purchased_series(conn: &Connection) -> rusqlite::Result<BTreeMap<String, String>> {
    conn.prepare(
        "SELECT Series, SeriesID FROM content
         WHERE BookID IS NULL AND Series IS NOT NULL AND SeriesID IS NOT NULL
         AND ContentID NOT LIKE 'file:///mnt/%' AND ContentID NOT LIKE '/mnt/%'
         ORDER BY ContentID",
    )?
    .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
    .collect()
}

fn plugboard_format(content_id: &str) -> &str {
    if content_id.to_ascii_lowercase().ends_with(".kepub.epub") {
        return "kepub";
    }
    Path::new(content_id)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("kepub")
}

fn sql_values_equal(a: &Sql, b: &Sql) -> bool {
    match (a, b) {
        (Sql::Null, Sql::Null) => true,
        (Sql::Integer(x), Sql::Integer(y)) => x == y,
        (Sql::Real(x), Sql::Real(y)) => (x - y).abs() < 1e-9,
        (Sql::Integer(x), Sql::Real(y)) | (Sql::Real(y), Sql::Integer(x)) => {
            (*x as f64 - y).abs() < 1e-9
        }
        (Sql::Text(x), Sql::Text(y)) => x == y,
        (Sql::Blob(x), Sql::Blob(y)) => x == y,
        _ => false,
    }
}

/// Synchronize library metadata into `.kobo/KoboReader.sqlite` for matched `DeviceBook`s.
pub fn sync_for_device(
    root: &Path,
    library: &Path,
    books: &[DeviceBook],
    device: &str,
    storage: Option<folder::Storage>,
) -> io::Result<SyncReport> {
    if device == "KOBO" {
        return Ok(SyncReport::default());
    }
    let root = root.canonicalize()?;
    if !crate::kobo_db::present(&root)? {
        return Ok(SyncReport::default());
    }
    let raw_prefs = Settings::load_raw_for_device(device)?;
    let settings = Settings::from_raw(raw_prefs.clone())?;
    if !settings.update_device_metadata {
        return Ok(SyncReport::default());
    }
    if books.is_empty() {
        return Ok(SyncReport::default());
    }
    let (mut kobo_db, ctx) = crate::kobo_db::open_write(&root)?;
    let ver = ctx.db_version;
    let fw = &ctx.version.firmware;
    if !ctx.supports_touch_writes(&raw_prefs, false) {
        crate::diag::record(
            "kobo",
            "metadata_sync_skip",
            format_args!("driver={device} db_ver={ver} fw={fw:?}"),
        );
        return Ok(SyncReport::default());
    }
    let globals = template_globals(&ctx.version, ver);
    let lib_db = folder::open_sqlite(
        &library.join("metadata.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(io::Error::other)?;
    let allow_app_id = allow_application_id(&root, &lib_db);
    let stored = bindery_catalogue::template::Stored::read(&lib_db).map_err(io::Error::other)?;
    let plugboards = bindery_catalogue::plugboard::read(&lib_db).map_err(io::Error::other)?;
    let cols = content_columns(&kobo_db).map_err(crate::kobo_db::map_error)?;
    if !cols.contains_key("contentid") || !cols.contains_key("bookid") {
        return Ok(SyncReport::default());
    }
    let col = |name: &str| cols.get(&name.to_ascii_lowercase()).cloned();

    let any_series = settings.update_core_metadata || settings.update_series;
    let series_list = any_series && crate::kobo_catalogue::supports_series_list(ver, fw);
    let store_ids = if series_list
        && !settings.force_series_id
        && col("SeriesID").is_some()
        && col("Series").is_some()
    {
        purchased_series(&kobo_db).map_err(crate::kobo_db::map_error)?
    } else {
        BTreeMap::new()
    };

    let mut report = SyncReport::default();
    let mut pending_writes: Vec<(String, Vec<(String, Sql)>)> = Vec::new();

    for book in books {
        let Some((_, raw_meta)) = resolve_library_book(&lib_db, library, book, allow_app_id)?
        else {
            continue;
        };
        let Some(content_id) =
            find_content_id(&kobo_db, book, storage).map_err(crate::kobo_db::map_error)?
        else {
            continue;
        };
        report.matched += 1;

        let is_purchased_kepub =
            !content_id.starts_with("file:///mnt/") && !content_id.starts_with("/mnt/");
        if book.kobo.as_ref().is_some_and(|k| !k.allows_shelves) {
            continue;
        }
        let update_core = settings.update_core_metadata
            && (!is_purchased_kepub || settings.update_purchased_kepubs);
        let update_series = update_core || settings.update_series;
        if !update_series {
            continue;
        }

        // Match Calibre 9.19 KoboTouch: try full 4-step find_plugboard for the
        // actual format first, then fall back to 4-step find_plugboard for EPUB
        // when the file is KEPUB. Only if neither matched, fall back to an exact
        // `device_db[device]` rule (never `device_db["any device"]`).
        let mut meta = std::borrow::Cow::Borrowed(&raw_meta);
        if update_core {
            let format = plugboard_format(&content_id).to_ascii_lowercase();
            let has_exact_device_db = plugboards["device_db"]
                .get(device)
                .and_then(Value::as_array)
                .is_some_and(|v| !v.is_empty());
            let chosen = if folder::has_any_plugboard(&plugboards, &format, device) {
                Some(format.as_str())
            } else if format == "kepub" && folder::has_any_plugboard(&plugboards, "epub", device) {
                Some("epub")
            } else if has_exact_device_db {
                Some("device_db")
            } else {
                None
            };
            if let Some(chosen) = chosen {
                meta = bindery_catalogue::plugboard::apply_with_stored(
                    &raw_meta,
                    &plugboards,
                    chosen,
                    device,
                    Some(&stored),
                )
                .map_err(io::Error::other)?;
            }
        }
        let mut updates: Vec<(String, Sql)> = Vec::new();

        // 1. Series metadata
        if update_series && let Some(series_col) = col("Series") {
            let series = meta["series"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let series_index = meta["series_index"].as_f64();
            let series_number = if series.is_some() {
                if settings.use_series_index_template {
                    if settings.series_index_template.trim().is_empty() {
                        None
                    } else {
                        match render_template_with_globals(
                            &settings.series_index_template,
                            &meta,
                            Some(&stored),
                            Some(&globals),
                        ) {
                            Ok(rendered) => Some(rendered.trim().to_owned()),
                            Err(err) => {
                                crate::diag::record(
                                    "kobo",
                                    "series_index_template_err",
                                    format_args!(
                                        "content_id={} err={}",
                                        crate::diag::quote(&content_id),
                                        crate::diag::quote(&err.to_string()),
                                    ),
                                );
                                None
                            }
                        }
                    }
                } else {
                    series_index
                        .map(kobo_series_number)
                        .filter(|s| !s.is_empty())
                }
            } else {
                None
            };

            updates.push((
                series_col,
                series.map_or(Sql::Null, |s| Sql::Text(s.to_owned())),
            ));
            if let Some(num_col) = col("SeriesNumber") {
                updates.push((
                    num_col,
                    series_number
                        .as_ref()
                        .map_or(Sql::Null, |s| Sql::Text(s.clone())),
                ));
            }
            if settings.force_series_id || (series_list && !is_purchased_kepub) {
                if let Some(id_col) = col("SeriesID") {
                    let id = series.map(|name| store_ids.get(name).map_or(name, String::as_str));
                    updates.push((id_col, id.map_or(Sql::Null, |s| Sql::Text(s.to_owned()))));
                }
                if let Some(float_col) = col("SeriesNumberFloat") {
                    // The display template can be arbitrary text, including a different number.
                    let index = series.and(series_index).filter(|v| v.is_finite());
                    updates.push((float_col, index.map_or(Sql::Null, Sql::Real)));
                }
            }
        }

        // 2. Subtitle
        if update_core
            && settings.update_subtitle
            && ver >= 65
            && let Some(sub_col) = col("Subtitle")
        {
            let rendered = match render_template_with_globals(
                &settings.subtitle_template,
                &raw_meta,
                Some(&stored),
                Some(&globals),
            ) {
                Ok(rendered) => rendered,
                Err(err) => {
                    crate::diag::record(
                        "kobo",
                        "subtitle_template_err",
                        format_args!(
                            "content_id={} err={}",
                            crate::diag::quote(&content_id),
                            crate::diag::quote(&err.to_string()),
                        ),
                    );
                    "PLUGBOARD TEMPLATE ERROR".to_owned()
                }
            };
            let trimmed = rendered.trim();
            updates.push((
                sub_col,
                if trimmed.is_empty() {
                    Sql::Null
                } else {
                    Sql::Text(rendered)
                },
            ));
        }

        // 3. Book stats
        if update_core
            && settings.update_bookstats
            && ver >= 168
            && fw.as_slice() >= &[4, 32, 19501][..]
        {
            for (name, key) in [
                ("StorePages", "bookstats_pagecount_template"),
                ("StoreWordCount", "bookstats_wordcount_template"),
                (
                    "StoreTimeToReadLowerEstimate",
                    "bookstats_timetoread_lower_template",
                ),
                (
                    "StoreTimeToReadUpperEstimate",
                    "bookstats_timetoread_upper_template",
                ),
            ] {
                if let Some(template) = raw_prefs[key].as_str()
                    && let Some(stat_col) = col(name)
                {
                    match render_template_with_globals(
                        template,
                        &raw_meta,
                        Some(&stored),
                        Some(&globals),
                    ) {
                        Ok(rendered) => {
                            if let Some(val) = book_stat(&rendered) {
                                updates.push((stat_col, val));
                            }
                        }
                        Err(err) => {
                            crate::diag::record(
                                "kobo",
                                "bookstats_template_err",
                                format_args!(
                                    "content_id={} col={name} err={}",
                                    crate::diag::quote(&content_id),
                                    crate::diag::quote(&err.to_string()),
                                ),
                            );
                        }
                    }
                }
            }
        }

        // 4. Core metadata
        if update_core {
            if let Some(title_col) = col("Title")
                && let Some(title) = meta["title"].as_str().filter(|s| !s.is_empty())
            {
                updates.push((title_col, Sql::Text(title.to_owned())));
            }
            if let Some(attr_col) = col("Attribution") {
                let authors = crate::device_db::formatted_authors(&meta["authors"]);
                if !authors.is_empty() {
                    updates.push((attr_col, Sql::Text(authors)));
                }
            }
            if let Some(pub_col) = col("Publisher") {
                let publisher = meta["publisher"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                updates.push((
                    pub_col,
                    publisher.map_or(Sql::Null, |s| Sql::Text(s.to_owned())),
                ));
            }
            if let Some(date_col) = col("DateCreated") {
                let date = clean_pubdate(meta["pubdate"].as_str());
                updates.push((date_col, date.map_or(Sql::Null, Sql::Text)));
            }
            if let Some(desc_col) = col("Description") {
                let desc = meta["comments"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                updates.push((desc_col, desc.map_or(Sql::Null, Sql::Text)));
            }
            if let Some(isbn_col) = col("ISBN") {
                let isbn = meta["identifiers"]["isbn"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                updates.push((
                    isbn_col,
                    isbn.map_or(Sql::Null, |s| Sql::Text(s.to_owned())),
                ));
            }
            if let Some(lang_col) = col("Language") {
                let lang = meta["languages"]
                    .as_array()
                    .and_then(|a| a.first())
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                updates.push((lang_col, lang.map_or(Sql::Null, Sql::Text)));
            }
        }

        if updates.is_empty() {
            continue;
        }
        let select_cols: Vec<String> = updates.iter().map(|(c, _)| format!("\"{c}\"")).collect();
        let select_sql = format!(
            "SELECT {} FROM content WHERE ContentID = ? AND BookID IS NULL",
            select_cols.join(", ")
        );
        let existing: Option<Vec<Sql>> = kobo_db
            .query_row(&select_sql, [&content_id], |r| {
                (0..updates.len())
                    .map(|i| r.get::<_, Sql>(i))
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .optional()
            .map_err(crate::kobo_db::map_error)?;
        let changed_updates: Vec<(String, Sql)> = if let Some(existing) = existing {
            updates
                .into_iter()
                .zip(existing)
                .filter_map(|((c, mut desired), current)| {
                    if c.eq_ignore_ascii_case("Language")
                        && let Sql::Text(language) = &desired
                    {
                        let original = match &current {
                            Sql::Text(text) => Some(text.as_str()),
                            _ => None,
                        };
                        let normalized =
                            bindery_formats::languages::for_opf(original.into_iter(), language);
                        if let Some(code) = normalized.into_iter().next() {
                            desired = Sql::Text(code);
                        }
                    }
                    (!sql_values_equal(&current, &desired)).then_some((c, desired))
                })
                .collect()
        } else {
            updates
        };
        if !changed_updates.is_empty() {
            pending_writes.push((content_id, changed_updates));
        }
    }

    if pending_writes.is_empty() {
        return Ok(report);
    }

    let tx = kobo_db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(crate::kobo_db::map_error)?;
    for (content_id, updates) in pending_writes {
        let assignments: Vec<String> = updates
            .iter()
            .enumerate()
            .map(|(i, (c, _))| format!("\"{c}\" = ?{}", i + 1))
            .collect();
        let sql = format!(
            "UPDATE content SET {} WHERE ContentID = ?{} AND BookID IS NULL",
            assignments.join(", "),
            updates.len() + 1
        );
        let mut values: Vec<Sql> = updates.into_iter().map(|(_, v)| v).collect();
        values.push(Sql::Text(content_id));
        let changed = tx
            .execute(&sql, rusqlite::params_from_iter(values))
            .map_err(crate::kobo_db::map_error)?;
        if changed > 0 {
            report.updated += 1;
        }
    }

    tx.commit().map_err(crate::kobo_db::map_error)?;
    crate::diag::record(
        "kobo",
        "metadata_sync_ok",
        format_args!(
            "driver={device} storage={storage:?} matched={} updated={}",
            report.matched, report.updated,
        ),
    );
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn kobo_series_display_uses_six_significant_digits() {
        for (value, expected) in [
            (0., "0"),
            (2.5, "2.5"),
            (1.23456789, "1.23457"),
            (0.00001234, "1.234e-05"),
            (1234567., "1.23457e+06"),
            (100000., "100000"),
            (999999.9, "1e+06"),
        ] {
            assert_eq!(kobo_series_number(value), expected);
        }
    }

    #[test]
    fn sync_skips_unsupported_dbversion_and_rejects_symlink_db() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        bindery_catalogue::create(&lib).unwrap();
        let epub = dir.path().join("book.epub");
        fs::write(&epub, b"dummy").unwrap();
        let id = bindery_catalogue::add(
            &lib,
            &epub,
            &bindery_catalogue::Import {
                title: "Dune".into(),
                authors: vec!["Frank Herbert".into()],
                fields: [
                    ("series".into(), "Dune Chronicles".into()),
                    ("series_index".into(), "1".into()),
                ]
                .into(),
                ..Default::default()
            },
        )
        .unwrap();

        let dev = dir.path().join("Kobo");
        fs::create_dir_all(dev.join(".kobo")).unwrap();
        let db_path = dev.join(".kobo/KoboReader.sqlite");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE dbversion (version INTEGER);
             INSERT INTO dbversion VALUES (999);
             CREATE TABLE content (ContentID TEXT, BookID TEXT, Title TEXT, Attribution TEXT, Series TEXT, SeriesNumber TEXT);
             INSERT INTO content VALUES ('file:///mnt/onboard/Dune.epub', NULL, 'Dune', 'Frank Herbert', NULL, NULL);",
        )
        .unwrap();
        drop(conn);

        let book = DeviceBook {
            title: "Dune".into(),
            authors: vec!["Frank Herbert".into()],
            path: "Dune.epub".into(),
            uuid: None,
            application_id: Some(id),
            kobo: None,
            collections: vec![],
        };
        let report =
            sync_for_device(&dev, &lib, std::slice::from_ref(&book), "KOBOTOUCH", None).unwrap();
        assert_eq!(report.updated, 0);

        let conn = Connection::open(&db_path).unwrap();
        let series: Option<String> = conn
            .query_row(
                "SELECT Series FROM content WHERE ContentID = 'file:///mnt/onboard/Dune.epub'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(series, None, "unsupported dbversion must not be mutated");
        drop(conn);

        #[cfg(unix)]
        {
            let link_dev = dir.path().join("SymlinkKobo");
            fs::create_dir_all(link_dev.join(".kobo")).unwrap();
            std::os::unix::fs::symlink(&db_path, link_dev.join(".kobo/KoboReader.sqlite")).unwrap();
            assert!(
                sync_for_device(
                    &link_dev,
                    &lib,
                    std::slice::from_ref(&book),
                    "KOBOTOUCH",
                    None,
                )
                .is_err()
            );
            assert!(
                crate::kobo_shelves::sync_all_for_device(
                    &link_dev,
                    0,
                    &lib,
                    &[book],
                    "KOBOTOUCH",
                    None,
                )
                .is_err()
            );
        }
    }

    #[test]
    fn find_content_id_respects_storage_scope() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE content (ContentID TEXT, BookID TEXT);
             INSERT INTO content VALUES ('file:///mnt/onboard/Dune.epub', NULL);",
        )
        .unwrap();
        let unindexed = DeviceBook {
            title: "Dune".into(),
            authors: vec!["Frank Herbert".into()],
            path: "Dune.epub".into(),
            uuid: None,
            application_id: None,
            kobo: None,
            collections: vec![],
        };
        assert_eq!(
            find_content_id(&conn, &unindexed, Some(folder::Storage::Main)).unwrap(),
            Some("file:///mnt/onboard/Dune.epub".into())
        );
        assert_eq!(
            find_content_id(&conn, &unindexed, Some(folder::Storage::CardA)).unwrap(),
            None,
            "SD-card lookup must not collide with /mnt/onboard/ row"
        );
        conn.execute(
            "INSERT INTO content VALUES ('file:///mnt/sd/Dune.epub', NULL)",
            [],
        )
        .unwrap();
        assert_eq!(
            find_content_id(&conn, &unindexed, Some(folder::Storage::CardA)).unwrap(),
            Some("file:///mnt/sd/Dune.epub".into())
        );
    }

    #[test]
    fn templates_suppress_unrated_zero_and_sentinel_dates_and_unwrap_jsoncodec_datetime() {
        let unrated = serde_json::json!({
            "title": "Dune",
            "rating": 0.0,
            "pubdate": "0101-01-01 00:00:00+00:00",
            "timestamp": "None",
            "last_modified": {"__class__": "datetime.datetime", "__value__": "0101-01-01T00:00:00+00:00"},
            "user_metadata": {
                "#read_at": {
                    "datatype": "datetime",
                    "#value#": {"__class__": "datetime.datetime", "__value__": "0101-01-01T00:00:00+00:00"}
                },
                "#empty_date": {
                    "datatype": "datetime",
                    "#value#": "none"
                }
            }
        });
        assert_eq!(
            render_template_with_globals("{rating}", &unrated, None, None).unwrap(),
            ""
        );
        assert_eq!(
            render_template_with_globals("{title}{rating:| - |}", &unrated, None, None).unwrap(),
            "Dune"
        );
        assert_eq!(
            render_template_with_globals("{pubdate}", &unrated, None, None).unwrap(),
            ""
        );
        assert_eq!(
            render_template_with_globals("{timestamp}", &unrated, None, None).unwrap(),
            ""
        );
        assert_eq!(
            render_template_with_globals("{date}", &unrated, None, None).unwrap(),
            ""
        );
        assert_eq!(
            render_template_with_globals("{last_modified}", &unrated, None, None).unwrap(),
            ""
        );
        assert_eq!(
            render_template_with_globals("{#read_at}", &unrated, None, None).unwrap(),
            ""
        );
        assert_eq!(
            render_template_with_globals("{#empty_date}", &unrated, None, None).unwrap(),
            ""
        );

        let populated = serde_json::json!({
            "title": "Dune",
            "rating": 3.5,
            "pubdate": "1965-08-01 00:00:00+00:00",
            "timestamp": {"__class__": "datetime.datetime", "__value__": "2024-05-01T12:00:00+00:00"},
            "last_modified": "2024-06-02 08:30:00+00:00",
            "user_metadata": {
                "#read_at": {
                    "datatype": "datetime",
                    "#value#": {"__class__": "datetime.datetime", "__value__": "2025-01-15T00:00:00+00:00"}
                }
            }
        });
        assert_eq!(
            render_template_with_globals("{rating}", &populated, None, None).unwrap(),
            "3.5"
        );
        assert_eq!(
            render_template_with_globals("{pubdate}", &populated, None, None).unwrap(),
            "1965-08-01 00:00:00+00:00"
        );
        assert_eq!(
            render_template_with_globals("{date}", &populated, None, None).unwrap(),
            "2024-05-01T12:00:00+00:00"
        );
        assert_eq!(
            render_template_with_globals("{last_modified}", &populated, None, None).unwrap(),
            "2024-06-02 08:30:00+00:00"
        );
        assert_eq!(
            render_template_with_globals("{#read_at}", &populated, None, None).unwrap(),
            "2025-01-15T00:00:00+00:00"
        );
    }

    #[test]
    fn timezone_shifted_undefined_dates_are_suppressed() {
        let shifted = serde_json::json!({
            "title": "Dune",
            "pubdate": "0100-12-31T18:00:00-06:00",
            "timestamp": "0101-01-01T00:00:00Z",
            "last_modified": {
                "__class__": "datetime.datetime",
                "__value__": "0100-12-31T18:00:00-06:00"
            },
            "user_metadata": {
                "#read_at": {
                    "datatype": "datetime",
                    "#value#": "0100-12-31T18:00:00-06:00"
                }
            }
        });
        assert_eq!(
            render_template_with_globals("{pubdate}", &shifted, None, None).unwrap(),
            ""
        );
        assert_eq!(
            render_template_with_globals("{timestamp}", &shifted, None, None).unwrap(),
            ""
        );
        assert_eq!(
            render_template_with_globals("{last_modified}", &shifted, None, None).unwrap(),
            ""
        );
        assert_eq!(
            render_template_with_globals("{#read_at}", &shifted, None, None).unwrap(),
            ""
        );

        assert_eq!(clean_pubdate(Some("0100-12-31T18:00:00-06:00")), None);
        assert_eq!(clean_pubdate(Some("0100-12-31 18:00")), None);
        assert_eq!(clean_pubdate(Some("0100-12-31T18:00")), None);
        assert_eq!(clean_pubdate(Some("0101-01-01T00:00:00Z")), None);
        assert_eq!(clean_pubdate(Some("0100-12-31")), None);
        assert_eq!(
            clean_pubdate(Some("1965-08-01T00:00:00-06:00")),
            Some("1965-08-01T06:00:00Z".into())
        );
        assert_eq!(
            clean_pubdate(Some("2024-05-01 18:30")),
            Some("2024-05-01T18:30:00Z".into())
        );
        assert_eq!(
            clean_pubdate(Some("2024-05-01T18:30")),
            Some("2024-05-01T18:30:00Z".into())
        );
    }

    #[test]
    fn load_raw_for_device_does_not_cross_fallback_between_kobo_and_kobotouch() {
        folder::run_in_isolated_config(
            "kobo_metadata::tests::load_raw_for_device_does_not_cross_fallback_between_kobo_and_kobotouch",
            "BINDERY_KOBO_NO_CROSS_FALLBACK_CHILD",
            |dir| {
                let touch_path = dir.join("device_drivers_KOBOTOUCH.py.json");
                let kobo_path = dir.join("device_drivers_KOBO.py.json");
                std::fs::write(
                    &touch_path,
                    serde_json::to_vec(&serde_json::json!({
                        "support_newer_firmware": true,
                        "update_core_metadata": true
                    }))
                    .unwrap(),
                )
                .unwrap();

                let legacy_raw = Settings::load_raw_for_device("KOBO").unwrap();
                assert!(
                    legacy_raw.is_null(),
                    "legacy KOBO must not inherit KOBOTOUCH settings: {legacy_raw}"
                );
                assert!(
                    crate::kobo_catalogue::check_database(180, &[4, 38, 0], &legacy_raw, true)
                        .is_err()
                );

                std::fs::remove_file(&touch_path).unwrap();
                std::fs::write(
                    &kobo_path,
                    serde_json::to_vec(&serde_json::json!({
                        "update_core_metadata": true
                    }))
                    .unwrap(),
                )
                .unwrap();
                let touch_raw = Settings::load_raw_for_device("KOBOTOUCH").unwrap();
                assert!(
                    touch_raw.is_null(),
                    "KOBOTOUCH must not inherit legacy KOBO settings: {touch_raw}"
                );
            },
        );
    }

    #[test]
    fn kepub_plugboard_follows_calibre_four_step_precedence_and_ignores_any_device_db() {
        folder::run_in_isolated_config(
            "kobo_metadata::tests::kepub_plugboard_follows_calibre_four_step_precedence_and_ignores_any_device_db",
            "BINDERY_KOBO_PLUGBOARD_ORDER_CHILD",
            |cfg_dir| {
                let dir = tempfile::tempdir().unwrap();
                let lib = dir.path().join("Lib");
                bindery_catalogue::create(&lib).unwrap();
                let src = dir.path().join("dune.epub");
                std::fs::write(&src, b"dummy").unwrap();
                let id = bindery_catalogue::add(
                    &lib,
                    &src,
                    &bindery_catalogue::Import {
                        title: "Dune".into(),
                        authors: vec!["Frank Herbert".into()],
                        ..Default::default()
                    },
                )
                .unwrap();
                let uuid: String = Connection::open(lib.join("metadata.db"))
                    .unwrap()
                    .query_row("SELECT uuid FROM books WHERE id=?", [id], |r| r.get(0))
                    .unwrap();
                std::fs::write(
                    cfg_dir.join("device_drivers_KOBOTOUCH.py.json"),
                    serde_json::to_vec(&serde_json::json!({
                        "update_device_metadata": true,
                        "update_core_metadata": true
                    }))
                    .unwrap(),
                )
                .unwrap();

                let dev = dir.path().join("Kobo");
                std::fs::create_dir_all(dev.join(".kobo")).unwrap();
                let kobo_db = Connection::open(dev.join(".kobo/KoboReader.sqlite")).unwrap();
                kobo_db
                    .execute_batch(
                        "CREATE TABLE dbversion (version INTEGER);
                         INSERT INTO dbversion VALUES (175);
                         CREATE TABLE content (ContentID TEXT, BookID TEXT, Title TEXT, Attribution TEXT);
                         INSERT INTO content VALUES
                             ('file:///mnt/onboard/Dune.kepub.epub', NULL, 'Old', 'Frank Herbert'),
                             ('file:///mnt/onboard/Dune.pdf', NULL, 'Old', 'Frank Herbert');",
                    )
                    .unwrap();
                drop(kobo_db);

                let books = vec![
                    DeviceBook {
                        title: "Dune".into(),
                        authors: vec!["Frank Herbert".into()],
                        path: "Dune.kepub.epub".into(),
                        uuid: Some(uuid.clone()),
                        application_id: Some(id),
                        kobo: None,
                        collections: vec![],
                    },
                    DeviceBook {
                        title: "Dune".into(),
                        authors: vec!["Frank Herbert".into()],
                        path: "Dune.pdf".into(),
                        uuid: Some(uuid),
                        application_id: Some(id),
                        kobo: None,
                        collections: vec![],
                    },
                ];
                let set_boards = |boards: Value| {
                    Connection::open(lib.join("metadata.db"))
                        .unwrap()
                        .execute(
                            "INSERT OR REPLACE INTO preferences(key, val) VALUES ('plugboards', ?)",
                            [boards.to_string()],
                        )
                        .unwrap();
                };
                let read_titles = || -> (String, String) {
                    let db = Connection::open(dev.join(".kobo/KoboReader.sqlite")).unwrap();
                    let kepub: String = db
                        .query_row(
                            "SELECT Title FROM content WHERE ContentID='file:///mnt/onboard/Dune.kepub.epub'",
                            [],
                            |r| r.get(0),
                        )
                        .unwrap();
                    let pdf: String = db
                        .query_row(
                            "SELECT Title FROM content WHERE ContentID='file:///mnt/onboard/Dune.pdf'",
                            [],
                            |r| r.get(0),
                        )
                        .unwrap();
                    (kepub, pdf)
                };

                // 1. Calibre's 4-step find_plugboard("kepub") hits ("any format", "any device")
                //    before falling back to "epub" or "device_db".
                set_boards(serde_json::json!({
                    "any format": {"any device": [["ANY: {title}", "title"]]},
                    "epub": {"KOBOTOUCH": [["EPUB: {title}", "title"]]},
                    "device_db": {"KOBOTOUCH": [["DB: {title}", "title"]]}
                }));
                assert_eq!(
                    sync_for_device(&dev, &lib, &books, "KOBOTOUCH", None)
                        .unwrap()
                        .updated,
                    2
                );
                assert_eq!(read_titles(), ("ANY: Dune".into(), "ANY: Dune".into()));

                // 2. Without a matching kepub or any-format rule, kepub falls back to 4-step epub,
                //    while pdf falls back to exact device_db[KOBOTOUCH].
                set_boards(serde_json::json!({
                    "epub": {"any device": [["EPUB_ANY: {title}", "title"]]},
                    "device_db": {"KOBOTOUCH": [["DB_EXACT: {title}", "title"]]}
                }));
                assert_eq!(
                    sync_for_device(&dev, &lib, &books, "KOBOTOUCH", None)
                        .unwrap()
                        .updated,
                    2
                );
                assert_eq!(
                    read_titles(),
                    ("EPUB_ANY: Dune".into(), "DB_EXACT: Dune".into())
                );

                // 3. device_db["any device"] (e.g. a Sony rule) must NEVER hijack Kobo.
                set_boards(serde_json::json!({
                    "device_db": {"any device": [["SONY_HIJACK: {title}", "title"]]}
                }));
                assert_eq!(
                    sync_for_device(&dev, &lib, &books, "KOBOTOUCH", None)
                        .unwrap()
                        .updated,
                    2
                );
                assert_eq!(read_titles(), ("Dune".into(), "Dune".into()));
            },
        );
    }

    #[test]
    fn mismatched_driveinfo_library_uuid_blocks_uuidless_application_id() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        bindery_catalogue::create(&lib).unwrap();
        let src = dir.path().join("dune.epub");
        std::fs::write(&src, b"dummy").unwrap();
        let id = bindery_catalogue::add(
            &lib,
            &src,
            &bindery_catalogue::Import {
                title: "Dune".into(),
                authors: vec!["Frank Herbert".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let dev = dir.path().join("Kobo");
        std::fs::create_dir_all(&dev).unwrap();
        std::fs::write(
            dev.join("driveinfo.calibre"),
            r#"{"last_library_uuid":"other-library-uuid"}"#,
        )
        .unwrap();
        let lib_db =
            folder::open_sqlite(&lib.join("metadata.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
        assert!(!allow_application_id(&dev, &lib_db));
        let renamed_other = DeviceBook {
            title: "Unrelated Old Title".into(),
            authors: vec!["Other".into()],
            path: "Other.epub".into(),
            uuid: None,
            application_id: Some(id),
            kobo: None,
            collections: vec![],
        };
        assert!(
            resolve_library_book(&lib_db, &lib, &renamed_other, false)
                .unwrap()
                .is_none()
        );
        assert!(
            resolve_library_book(&lib_db, &lib, &renamed_other, true)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn template_errors_do_not_abort_kobo_metadata_sync_and_corrupt_db_surfaces_guidance() {
        folder::run_in_isolated_config(
            "kobo_metadata::tests::template_errors_do_not_abort_kobo_metadata_sync_and_corrupt_db_surfaces_guidance",
            "BINDERY_KOBO_TEMPLATE_RESILIENCE_CHILD",
            |cfg_dir| {
                let dir = tempfile::tempdir().unwrap();
                let lib = dir.path().join("Lib");
                bindery_catalogue::create(&lib).unwrap();
                let src1 = dir.path().join("one.epub");
                let src2 = dir.path().join("two.epub");
                fs::write(&src1, b"one").unwrap();
                fs::write(&src2, b"two").unwrap();
                let id1 = bindery_catalogue::add(
                    &lib,
                    &src1,
                    &bindery_catalogue::Import {
                        title: "Dune".into(),
                        authors: vec!["Frank Herbert".into()],
                        fields: [
                            ("series".into(), "Dune Chronicles".into()),
                            ("series_index".into(), "1".into()),
                            ("publisher".into(), "Chilton".into()),
                        ]
                        .into(),
                        ..Default::default()
                    },
                )
                .unwrap();
                let id2 = bindery_catalogue::add(
                    &lib,
                    &src2,
                    &bindery_catalogue::Import {
                        title: "Dune Messiah".into(),
                        authors: vec!["Frank Herbert".into()],
                        fields: [
                            ("series".into(), "Dune Chronicles".into()),
                            ("series_index".into(), "2".into()),
                            ("publisher".into(), "Putnam".into()),
                        ]
                        .into(),
                        ..Default::default()
                    },
                )
                .unwrap();

                let lib_db = Connection::open(lib.join("metadata.db")).unwrap();
                let uuid1: String = lib_db
                    .query_row("SELECT uuid FROM books WHERE id=?", [id1], |r| r.get(0))
                    .unwrap();
                let uuid2: String = lib_db
                    .query_row("SELECT uuid FROM books WHERE id=?", [id2], |r| r.get(0))
                    .unwrap();
                drop(lib_db);

                fs::write(
                    cfg_dir.join("device_drivers_KOBOTOUCH.py.json"),
                    serde_json::to_vec(&serde_json::json!({
                        "update_device_metadata": true,
                        "update_core_metadata": true,
                        "update_series": true,
                        "use_series_index_template": true,
                        "series_index_template": "python: def evaluate(book, context): return '1'",
                        "update_subtitle": true,
                        "subtitle_template": "program: unknown_template_fn()",
                        "update_bookstats": true,
                        "bookstats_pagecount_template": "program: unknown_template_fn()",
                        "bookstats_wordcount_template": "50000"
                    }))
                    .unwrap(),
                )
                .unwrap();

                let dev = dir.path().join("Kobo");
                fs::create_dir_all(dev.join(".kobo")).unwrap();
                fs::write(
                    dev.join(".kobo/version"),
                    "N418123456,4.9.77,4.38.23038,h1,h2,00000000-0000-0000-0000-000000000389",
                )
                .unwrap();
                let db_path = dev.join(".kobo/KoboReader.sqlite");
                let conn = Connection::open(&db_path).unwrap();
                conn.execute_batch(
                    "CREATE TABLE dbversion (version INTEGER);
                     INSERT INTO dbversion VALUES (175);
                     CREATE TABLE content (
                         ContentID TEXT, BookID TEXT, Title TEXT, Attribution TEXT,
                         Publisher TEXT, Series TEXT, SeriesNumber TEXT, SeriesID TEXT,
                         SeriesNumberFloat REAL, Subtitle TEXT, StorePages INTEGER,
                         StoreWordCount INTEGER
                     );
                     INSERT INTO content VALUES
                         ('file:///mnt/onboard/Dune.epub', NULL, 'Old 1', 'Old', NULL, NULL, 'old', NULL, NULL, NULL, 123, NULL),
                         ('file:///mnt/onboard/Messiah.epub', NULL, 'Old 2', 'Old', NULL, NULL, 'old', NULL, NULL, NULL, 456, NULL);",
                )
                .unwrap();
                drop(conn);

                let books = vec![
                    DeviceBook {
                        title: "Dune".into(),
                        authors: vec!["Frank Herbert".into()],
                        path: "Dune.epub".into(),
                        uuid: Some(uuid1),
                        application_id: Some(id1),
                        kobo: None,
                        collections: vec![],
                    },
                    DeviceBook {
                        title: "Dune Messiah".into(),
                        authors: vec!["Frank Herbert".into()],
                        path: "Messiah.epub".into(),
                        uuid: Some(uuid2),
                        application_id: Some(id2),
                        kobo: None,
                        collections: vec![],
                    },
                ];

                let report = sync_for_device(&dev, &lib, &books, "KOBOTOUCH", None).unwrap();
                assert_eq!(report.matched, 2);
                assert_eq!(report.updated, 2);

                struct SyncedRow {
                    title: String,
                    publisher: String,
                    series: String,
                    series_number: Option<String>,
                    subtitle: Option<String>,
                    store_pages: Option<i64>,
                    store_word_count: Option<i64>,
                }
                let conn = Connection::open(&db_path).unwrap();
                for (cid, expected_title, expected_pub, expected_pages) in [
                    ("file:///mnt/onboard/Dune.epub", "Dune", "Chilton", 123i64),
                    (
                        "file:///mnt/onboard/Messiah.epub",
                        "Dune Messiah",
                        "Putnam",
                        456i64,
                    ),
                ] {
                    let row = conn
                        .query_row(
                            "SELECT Title, Publisher, Series, SeriesNumber, Subtitle, StorePages, StoreWordCount
                             FROM content WHERE ContentID = ?",
                            [cid],
                            |r| {
                                Ok(SyncedRow {
                                    title: r.get(0)?,
                                    publisher: r.get(1)?,
                                    series: r.get(2)?,
                                    series_number: r.get(3)?,
                                    subtitle: r.get(4)?,
                                    store_pages: r.get(5)?,
                                    store_word_count: r.get(6)?,
                                })
                            },
                        )
                        .unwrap();
                    assert_eq!(row.title, expected_title);
                    assert_eq!(row.publisher, expected_pub);
                    assert_eq!(row.series, "Dune Chronicles");
                    assert_eq!(
                        row.series_number, None,
                        "failed series_index_template must yield NULL"
                    );
                    assert_eq!(row.subtitle.as_deref(), Some("PLUGBOARD TEMPLATE ERROR"));
                    assert_eq!(
                        row.store_pages,
                        Some(expected_pages),
                        "failed bookstats template must skip corrupting numeric stat column"
                    );
                    assert_eq!(
                        row.store_word_count,
                        Some(50000),
                        "sibling valid bookstats template must still apply"
                    );
                }

                // Invalid UTF-8 in existing content column surfaces Kobo corruption guidance.
                conn.execute(
                    "UPDATE content SET Title = CAST(X'41e3' AS TEXT) WHERE ContentID = 'file:///mnt/onboard/Dune.epub'",
                    [],
                )
                .unwrap();
                drop(conn);
                let err = sync_for_device(&dev, &lib, &books, "KOBOTOUCH", None).unwrap_err();
                assert_eq!(err.kind(), io::ErrorKind::InvalidData);
                assert!(
                    err.to_string().contains("The Kobo database is corrupted"),
                    "{err}"
                );
                assert!(err.to_string().contains("sign back in"), "{err}");
            },
        );
    }

    #[test]
    fn settings_accepts_integer_booleans_and_sync_skips_empty_dbversion() {
        let settings = Settings::from_raw(serde_json::json!({
            "update_device_metadata": 1,
            "update_series": 0,
            "update_core_metadata": 1,
            "update_bookstats": 1,
            "force_series_id": 0
        }))
        .unwrap();
        assert!(settings.update_device_metadata);
        assert!(!settings.update_series);
        assert!(settings.update_core_metadata);
        assert!(settings.update_bookstats);
        assert!(!settings.force_series_id);

        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        bindery_catalogue::create(&lib).unwrap();
        let dev = dir.path().join("Kobo");
        fs::create_dir_all(dev.join(".kobo")).unwrap();
        let db = Connection::open(dev.join(".kobo/KoboReader.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE dbversion (version INTEGER);
             CREATE TABLE content (ContentID TEXT, BookID TEXT, Title TEXT);",
        )
        .unwrap();
        drop(db);
        let book = DeviceBook {
            title: "Dune".into(),
            authors: vec!["Frank Herbert".into()],
            path: "Dune.epub".into(),
            uuid: None,
            application_id: None,
            kobo: None,
            collections: vec![],
        };
        let report =
            sync_for_device(&dev, &lib, std::slice::from_ref(&book), "KOBOTOUCH", None).unwrap();
        assert_eq!(report, SyncReport::default());
    }
}
