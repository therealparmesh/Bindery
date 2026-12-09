//! Sync library metadata (series, subtitle, book stats, core metadata) into
//! a Kobo reader's `.kobo/KoboReader.sqlite` `content` table.
use crate::DeviceBook;
use crate::folder::{self, nullable_bool_false, nullable_bool_true, nullable_text};
use rusqlite::{Connection, OpenFlags, OptionalExtension, types::Value as Sql};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, io, path::Path};

#[derive(Clone, Debug, Serialize, Deserialize)]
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
    #[serde(deserialize_with = "nullable_text")]
    pub bookstats_pagecount_template: String,
    #[serde(deserialize_with = "nullable_text")]
    pub bookstats_wordcount_template: String,
    #[serde(deserialize_with = "nullable_text")]
    pub bookstats_timetoread_lower_template: String,
    #[serde(deserialize_with = "nullable_text")]
    pub bookstats_timetoread_upper_template: String,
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
            bookstats_pagecount_template: String::new(),
            bookstats_wordcount_template: String::new(),
            bookstats_timetoread_lower_template: String::new(),
            bookstats_timetoread_upper_template: String::new(),
        }
    }
}

impl Settings {
    pub fn load() -> io::Result<Self> {
        Self::load_for_device("KOBOTOUCH")
    }

    pub(crate) fn load_raw_for_device(device: &str) -> io::Result<Value> {
        let mut raw = folder::config_file(&format!("device_drivers_{device}.py.json"))?;
        if raw.is_null() && device != "KOBOTOUCH" {
            raw = folder::config_file("device_drivers_KOBOTOUCH.py.json")?;
        }
        if raw.is_null() && device != "KOBO" {
            raw = folder::config_file("device_drivers_KOBO.py.json")?;
        }
        Ok(raw)
    }

    pub(crate) fn load_for_device(device: &str) -> io::Result<Self> {
        let raw = Self::load_raw_for_device(device)?;
        if raw.is_null() {
            return Ok(Self::default());
        }
        serde_json::from_value(raw).map_err(io::Error::other)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncReport {
    pub matched: usize,
    pub updated: usize,
    pub skipped: usize,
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

fn template_field(metadata: &Value, key: &str) -> String {
    let key = key.to_lowercase();
    match key.as_str() {
        "authors" | "author" => formatted(&metadata["authors"], " & "),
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
                Some("datetime") => match meta["#value#"].as_str() {
                    Some(s) if !s.is_empty() && s != "None" && !s.starts_with("0101-01-01") => {
                        s.to_owned()
                    }
                    _ => String::new(),
                },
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

pub(crate) fn render_template(
    template: &str,
    metadata: &Value,
    stored: Option<&bindery_catalogue::template::Stored>,
) -> io::Result<String> {
    let trimmed = template.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let lookup = |name: &str| Ok(template_field(metadata, name));
    bindery_catalogue::template::Context {
        metadata,
        field: &lookup,
        stored,
    }
    .render(trimmed)
    .map_err(io::Error::other)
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

pub(crate) fn resolve_library_book(
    lib_db: &Connection,
    library: &Path,
    book: &DeviceBook,
) -> io::Result<Option<(i64, Value)>> {
    let mut id = None;
    let book_uuid = book
        .uuid
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(uuid) = book_uuid {
        id = lib_db
            .query_row("SELECT id FROM books WHERE uuid = ?", [uuid], |r| {
                r.get::<_, i64>(0)
            })
            .optional()
            .map_err(io::Error::other)?;
        // A book carrying a UUID that is absent from this library must not collide
        // with another library's book sharing the same integer id or title.
        if id.is_none() {
            return Ok(None);
        }
    }
    if id.is_none()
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
            Some(folder::Storage::Main) => {
                candidates.push(format!("file:///mnt/onboard/{rel}"));
                candidates.push(format!("/mnt/onboard/{rel}"));
            }
            Some(folder::Storage::CardA | folder::Storage::CardB) => {
                candidates.push(format!("file:///mnt/sd/{rel}"));
                candidates.push(format!("/mnt/sd/{rel}"));
            }
            None => {
                candidates.push(format!("file:///mnt/onboard/{rel}"));
                candidates.push(format!("file:///mnt/sd/{rel}"));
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

fn parse_stat_int(rendered: &str) -> Option<i64> {
    let s = rendered.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(n) = s.parse::<i64>() {
        return Some(n);
    }
    s.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .map(|v| v.round() as i64)
}

fn clean_pubdate(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("none") || s.starts_with("0101-01-01") {
        return None;
    }
    let iso = s.replace(' ', "T");
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(&iso) {
        return Some(
            dt.with_timezone(&chrono::Utc)
                .format("%Y-%m-%dT%H:%M:%SZ")
                .to_string(),
        );
    }
    if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(&iso, "%Y-%m-%dT%H:%M:%S%.f") {
        return Some(naive.and_utc().format("%Y-%m-%dT%H:%M:%SZ").to_string());
    }
    if let Ok(date) = chrono::NaiveDate::parse_from_str(&iso, "%Y-%m-%d") {
        return Some(format!("{date}T00:00:00Z"));
    }
    Some(iso)
}

const ISO639_2_TO_1: &[(&str, &str)] = &[
    ("aar", "aa"),
    ("abk", "ab"),
    ("afr", "af"),
    ("aka", "ak"),
    ("amh", "am"),
    ("ara", "ar"),
    ("arg", "an"),
    ("asm", "as"),
    ("ava", "av"),
    ("ave", "ae"),
    ("aym", "ay"),
    ("aze", "az"),
    ("bak", "ba"),
    ("bam", "bm"),
    ("bel", "be"),
    ("ben", "bn"),
    ("bis", "bi"),
    ("bod", "bo"),
    ("bos", "bs"),
    ("bre", "br"),
    ("bul", "bg"),
    ("cat", "ca"),
    ("ces", "cs"),
    ("cha", "ch"),
    ("che", "ce"),
    ("chu", "cu"),
    ("chv", "cv"),
    ("cor", "kw"),
    ("cos", "co"),
    ("cre", "cr"),
    ("cym", "cy"),
    ("dan", "da"),
    ("deu", "de"),
    ("div", "dv"),
    ("dzo", "dz"),
    ("ell", "el"),
    ("eng", "en"),
    ("epo", "eo"),
    ("est", "et"),
    ("eus", "eu"),
    ("ewe", "ee"),
    ("fao", "fo"),
    ("fas", "fa"),
    ("fij", "fj"),
    ("fin", "fi"),
    ("fra", "fr"),
    ("fry", "fy"),
    ("ful", "ff"),
    ("gla", "gd"),
    ("gle", "ga"),
    ("glg", "gl"),
    ("glv", "gv"),
    ("grn", "gn"),
    ("guj", "gu"),
    ("hat", "ht"),
    ("hau", "ha"),
    ("hbs", "sh"),
    ("heb", "he"),
    ("her", "hz"),
    ("hin", "hi"),
    ("hmo", "ho"),
    ("hrv", "hr"),
    ("hun", "hu"),
    ("hye", "hy"),
    ("ibo", "ig"),
    ("ido", "io"),
    ("iii", "ii"),
    ("iku", "iu"),
    ("ile", "ie"),
    ("ina", "ia"),
    ("ind", "id"),
    ("ipk", "ik"),
    ("isl", "is"),
    ("ita", "it"),
    ("jav", "jv"),
    ("jpn", "ja"),
    ("kal", "kl"),
    ("kan", "kn"),
    ("kas", "ks"),
    ("kat", "ka"),
    ("kau", "kr"),
    ("kaz", "kk"),
    ("khm", "km"),
    ("kik", "ki"),
    ("kin", "rw"),
    ("kir", "ky"),
    ("kom", "kv"),
    ("kon", "kg"),
    ("kor", "ko"),
    ("kua", "kj"),
    ("kur", "ku"),
    ("lao", "lo"),
    ("lat", "la"),
    ("lav", "lv"),
    ("lim", "li"),
    ("lin", "ln"),
    ("lit", "lt"),
    ("ltz", "lb"),
    ("lub", "lu"),
    ("lug", "lg"),
    ("mah", "mh"),
    ("mal", "ml"),
    ("mar", "mr"),
    ("mkd", "mk"),
    ("mlg", "mg"),
    ("mlt", "mt"),
    ("mon", "mn"),
    ("mri", "mi"),
    ("msa", "ms"),
    ("mya", "my"),
    ("nau", "na"),
    ("nav", "nv"),
    ("nbl", "nr"),
    ("nde", "nd"),
    ("ndo", "ng"),
    ("nep", "ne"),
    ("nld", "nl"),
    ("nno", "nn"),
    ("nob", "nb"),
    ("nor", "no"),
    ("nya", "ny"),
    ("oci", "oc"),
    ("oji", "oj"),
    ("ori", "or"),
    ("orm", "om"),
    ("oss", "os"),
    ("pan", "pa"),
    ("pli", "pi"),
    ("pol", "pl"),
    ("por", "pt"),
    ("pus", "ps"),
    ("que", "qu"),
    ("roh", "rm"),
    ("ron", "ro"),
    ("run", "rn"),
    ("rus", "ru"),
    ("sag", "sg"),
    ("san", "sa"),
    ("sin", "si"),
    ("slk", "sk"),
    ("slv", "sl"),
    ("sme", "se"),
    ("smo", "sm"),
    ("sna", "sn"),
    ("snd", "sd"),
    ("som", "so"),
    ("sot", "st"),
    ("spa", "es"),
    ("sqi", "sq"),
    ("srd", "sc"),
    ("srp", "sr"),
    ("ssw", "ss"),
    ("sun", "su"),
    ("swa", "sw"),
    ("swe", "sv"),
    ("tah", "ty"),
    ("tam", "ta"),
    ("tat", "tt"),
    ("tel", "te"),
    ("tgk", "tg"),
    ("tgl", "tl"),
    ("tha", "th"),
    ("tir", "ti"),
    ("ton", "to"),
    ("tsn", "tn"),
    ("tso", "ts"),
    ("tuk", "tk"),
    ("tur", "tr"),
    ("twi", "tw"),
    ("uig", "ug"),
    ("ukr", "uk"),
    ("urd", "ur"),
    ("uzb", "uz"),
    ("ven", "ve"),
    ("vie", "vi"),
    ("vol", "vo"),
    ("wln", "wa"),
    ("wol", "wo"),
    ("xho", "xh"),
    ("yid", "yi"),
    ("yor", "yo"),
    ("zha", "za"),
    ("zho", "zh"),
    ("zul", "zu"),
];

fn kobo_language_code(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(canon) = bindery_formats::languages::canonical(trimmed) {
        if let Ok(idx) = ISO639_2_TO_1.binary_search_by_key(&canon, |(k, _)| *k) {
            return ISO639_2_TO_1[idx].1.to_owned();
        }
        return canon.to_owned();
    }
    trimmed.to_owned()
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
pub fn sync(root: &Path, library: &Path, books: &[DeviceBook]) -> io::Result<SyncReport> {
    sync_for_device(root, library, books, "KOBOTOUCH")
}

pub fn sync_for_device(
    root: &Path,
    library: &Path,
    books: &[DeviceBook],
    device: &str,
) -> io::Result<SyncReport> {
    sync_for_device_storage(root, library, books, device, None)
}

pub(crate) fn sync_for_device_storage(
    root: &Path,
    library: &Path,
    books: &[DeviceBook],
    device: &str,
    storage: Option<folder::Storage>,
) -> io::Result<SyncReport> {
    let root = root.canonicalize()?;
    let db_path = root.join(".kobo/KoboReader.sqlite");
    match std::fs::symlink_metadata(&db_path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(io::Error::other(
                "Refusing to follow symlink for KoboReader.sqlite",
            ));
        }
        Ok(meta) if !meta.file_type().is_file() => return Ok(SyncReport::default()),
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(SyncReport::default()),
        Err(e) => return Err(e),
    }
    let db_path = folder::verify_no_symlinks_within(&root, &db_path)?;
    let raw_prefs = Settings::load_raw_for_device(device)?;
    let settings = if raw_prefs.is_null() {
        Settings::default()
    } else {
        serde_json::from_value(raw_prefs.clone()).map_err(io::Error::other)?
    };
    if !settings.update_device_metadata {
        return Ok(SyncReport::default());
    }
    if books.is_empty() {
        return Ok(SyncReport::default());
    }
    let mut kobo_db = folder::open_sqlite(&db_path, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(io::Error::other)?;
    let ver: i64 = kobo_db
        .query_row("SELECT version FROM dbversion LIMIT 1", [], |r| r.get(0))
        .unwrap_or(0);
    let legacy = device == "KOBO";
    let max = if legacy { 170 } else { 222 };
    let allow_newer = crate::kobo_shelves::allows_newer_firmware(&raw_prefs, legacy);
    if ver < 53 || (!allow_newer && ver > max) {
        return Ok(SyncReport::default());
    }
    let lib_db = folder::open_sqlite(
        &library.join("metadata.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(io::Error::other)?;
    let stored = bindery_catalogue::template::Stored::read(&lib_db).map_err(io::Error::other)?;
    let plugboards = bindery_catalogue::plugboard::read(&lib_db).map_err(io::Error::other)?;
    let cols = content_columns(&kobo_db).map_err(io::Error::other)?;
    if !cols.contains_key("contentid") || !cols.contains_key("bookid") {
        return Ok(SyncReport::default());
    }
    let col = |name: &str| cols.get(&name.to_ascii_lowercase()).cloned();

    let mut report = SyncReport::default();
    let mut pending_writes: Vec<(String, Vec<(String, Sql)>)> = Vec::new();

    for book in books {
        let Some((_, raw_meta)) = resolve_library_book(&lib_db, library, book)? else {
            report.skipped += 1;
            continue;
        };
        let Some(content_id) =
            find_content_id(&kobo_db, book, storage).map_err(io::Error::other)?
        else {
            report.skipped += 1;
            continue;
        };
        report.matched += 1;

        let is_purchased_kepub =
            !content_id.starts_with("file:///mnt/") && !content_id.starts_with("/mnt/");
        let protected_store = book.kobo.as_ref().is_some_and(|k| !k.allows_shelves)
            || (is_purchased_kepub && !settings.update_purchased_kepubs);
        if protected_store {
            continue;
        }

        let meta = bindery_catalogue::plugboard::apply_with_stored(
            &raw_meta,
            &plugboards,
            "device_db",
            device,
            Some(&stored),
        )
        .map_err(io::Error::other)?
        .into_owned();
        let mut updates: Vec<(String, Sql)> = Vec::new();

        // 1. Series metadata
        if settings.update_series
            && let Some(series_col) = col("Series")
        {
            let series = meta["series"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let series_index = meta["series_index"].as_f64();
            let current_series: Option<String> = kobo_db
                .query_row(
                    &format!(
                        "SELECT \"{series_col}\" FROM content WHERE ContentID = ? AND BookID IS NULL"
                    ),
                    [&content_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(io::Error::other)?
                .flatten();

            let series_changed = current_series.as_deref() != series;
            let series_number = if series.is_some() {
                if settings.use_series_index_template
                    && !settings.series_index_template.trim().is_empty()
                {
                    let rendered =
                        render_template(&settings.series_index_template, &meta, Some(&stored))?;
                    let trimmed = rendered.trim();
                    if trimmed.is_empty() {
                        None
                    } else {
                        Some(trimmed.to_owned())
                    }
                } else {
                    series_index
                        .map(format_series_index)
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
            if let Some(id_col) = col("SeriesID") {
                let current_id: Option<String> = kobo_db
                    .query_row(
                        &format!(
                            "SELECT \"{id_col}\" FROM content WHERE ContentID = ? AND BookID IS NULL"
                        ),
                        [&content_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(io::Error::other)?
                    .flatten();
                let need_id = settings.force_series_id
                    || series_changed
                    || (series.is_some() && current_id.as_deref().is_none_or(str::is_empty));
                if need_id {
                    updates.push((
                        id_col,
                        series.map_or(Sql::Null, |s| Sql::Text(s.to_owned())),
                    ));
                }
            }
            if let Some(float_col) = col("SeriesNumberFloat") {
                let float_val = if series.is_some() {
                    series_number
                        .as_deref()
                        .and_then(|s| s.parse::<f64>().ok())
                        .or(series_index)
                        .filter(|v| v.is_finite())
                } else {
                    None
                };
                updates.push((float_col, float_val.map_or(Sql::Null, Sql::Real)));
            }
        }

        // 2. Subtitle
        if settings.update_subtitle
            && let Some(sub_col) = col("Subtitle")
        {
            let rendered = render_template(&settings.subtitle_template, &meta, Some(&stored))?;
            let trimmed = rendered.trim();
            updates.push((
                sub_col,
                if trimmed.is_empty() {
                    Sql::Null
                } else {
                    Sql::Text(trimmed.to_owned())
                },
            ));
        }

        // 3. Book stats
        if settings.update_bookstats {
            for (name, template) in [
                ("StorePages", &settings.bookstats_pagecount_template),
                ("StoreWordCount", &settings.bookstats_wordcount_template),
                (
                    "StoreTimeToReadLowerEstimate",
                    &settings.bookstats_timetoread_lower_template,
                ),
                (
                    "StoreTimeToReadUpperEstimate",
                    &settings.bookstats_timetoread_upper_template,
                ),
            ] {
                if !template.trim().is_empty()
                    && let Some(stat_col) = col(name)
                {
                    let rendered = render_template(template, &meta, Some(&stored))?;
                    if let Some(val) = parse_stat_int(&rendered) {
                        updates.push((stat_col, Sql::Integer(val)));
                    }
                }
            }
        }

        // 4. Core metadata
        if settings.update_core_metadata {
            if let Some(title_col) = col("Title")
                && let Some(title) = meta["title"].as_str().filter(|s| !s.is_empty())
            {
                updates.push((title_col, Sql::Text(title.to_owned())));
            }
            if let Some(attr_col) = col("Attribution") {
                let authors = formatted(&meta["authors"], " & ");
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
            if let Some(date_col) = col("DateCreated")
                && let Some(pubdate) = clean_pubdate(meta["pubdate"].as_str())
            {
                updates.push((date_col, Sql::Text(pubdate)));
            }
            if let Some(desc_col) = col("Description") {
                let desc = meta["comments"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                updates.push((
                    desc_col,
                    desc.map_or(Sql::Null, |s| Sql::Text(s.to_owned())),
                ));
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
                    .map(kobo_language_code);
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
            .map_err(io::Error::other)?;
        let changed_updates: Vec<(String, Sql)> = if let Some(existing) = existing {
            updates
                .into_iter()
                .zip(existing)
                .filter_map(|((c, desired), current)| {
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
        .map_err(io::Error::other)?;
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
            .map_err(io::Error::other)?;
        if changed > 0 {
            report.updated += 1;
        }
    }

    tx.commit().map_err(io::Error::other)?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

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
        let report = sync_for_device(&dev, &lib, std::slice::from_ref(&book), "KOBOTOUCH").unwrap();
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
                sync_for_device(&link_dev, &lib, std::slice::from_ref(&book), "KOBOTOUCH").is_err()
            );
            assert!(
                crate::kobo_shelves::sync_all_for_device(&link_dev, 0, &lib, &[book], "KOBOTOUCH")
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
}
