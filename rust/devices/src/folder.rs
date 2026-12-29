use crate::{DeviceBook, EXTENSIONS, transfer_formats};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File},
    io::{self, Seek, Write},
    path::{Component, Path, PathBuf},
};
use tempfile::NamedTempFile;
use unicode_normalization::UnicodeNormalization;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct FileId {
    #[cfg(unix)]
    id: (u64, u64),
    #[cfg(not(unix))]
    path: PathBuf,
}

fn file_id(path: &Path) -> Option<FileId> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(FileId {
            id: (meta.dev(), meta.ino()),
        })
    }
    #[cfg(not(unix))]
    {
        Some(FileId {
            path: path.canonicalize().ok()?,
        })
    }
}

fn alias_key(root: &Path, rel: &str) -> Option<(FileId, String)> {
    let rel = crate::normalize_lpath(rel);
    let path = Path::new(&rel);
    if !path.components().all(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    let real = verify_no_symlinks_within(root, &root.join(path)).ok()?;
    let fid = file_id(&real)?;
    Some((fid, rel.nfc().collect::<String>().to_lowercase()))
}

pub(crate) use bindery_shared::py_config::strip_utf8_bom;

#[derive(Deserialize)]
#[serde(untagged)]
enum BoolOrInt {
    Bool(bool),
    Int(i64),
}

fn nullable_bool<'de, D: serde::Deserializer<'de>>(d: D, default: bool) -> Result<bool, D::Error> {
    match Option::<BoolOrInt>::deserialize(d)? {
        None => Ok(default),
        Some(BoolOrInt::Bool(b)) => Ok(b),
        Some(BoolOrInt::Int(0)) => Ok(false),
        Some(BoolOrInt::Int(1)) => Ok(true),
        Some(BoolOrInt::Int(n)) => Err(serde::de::Error::custom(format!(
            "expected boolean or 0/1 integer, got {n}"
        ))),
    }
}

pub(crate) fn nullable_text<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
}

pub(crate) fn nullable_bool_true<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    nullable_bool(d, true)
}

pub(crate) fn nullable_bool_false<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<bool, D::Error> {
    nullable_bool(d, false)
}

fn format_sqlite_timestamp(v: Option<String>) -> String {
    let Some(s) = v.filter(|s| !bindery_catalogue::is_undefined_datetime(s)) else {
        return "None".into();
    };
    let iso = s.trim().replace(' ', "T");
    if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(&iso, "%Y-%m-%dT%H:%M:%S%.f") {
        return naive
            .and_utc()
            .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, false);
    }
    iso
}

/// Unwrap a plain string or Calibre JSONCodec `datetime.datetime` object.
pub(crate) fn device_timestamp_str(value: &Value) -> Option<&str> {
    match value {
        Value::String(s) => Some(s.as_str()),
        Value::Object(map)
            if map.get("__class__").and_then(Value::as_str) == Some("datetime.datetime") =>
        {
            map.get("__value__").and_then(Value::as_str)
        }
        _ => None,
    }
}

/// Parse a Calibre/ISO device timestamp into UTC, returning `None` for undefined sentinels.
pub(crate) fn parse_device_timestamp(raw: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    let s = raw.trim();
    if bindery_catalogue::is_undefined_datetime(s) {
        return None;
    }
    let iso = s.replace(' ', "T");
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(&iso) {
        return Some(dt.with_timezone(&chrono::Utc));
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S%.f%z", "%Y-%m-%dT%H:%M:%S%z"] {
        if let Ok(dt) = chrono::DateTime::parse_from_str(&iso, fmt) {
            return Some(dt.with_timezone(&chrono::Utc));
        }
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
    ] {
        if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(&iso, fmt) {
            return Some(naive.and_utc());
        }
    }
    None
}

/// Project library metadata from `bindery_catalogue::metadata` + custom `device_fields`
/// onto a device metadata record, normalizing empty strings, ratings, and timestamps.
pub(crate) fn apply_library_metadata(
    target: &mut Value,
    fields: &Value,
    library: &Path,
    id: i64,
) -> io::Result<()> {
    for key in [
        "title",
        "title_sort",
        "authors",
        "author_sort",
        "tags",
        "languages",
        "identifiers",
        "uuid",
    ] {
        target[key] = fields[key].clone();
    }
    for key in ["series", "publisher", "comments"] {
        target[key] = match fields[key].as_str() {
            Some(s) if !s.trim().is_empty() => Value::String(s.to_owned()),
            _ => Value::Null,
        };
    }
    target["series_index"] = if target["series"].is_null() {
        Value::Null
    } else {
        fields["series_index"].clone()
    };
    for key in ["pubdate", "last_modified", "timestamp"] {
        target[key] = Value::String(format_sqlite_timestamp(
            fields[key].as_str().map(str::to_owned),
        ));
    }
    target["rating"] = fields["rating"]
        .as_f64()
        .filter(|r| r.is_finite() && *r > 0.0)
        .map_or(Value::Null, |r| json!(r * 2.0));
    target["user_metadata"] = Value::Object(
        bindery_catalogue::custom::device_fields(library, Some(id)).map_err(io::Error::other)?,
    );
    Ok(())
}

/// Acquire an exclusive lock for a mounted device root outside the device volume,
/// avoiding leaving `.bindery-device.lock` files on the mounted e-reader.
pub(crate) fn device_lock(root: &Path) -> io::Result<File> {
    bindery_catalogue::preferences::acquire_path_lock("device", root)
}

fn read_authors_and_sort_map(
    db: &Connection,
    id: i64,
) -> io::Result<(Vec<String>, BTreeMap<String, String>)> {
    let mut stmt = db
        .prepare(
            "SELECT a.name, a.sort FROM authors a JOIN books_authors_link l ON a.id=l.author WHERE l.book=? ORDER BY l.id",
        )
        .map_err(db_error)?;
    let rows = stmt
        .query_map([id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })
        .map_err(db_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_error)?;
    let mut authors = Vec::with_capacity(rows.len());
    let mut sort_map = BTreeMap::new();
    for (raw_name, raw_sort) in rows {
        let name = raw_name.replace('|', ",");
        let sort = raw_sort
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| name.clone());
        sort_map.insert(name.clone(), sort);
        authors.push(name);
    }
    Ok((authors, sort_map))
}

fn read_book_pages(db: &Connection, id: i64) -> io::Result<Value> {
    if !crate::device_db::table_exists(db, "books_pages_link").map_err(db_error)? {
        return Ok(Value::Null);
    }
    let pages = db
        .query_row(
            "SELECT pages FROM books_pages_link WHERE book=? AND pages > 0",
            [id],
            |r| r.get::<_, i64>(0),
        )
        .optional()
        .map_err(db_error)?;
    Ok(pages.map_or(Value::Null, |p| json!(p)))
}

fn read_library_book_metadata(db: &Connection, id: i64) -> io::Result<Option<(String, Value)>> {
    let Some((directory, mut m)) = db
        .query_row(
            "SELECT path,title,uuid,author_sort,sort,timestamp,pubdate,last_modified,series_index FROM books WHERE id=?",
            [id],
            |r| {
                let get = |i| r.get::<_, Option<String>>(i);
                let author_sort = get(3)?
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Unknown".into());
                Ok((
                    r.get::<_, String>(0)?,
                    json!({
                        "title": get(1)?,
                        "uuid": get(2)?,
                        "author_sort": author_sort,
                        "author_sort_map": {},
                        "title_sort": get(4)?,
                        "timestamp": format_sqlite_timestamp(get(5)?),
                        "pubdate": format_sqlite_timestamp(get(6)?),
                        "last_modified": format_sqlite_timestamp(get(7)?),
                        "series_index": r.get::<_, Option<f64>>(8)?,
                        "application_id": id,
                        "pages": null,
                        "device_collections": [],
                    }),
                ))
            },
        )
        .optional()
        .map_err(db_error)?
    else {
        return Ok(None);
    };
    let query = |sql: &str| -> io::Result<Vec<String>> {
        let mut stmt = db.prepare(sql).map_err(db_error)?;
        stmt.query_map([id], |r| r.get(0))
            .map_err(db_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_error)
    };
    let (authors, author_sort_map) = read_authors_and_sort_map(db, id)?;
    m["authors"] = json!(authors);
    m["author_sort_map"] = json!(author_sort_map);
    m["pages"] = read_book_pages(db, id)?;
    m["rating"] = db
        .query_row(
            "SELECT max(r.rating) FROM ratings r JOIN books_ratings_link l ON l.rating=r.id WHERE l.book=?",
            [id],
            |row| row.get::<_, Option<f64>>(0),
        )
        .map_err(db_error)?
        .filter(|v| v.is_finite() && *v > 0.0)
        .map_or(Value::Null, |v| json!(v));
    m["tags"] = json!(query(
        "SELECT t.name FROM tags t JOIN books_tags_link l ON t.id=l.tag WHERE l.book=? ORDER BY t.name"
    )?);
    m["languages"] = json!(query(
        "SELECT a.lang_code FROM languages a JOIN books_languages_link l ON a.id=l.lang_code WHERE l.book=? ORDER BY l.item_order"
    )?);
    m["series"] = json!(
        query(
            "SELECT s.name FROM series s JOIN books_series_link l ON s.id=l.series WHERE l.book=?"
        )?
        .first()
    );
    if m["series"].is_null() {
        m["series_index"] = Value::Null;
    }
    m["publisher"] = json!(
        query("SELECT p.name FROM publishers p JOIN books_publishers_link l ON p.id=l.publisher WHERE l.book=?")?
            .first()
    );
    m["comments"] = json!(query("SELECT text FROM comments WHERE book=?")?.first());
    let mut identifiers = db
        .prepare("SELECT type,val FROM identifiers WHERE book=?")
        .map_err(db_error)?;
    m["identifiers"] = json!(
        identifiers
            .query_map([id], |r| Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?
            )))
            .map_err(db_error)?
            .collect::<Result<BTreeMap<_, _>, _>>()
            .map_err(db_error)?
    );
    Ok(Some((directory, m)))
}

fn db_error(e: rusqlite::Error) -> io::Error {
    io::Error::other(e)
}

/// Open a SQLite database with a 10-second busy timeout so transient reader or
/// desktop locks retry cleanly instead of failing immediately with `SQLITE_BUSY`.
pub(crate) fn open_sqlite(path: &Path, flags: OpenFlags) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(path, flags)?;
    conn.busy_timeout(std::time::Duration::from_secs(10))?;
    Ok(conn)
}

pub fn library_uuid(root: &Path) -> io::Result<String> {
    let db = open_sqlite(&root.join("metadata.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(db_error)?;
    db.query_row("SELECT uuid FROM library_id LIMIT 1", [], |r| r.get(0))
        .map_err(db_error)
}

#[derive(Clone, Debug)]
pub struct TransferBook {
    pub file: PathBuf,
    pub metadata: Value,
    pub format: String,
    pub plugboards: Value,
    pub stored: bindery_catalogue::template::Stored,
    pub template_fields: serde_json::Map<String, Value>,
}

pub(crate) struct PreparedBook {
    pub path: PathBuf,
    pub metadata: Value,
    _temporary: Option<tempfile::TempDir>,
}
/// Apply a device plugboard to 0–10 device-scale metadata while presenting
/// `rating` on the 0–5 star scale expected by templates, then restore or
/// rescale `rating` back onto the 0–10 device scale.
pub(crate) fn apply_device_plugboard(
    source: &Value,
    boards: &Value,
    format: &str,
    device: &str,
    stored: Option<&bindery_catalogue::template::Stored>,
) -> io::Result<Value> {
    let original_rating = source
        .get("rating")
        .filter(|v| v.as_f64().is_some_and(f64::is_finite))
        .cloned();
    let adjusted = original_rating.as_ref().map(|r| {
        let mut copy = source.clone();
        copy["rating"] = json!(r.as_f64().unwrap() / 2.0);
        copy
    });
    let input = adjusted.as_ref().unwrap_or(source);
    let mut output =
        bindery_catalogue::plugboard::apply_with_stored(input, boards, format, device, stored)
            .map_err(io::Error::other)?
            .into_owned();
    if output.get("rating") == input.get("rating") {
        if let Some(rating) = original_rating {
            output["rating"] = rating;
        }
    } else if let Some(r) = output
        .get("rating")
        .and_then(Value::as_f64)
        .filter(|r| r.is_finite())
    {
        output["rating"] = json!((r * 2.0).clamp(0.0, 10.0));
    }
    Ok(output)
}

struct LibraryBookBase {
    directory: String,
    metadata: Value,
    plugboards: Value,
    stored: bindery_catalogue::template::Stored,
    template_fields: serde_json::Map<String, Value>,
}

impl TransferBook {
    pub(crate) fn template_metadata(&self) -> std::borrow::Cow<'_, Value> {
        if self.template_fields.is_empty() {
            return std::borrow::Cow::Borrowed(&self.metadata);
        }
        let mut data = self.metadata.clone();
        data["user_metadata"] = Value::Object(self.template_fields.clone());
        std::borrow::Cow::Owned(data)
    }
    /// Compute plugboard-transformed metadata for a given device & format.
    fn plugboarded(&self, device: &str, format: &str) -> io::Result<Value> {
        let source = self.template_metadata();
        apply_device_plugboard(
            &source,
            &self.plugboards,
            format,
            device,
            Some(&self.stored),
        )
    }
    /// DeviceManager writes the library's current metadata into a disposable
    /// book before invoking any transport. The library format itself stays intact.
    pub(crate) fn prepared_for(&self, device: &str) -> io::Result<PreparedBook> {
        let cover_path = self.file.with_file_name("cover.jpg");
        self.prepared_for_format_with_cover(device, &self.format, &cover_path)
    }
    fn prepared_for_format_with_cover(
        &self,
        device: &str,
        format: &str,
        cover_path: &Path,
    ) -> io::Result<PreparedBook> {
        let metadata = self.plugboarded(device, format)?;
        let original = |metadata: Value| PreparedBook {
            path: self.file.clone(),
            metadata,
            _temporary: None,
        };
        // POBI uses the same container as MOBI but stock registers no device
        // metadata writer for that extension.
        if self.format == "pobi"
            || !bindery_formats::WRITABLE_METADATA.contains(&self.format.as_str())
        {
            return Ok(original(metadata));
        }
        let Ok(dir) = tempfile::tempdir() else {
            return Ok(original(metadata));
        };
        let path = dir.path().join(format!("book.{}", self.format));
        if fs::copy(&self.file, &path).is_err() {
            return Ok(original(metadata));
        }
        let mut fields = BTreeMap::new();
        for key in [
            "title",
            "uuid",
            "publisher",
            "comments",
            "pubdate",
            "series",
            "series_index",
            "title_sort",
            "author_sort",
            "rating",
        ] {
            if let Some(v) = metadata.get(key) {
                let raw = if v.is_null() {
                    String::new()
                } else {
                    v.as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| v.to_string())
                };
                let val = if key == "pubdate" && bindery_catalogue::is_undefined_datetime(&raw) {
                    String::new()
                } else {
                    raw
                };
                fields.insert(key.into(), val);
            }
        }
        for (key, delimiter) in [("authors", " & "), ("tags", ","), ("languages", ",")] {
            if let Some(v) = metadata[key].as_array() {
                let items = v.iter().filter_map(Value::as_str);
                let joined = if key == "authors" {
                    bindery_formats::join_authors(items)
                } else {
                    items.collect::<Vec<_>>().join(delimiter)
                };
                fields.insert(key.into(), joined);
            }
        }
        if let Some(ids) = metadata["identifiers"].as_object() {
            let clean: BTreeMap<&str, &str> = ids
                .iter()
                .filter_map(|(k, v)| Some((k.as_str(), v.as_str()?)))
                .collect();
            if let Ok(encoded) = serde_json::to_string(&clean) {
                fields.insert("identifiers".into(), encoded);
            }
        }
        if let Some(user_meta) = metadata["user_metadata"].as_object()
            && !user_meta.is_empty()
            && let Ok(encoded) = serde_json::to_string(user_meta)
        {
            fields.insert("user_metadata".into(), encoded);
        }
        // calibre writes a separate metadata copy when a format plugboard
        // applies. Only the untransformed PRS-505 copy gets the compatibility text.
        if device == "PRS505" && !has_any_plugboard(&self.plugboards, format, device) {
            fields.insert(
                "comments".into(),
                "Comments have been removed as the SONY reader chokes on them".into(),
            );
        }
        // Stock DOCX writes document properties only. For other formats the
        // absence of library artwork leaves the artwork in the ebook intact.
        let cover = if cover_path
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_file())
        {
            fs::read(cover_path).ok()
        } else {
            None
        };
        // A device send is best effort: when a writer rejects an encrypted,
        // signed, malformed or unsupported book, transfer the original bytes.
        // The candidate copy is private and is discarded even if a writer
        // partially changes it before returning an error.
        let target = bindery_formats::MetadataTarget::Device;
        let written = if let Some(cover) = cover.as_deref() {
            bindery_formats::edit_library_metadata(&path, fields.clone(), Some(Some(cover)), target)
                .or_else(|_| {
                    // A bad cover need not prevent writing valid book properties.
                    fs::copy(&self.file, &path).map_err(|e| e.to_string())?;
                    bindery_formats::edit_library_metadata(&path, fields, None, target)
                })
        } else {
            bindery_formats::edit_library_metadata(&path, fields, None, target)
        };
        if written.is_err() {
            return Ok(original(metadata));
        }
        Ok(PreparedBook {
            path,
            metadata,
            _temporary: Some(dir),
        })
    }

    pub fn from_wireless_library(root: &Path, id: i64, formats: &[String]) -> io::Result<Self> {
        let mut book = Self::from_library(root, id, formats)?;
        book.metadata["user_metadata"] = Value::Object(book.template_fields.clone());
        Ok(book)
    }

    fn load_library_base(db: &Connection, root: &Path, id: i64) -> io::Result<LibraryBookBase> {
        let (directory, mut metadata) = read_library_book_metadata(db, id)?
            .ok_or_else(|| io::Error::other(rusqlite::Error::QueryReturnedNoRows))?;
        if let Some(obj) = metadata.as_object_mut() {
            for (k, v) in [
                ("db_id", Value::Null),
                ("book_producer", Value::Null),
                ("publication_type", Value::Null),
                ("rights", Value::Null),
                ("thumbnail", Value::Null),
                ("cover", Value::Null),
                ("user_metadata", json!({})),
                ("user_categories", json!({})),
                ("link_maps", json!({})),
            ] {
                obj.insert(k.into(), v);
            }
        }
        let plugboards = bindery_catalogue::plugboard::read(db).map_err(io::Error::other)?;
        let stored = bindery_catalogue::template::Stored::read(db).map_err(io::Error::other)?;
        let template_fields =
            bindery_catalogue::custom::device_fields(root, Some(id)).map_err(io::Error::other)?;
        Ok(LibraryBookBase {
            directory,
            metadata,
            plugboards,
            stored,
            template_fields,
        })
    }

    /// Load library metadata for a metadata-only wireless sync even when the book
    /// has no local format accepted by the reader.
    pub fn from_wireless_metadata(root: &Path, id: i64) -> io::Result<Self> {
        let root = root.canonicalize()?;
        let mut db = open_sqlite(&root.join("metadata.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(db_error)?;
        let db = db.transaction().map_err(db_error)?;
        let mut base = Self::load_library_base(&db, &root, id)?;
        base.metadata["user_metadata"] = Value::Object(base.template_fields.clone());
        let file = match verify_no_symlinks_within(&root, &root.join(&base.directory)) {
            Ok(book_dir) => book_dir.join("metadata.opf"),
            Err(e) if e.kind() == io::ErrorKind::NotFound => PathBuf::new(),
            Err(e) => return Err(e),
        };
        Ok(Self {
            file,
            plugboards: base.plugboards,
            stored: base.stored,
            template_fields: base.template_fields,
            metadata: base.metadata,
            format: String::new(),
        })
    }

    pub fn from_library(root: &Path, id: i64, accepted: &[String]) -> io::Result<Self> {
        Self::from_library_with_apnx(root, id, accepted, &Value::Null)
    }

    pub(super) fn from_library_with_apnx(
        root: &Path,
        id: i64,
        accepted: &[String],
        opts: &Value,
    ) -> io::Result<Self> {
        let root = root.canonicalize()?;
        let mut db = open_sqlite(&root.join("metadata.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(db_error)?;
        let db = db.transaction().map_err(db_error)?;
        let mut base = Self::load_library_base(&db, &root, id)?;
        let query = |sql: &str| -> io::Result<Vec<String>> {
            let mut stmt = db.prepare(sql).map_err(db_error)?;
            stmt.query_map([id], |r| r.get(0))
                .map_err(db_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(db_error)
        };
        crate::kindle::read_page_columns(&db, id, opts, &mut base.metadata)?;
        let formats = query("SELECT format FROM data WHERE book=?")?;
        let (stored, sent) = transfer_formats(accepted, &formats)
            .ok_or_else(|| io::Error::other("No book format accepted by this reader"))?;
        let stem: String = db
            .query_row(
                "SELECT name FROM data WHERE book=? AND format=? COLLATE NOCASE",
                rusqlite::params![id, stored],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        let file = bindery_catalogue::library::format_file(
            &root,
            Path::new(&base.directory),
            base.metadata["title"].as_str().unwrap_or("Unknown"),
            &bindery_catalogue::library::Format {
                name: stored.to_ascii_lowercase(),
                stem,
            },
        )?;
        base.metadata["size"] = json!(file.metadata()?.len());
        let format = sent.to_ascii_lowercase();
        base.metadata["mime"] = json!(
            mime_guess::from_ext(&format)
                .first_or_octet_stream()
                .essence_str()
        );
        Ok(Self {
            file,
            plugboards: base.plugboards,
            stored: base.stored,
            template_fields: base.template_fields,
            metadata: base.metadata,
            format,
        })
    }

    // Filename selection looks for an exact News tag. The first routing tag
    // independently chooses the destination, even if it precedes News.
    fn news_template(&self) -> Option<String> {
        if !self.metadata["tags"]
            .as_array()?
            .iter()
            .any(|tag| tag == "News")
        {
            return None;
        }
        let day = self.metadata["pubdate"]
            .as_str()
            .filter(|date| !bindery_catalogue::is_undefined_datetime(date))
            .and_then(|date| date.get(..10))
            .and_then(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
            .unwrap_or_else(|| chrono::Local::now().date_naive());
        Some(format!("{{title}}_{}", day.format("%Y-%-m-%-d")))
    }

    fn destination_tag(&self) -> Option<&str> {
        self.metadata["tags"]
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            .find(|tag| tag.starts_with('/') || tag.starts_with("News"))
    }

    pub(crate) fn upload_name(
        &self,
        template: &str,
        use_subdirs: bool,
        news_in_folder: bool,
        max_path: usize,
    ) -> io::Result<String> {
        let news = self.news_template();
        let template = news.as_deref().unwrap_or(template);
        let id_len = match &self.metadata["application_id"] {
            Value::Null => 0,
            Value::String(s) => s.chars().count(),
            id => id.to_string().len(),
        };
        let mut parts = self.template_components(template, max_path.saturating_sub(id_len + 1))?;
        let mut leaf = parts
            .pop()
            .ok_or_else(|| io::Error::other("Device template produced an empty path"))?;
        if leaf.starts_with(['.', '_']) {
            leaf.replace_range(..1, "x");
        }
        if !use_subdirs {
            parts.clear();
        } else if let Some(tag) = self.destination_tag() {
            parts.clear();
            if tag.starts_with("News") {
                if news_in_folder {
                    parts.push("News".into());
                }
            } else {
                for component in tag.split('/').filter(|s| !s.is_empty()) {
                    let part = match component {
                        "." | ".." => "_".to_owned(),
                        value => device_component(value),
                    };
                    if !part.is_empty() {
                        parts.push(part);
                    }
                }
            }
        }
        parts.push(leaf);
        let ext = format!(".{}", self.format);
        if let Some(last) = parts.last_mut() {
            last.push_str(&ext);
        }
        Ok(parts.join("/"))
    }
    pub(crate) fn formatted_authors(&self) -> String {
        crate::device_db::formatted_authors(&self.metadata["authors"])
    }

    fn template_components(&self, template: &str, maximum: usize) -> io::Result<Vec<String>> {
        let data = self.template_metadata();
        let m = data.as_ref();
        let authors = self.formatted_authors();
        let send_timefmt = config_file("save_to_disk.py.json")
            .ok()
            .and_then(|v| {
                v["send_timefmt"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "%b, %Y".to_owned());
        let lookup = |key: &str| {
            let key = key.to_lowercase();
            let value = match key.as_str() {
                "authors" | "author" => authors.clone(),
                "rating" => m["rating"]
                    .as_f64()
                    .filter(|n| *n > 0.0)
                    .map(|n| {
                        let stars = n / 2.0;
                        if stars.fract() == 0.0 {
                            format!("{stars:.1}")
                        } else {
                            stars.to_string()
                        }
                    })
                    .unwrap_or_default(),
                _ => bindery_catalogue::export::filename_field(
                    m,
                    &key,
                    m["application_id"].as_i64().unwrap_or_default(),
                    &send_timefmt,
                )?,
            };
            Ok(value.replace(['/', '\\'], "_"))
        };
        let rendered = bindery_catalogue::template::Context {
            metadata: m,
            stored: Some(&self.stored),
            field: &lookup,
        }
        .render(template)
        .map_err(io::Error::other)?;
        let parts: Vec<_> = rendered
            .split('/')
            .map(device_component)
            .filter(|s| !s.is_empty())
            .collect();
        let parts = shorten_components_to(maximum, &parts, false);
        if parts.is_empty() {
            return Err(io::Error::other("Device template produced an empty path"));
        }
        Ok(parts)
    }
}

pub(crate) fn device_component(v: &str) -> String {
    // Calibre preserves the separator following each transliterated Han
    // character, including before whitespace already present in the title.
    let ascii = if v.chars().any(|c| matches!(c, '\u{3400}'..='\u{9fff}')) {
        v.chars()
            .map(|c| deunicode::deunicode_char(c).unwrap_or("_"))
            .collect()
    } else {
        deunicode::deunicode(v)
    };
    sanitize_windows_reserved(&bindery_catalogue::export::sanitize_filename(&ascii))
}

const TEMPLATE: &str = "{author_sort}/{title} - {authors}";

pub(crate) fn is_windows_reserved_stem(stem: &str) -> bool {
    let upper = stem.trim_end_matches(' ').to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Guard Windows / FAT32 reserved device names (`CON`, `PRN`, `AUX`, `NUL`,
/// `COM1`..`COM9`, `LPT1`..`LPT9`) so transfers to FAT32/exFAT readers never fail.
pub(crate) fn sanitize_windows_reserved(component: &str) -> String {
    let (stem, rest) = match component.find('.') {
        Some(idx) => (&component[..idx], &component[idx..]),
        None => (component, ""),
    };
    let trimmed_stem = stem.trim_end_matches(' ');
    if is_windows_reserved_stem(trimmed_stem) {
        format!("{trimmed_stem}_{rest}")
    } else {
        component.to_owned()
    }
}

// A deeply nested tag can exceed the limit even with one character per
// component. Reject it before creating directories on the reader.
pub(crate) fn fit_name(name: &str, budget: usize) -> io::Result<String> {
    if budget < 8 {
        return Err(io::Error::other(
            "The reader folder leaves too little room for a book filename.",
        ));
    }
    let parts: Vec<_> = name.split('/').map(str::to_owned).collect();
    Ok(fit_path(budget, &parts)?.join("/"))
}

pub(crate) fn fit_path(budget: usize, parts: &[String]) -> io::Result<Vec<String>> {
    let too_long = || io::Error::other("The book path is too long for this reader.");
    if parts.len() > budget.div_ceil(2) {
        return Err(too_long());
    }
    let fitted = shorten_components_to(budget, parts, true);
    if fitted
        .iter()
        .map(|part| part.chars().count())
        .sum::<usize>()
        + fitted.len().saturating_sub(1)
        > budget
    {
        return Err(too_long());
    }
    Ok(fitted)
}

/// Faithful port of `calibre.utils.filenames.shorten_component`.
fn shorten_component(s: &str, by_what: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() < by_what {
        return s.to_owned();
    }
    let half = (chars.len() - by_what) / 2;
    if half == 0 {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    out.extend(&chars[..half]);
    out.extend(&chars[chars.len() - half..]);
    out
}

/// Faithful port of `calibre.utils.filenames.limit_component`.
fn limit_component(x: &str, limit: usize) -> String {
    fn encoded_len(s: &str) -> usize {
        if cfg!(any(target_os = "windows", target_os = "macos")) {
            // Python's `s.encode('utf-16')` includes a 2-byte BOM plus 2 bytes per UTF-16 code unit.
            2 + s.encode_utf16().count() * 2
        } else {
            s.len()
        }
    }
    let mut cur = x.to_owned();
    while encoded_len(&cur) > limit {
        let delta = encoded_len(&cur) - limit;
        let next = shorten_component(&cur, (delta / 2).max(2));
        if next == cur {
            break;
        }
        cur = next;
    }
    cur
}

/// Faithful port of `calibre.utils.filenames.shorten_components_to` keeping
/// device paths within Calibre's `MAX_PATH_LEN = 250` budget.
pub(crate) fn shorten_components_to(
    length: usize,
    components: &[String],
    last_has_extension: bool,
) -> Vec<String> {
    let components: Vec<_> = components.iter().map(|c| limit_component(c, 254)).collect();
    let total = components.iter().map(|x| x.chars().count()).sum::<usize>()
        + components.len().saturating_sub(1);
    if total <= length {
        return components;
    }

    // Like Calibre, shorten the middle of each component proportionally.
    // A one- or two-character ID must survive if other components can shrink.
    // Bound retries so even an impossibly small client budget terminates.
    let mut result = Vec::with_capacity(components.len());
    for extra in (total - length..=total).step_by(2) {
        result.clear();
        let mut size = components.len().saturating_sub(1);
        for (i, part) in components.iter().enumerate() {
            let delta = (part.chars().count() as f64 / total as f64 * extra as f64).ceil() as usize;
            let (base, suffix) = if last_has_extension && i + 1 == components.len() {
                split_ext_keep_kepub(part)
            } else {
                (part.as_str(), "")
            };
            let shortened = shorten_component(base, delta);
            let mut text = shortened.trim_matches([' ', '.']).to_owned();
            if text.is_empty() || extra + 2 > total {
                text = base
                    .trim_matches([' ', '.'])
                    .chars()
                    .next()
                    .unwrap_or('x')
                    .to_string();
            }
            text.push_str(suffix);
            let name = sanitize_windows_reserved(&text);
            size += name.chars().count();
            result.push(name);
        }
        if size <= length {
            break;
        }
    }
    result
}

fn split_ext_keep_kepub(name: &str) -> (&str, &str) {
    const KEPUB_EXT: &[u8] = b".kepub.epub";
    if name.len() > KEPUB_EXT.len()
        && name.as_bytes()[name.len() - KEPUB_EXT.len()..].eq_ignore_ascii_case(KEPUB_EXT)
    {
        return name.split_at(name.len() - KEPUB_EXT.len());
    }
    match name.rsplit_once('.') {
        Some((base, ext)) if !base.is_empty() && !ext.is_empty() => name.split_at(base.len()),
        _ => (name, ""),
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Profile {
    pub gui_name: String,
    #[serde(default)]
    pub usb_product: u16,
    #[serde(skip)]
    pub main_storage: Option<PathBuf>,
    #[serde(skip)]
    pub card_storage: [Option<PathBuf>; 2],
    pub main: Vec<String>,
    pub card_a: Vec<String>,
    pub card_b: Vec<String>,
    pub scan_main: Vec<String>,
    pub scan_card_a: Vec<String>,
    pub scan_card_b: Vec<String>,
    pub formats: Vec<String>,
    pub cache: String,
    #[serde(default)]
    pub delete_exts: Vec<String>,
    pub subdirs: bool,
    pub supports_subdirs: bool,
    pub recursive: bool,
    pub scan_root: bool,
    pub template: String,
    pub config: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Storage {
    Main,
    CardA,
    CardB,
}

impl Profile {
    // FOLDER_DEVICE_FOR_CONFIG describes preferences. The runtime FOLDER_DEVICE
    // and BOOX drivers both use hidden files.
    pub fn mounted_cache(&self) -> &str {
        if matches!(
            self.config.as_str(),
            "FOLDER_DEVICE_FOR_CONFIG" | "FOLDER_DEVICE"
        ) {
            ".metadata.calibre"
        } else {
            &self.cache
        }
    }

    pub fn drive_info_names(&self) -> (&'static str, &'static str) {
        if self.mounted_cache() == ".metadata.calibre" {
            (".driveinfo.calibre", "driveinfo.calibre")
        } else {
            ("driveinfo.calibre", ".driveinfo.calibre")
        }
    }

    pub fn mounted_name(&self, main: Option<&Path>) -> &str {
        if self.config == "KOBOTOUCH" {
            crate::kobo_covers::device_name(self.usb_product, main.or(self.main_storage.as_deref()))
        } else {
            &self.gui_name
        }
    }
    pub fn kobo(&self) -> bool {
        matches!(self.config.as_str(), "KOBO" | "KOBOTOUCH")
    }
    pub(crate) fn configure_usb(&mut self, vendor: u16, product: u16, revision: u16) {
        self.apply_usb_revision(product, revision);
        let label = match (self.config.as_str(), vendor, product) {
            ("WAYTEQ", 0x05e8, _) => "SPC Dickens",
            ("TOLINO", _, 0x6053) => "tolino epos",
            ("TOLINO", _, 0x8000) => "tolino vision 6",
            _ => return,
        };
        self.gui_name = label.into();
    }
    pub fn apply_usb_revision(&mut self, product: u16, revision: u16) {
        self.usb_product = product;
        match self.config.as_str() {
            "TOLINO" => {
                let books = matches!(product, 0x6033 | 0x6052 | 0x6053)
                    || (product == 0x1688 && revision == 0x0226);
                self.main = vec![if books { "Books" } else { "" }.into()];
            }
            "NOOK_COLOR" => {
                let folder = match product {
                    0x0d.. => "NOOK/Books",
                    0x0b..=0x0c => "NOOK/My Files",
                    _ => "My Files",
                };
                self.main = vec![folder.into()];
                self.card_a = self.main.clone();
                self.scan_main = self.main.clone();
            }
            _ => {}
        }
    }
    fn formats_from(&self, settings: &Value) -> Vec<String> {
        serde_json::from_value(settings["format_map"].clone())
            .unwrap_or_else(|_| self.formats.clone())
    }
    pub fn send_formats(&self) -> io::Result<Vec<String>> {
        let settings = config_file(&format!("device_drivers_{}.py.json", self.config))?;
        Ok(self.formats_from(&settings))
    }

    pub fn driver_preferences(&self) -> io::Result<DriverPreferences> {
        let settings = config_file(&format!("device_drivers_{}.py.json", self.config))?;
        Ok(DriverPreferences {
            config: self.config.clone(),
            format_map: self.formats_from(&settings),
            save_template: self.send_template(&settings),
            use_subdirs: self.supports_subdirs
                && settings["use_subdirs"].as_bool().unwrap_or(self.subdirs),
            supports_subdirs: self.supports_subdirs,
        })
    }
    fn configured(&self, settings: &Value) -> Self {
        let mut profile = self.clone();
        let csv = |v: &str| {
            v.split(',')
                .map(|s| s.trim().to_string())
                .collect::<Vec<_>>()
        };
        match self.config.as_str() {
            "ANDROID" => {
                let dirs = |value: &Value| match value {
                    Value::String(s) => Some(csv(s)),
                    Value::Array(_) => serde_json::from_value(value.clone()).ok(),
                    _ => None,
                };
                if let Some(v) = dirs(&settings["extra_customization"][0]) {
                    profile.main = v;
                    profile.scan_main = profile
                        .main
                        .iter()
                        .map(|p| {
                            if p == "eBooks/import" {
                                "eBooks".into()
                            } else {
                                p.clone()
                            }
                        })
                        .collect();
                }
                if let Some(v) = dirs(&settings["extra_customization"][1]) {
                    profile.card_a = v;
                    // calibre's Android Card B uploads always use the root.
                }
            }
            "PRS505" => {
                profile.scan_root = settings["extra_customization"][4].as_bool().unwrap_or(true);
            }
            "USER_DEFINED" => {
                let extras = &settings["extra_customization"];
                if let Some(dir) = extras[8].as_str() {
                    profile.main = vec![dir.into()];
                    profile.scan_main = profile.main.clone();
                }
                if let Some(dir) = extras[9].as_str() {
                    profile.card_a = vec![dir.into()];
                    profile.scan_card_a = profile.card_a.clone();
                }
            }
            "ORIZON" => {
                if let Some(val) = settings["extra_customization"]
                    .as_array()
                    .and_then(|a| a.first())
                {
                    if let Some(dir) = val.as_str() {
                        profile.card_a = vec![dir.into()];
                    } else if val.is_null() {
                        profile.card_a = vec![String::new()];
                    }
                }
            }
            "BOOX" => {
                if let Some(v) = settings["extra_customization"]
                    .as_str()
                    .filter(|v| !v.is_empty())
                {
                    profile.main = csv(v);
                    profile.scan_main = profile.main.clone();
                }
            }
            _ => {}
        }
        profile
    }
    fn scan_dirs(&self, storage: Storage) -> &[String] {
        match storage {
            Storage::Main => &self.scan_main,
            Storage::CardA => &self.scan_card_a,
            Storage::CardB => &self.scan_card_b,
        }
    }
    fn read_metadata(&self, settings: &Value) -> bool {
        requires_metadata(&self.config) || settings["read_metadata"] != false
    }

    fn send_template(&self, settings: &Value) -> String {
        let save_to_disk = config_file("save_to_disk.py.json").unwrap_or(Value::Null);
        settings["save_template"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                save_to_disk["send_template"]
                    .as_str()
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or(&self.template)
            .to_owned()
    }

    fn max_path(&self) -> usize {
        match self.config.as_str() {
            "KOBOTOUCH" => 185,
            "PRS505" => 201,
            _ => 250,
        }
    }

    #[doc(hidden)]
    pub fn book_name_in(
        &self,
        book: &TransferBook,
        settings: &Value,
        directory: &Path,
    ) -> io::Result<String> {
        self.fit_name_in(&self.unfitted_name(book, settings)?, directory)
    }

    fn fit_name_in(&self, name: &str, directory: &Path) -> io::Result<String> {
        let prefix = directory.to_string_lossy();
        let prefix = prefix
            .strip_prefix(r"\\?\")
            .unwrap_or(&prefix)
            .chars()
            .count();
        let budget = self.max_path().saturating_sub(prefix);
        if self.config == "NOOK_COLOR"
            && let Some((section, rest)) = name.split_once('/')
            && matches!(section, "Magazines" | "Books")
        {
            let rest = fit_name(rest, budget.saturating_sub(section.len() + 1))?;
            return Ok(format!("{section}/{rest}"));
        }
        fit_name(name, budget)
    }

    fn unfitted_name(&self, book: &TransferBook, settings: &Value) -> io::Result<String> {
        let name = book.upload_name(
            &self.send_template(settings),
            self.supports_subdirs && settings["use_subdirs"].as_bool().unwrap_or(self.subdirs),
            self.config != "NOOK_COLOR",
            self.max_path(),
        )?;
        if self.config == "PRS505"
            && let Some(id) = book.metadata["application_id"].as_i64()
            && let Some((base, ext)) = name.rsplit_once('.')
        {
            return Ok(if base.ends_with(&format!("_{id}")) {
                name
            } else {
                format!("{base}_{id}.{ext}")
            });
        }
        if self.kobo() {
            let mut name = name.replace(
                ['?', '%', '*', ':', ';', '|', '"', '\'', '>', '<', '$', '!'],
                "_",
            );
            if name.ends_with(".kepub") {
                name.push_str(".epub")
            }
            return Ok(name);
        }
        if self.config == "NOOK" {
            return Ok(name.replace(['#', '%'], "_"));
        }
        if self.config == "NOOK_COLOR" {
            let clean = name.replace(['#', '%'], "_");
            let section = if book.metadata["tags"]
                .as_array()
                .is_some_and(|tags| tags.iter().any(|t| t == "News"))
            {
                "Magazines"
            } else if self.usb_product >= 0x0d {
                // Recent GlowLights already use NOOK/Books as the upload root.
                return Ok(clean);
            } else {
                "Books"
            };
            return Ok(format!("{section}/{clean}"));
        }
        Ok(name)
    }
    fn dirs(&self, storage: Storage) -> &[String] {
        match storage {
            Storage::Main => &self.main,
            Storage::CardA => &self.card_a,
            Storage::CardB => &self.card_b,
        }
    }
    pub fn folder() -> Self {
        Self {
            gui_name: "Folder Device".into(),
            usb_product: 0,
            main_storage: None,
            card_storage: [None, None],
            main: vec![String::new()],
            card_a: vec![String::new()],
            card_b: vec![String::new()],
            scan_main: vec![String::new()],
            scan_card_a: vec![String::new()],
            scan_card_b: vec![String::new()],
            formats: EXTENSIONS
                .iter()
                .cloned()
                .chain(["ppt".into(), "pptx".into()])
                .collect(),
            cache: "metadata.calibre".into(),
            delete_exts: vec![],
            subdirs: true,
            supports_subdirs: true,
            recursive: true,
            scan_root: false,
            template: TEMPLATE.into(),
            config: "FOLDER_DEVICE_FOR_CONFIG".into(),
        }
    }
    fn plugboard_device(&self, boards: &Value, format: &str) -> &str {
        if self.config == "FOLDER_DEVICE_FOR_CONFIG" {
            let fmt = format.to_ascii_lowercase();
            let non_empty = |f: &str, d: &str| {
                boards[f]
                    .get(d)
                    .and_then(Value::as_array)
                    .is_some_and(|v| !v.is_empty())
            };
            if non_empty(&fmt, "FOLDER_DEVICE_FOR_CONFIG") {
                "FOLDER_DEVICE_FOR_CONFIG"
            } else if non_empty(&fmt, "FOLDER_DEVICE") {
                "FOLDER_DEVICE"
            } else if non_empty("any format", "FOLDER_DEVICE_FOR_CONFIG") {
                "FOLDER_DEVICE_FOR_CONFIG"
            } else {
                "FOLDER_DEVICE"
            }
        } else {
            &self.config
        }
    }
}

fn read_contained_file(root: &Path, path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Refusing to follow symlink on reader",
        )),
        Ok(meta) if !meta.file_type().is_file() => Ok(None),
        Ok(_) => {
            let safe = verify_no_symlinks_within(root, path)?;
            fs::read(safe).map(Some)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

// An absent or empty file can be initialized. Never replace unreadable metadata
// with defaults. Prefer the runtime driver’s name when both files exist.
pub(crate) fn read_device_json<T: serde::de::DeserializeOwned + Default>(
    root: &Path,
    primary: &str,
    legacy: Option<&str>,
) -> io::Result<T> {
    for name in std::iter::once(primary).chain(legacy) {
        let Some(data) = read_contained_file(root, &root.join(name))? else {
            continue;
        };
        let slice = strip_utf8_bom(&data);
        if slice.iter().all(u8::is_ascii_whitespace) {
            break;
        }
        return serde_json::from_slice(slice).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Cannot read {name} on the reader. Back up and repair the file before making changes. {e}"),
            )
        });
    }
    Ok(T::default())
}

pub(crate) fn metadata_cache_for(root: &Path, profile: &Profile) -> io::Result<Vec<Value>> {
    let name = profile.mounted_cache();
    read_device_json(
        root,
        name,
        (name == ".metadata.calibre").then_some("metadata.calibre"),
    )
}

fn has_format_plugboard(boards: &Value, format: &str, device: &str) -> bool {
    let devices = &boards[format.to_ascii_lowercase()];
    devices
        .get(device)
        .or_else(|| devices.get("any device"))
        .and_then(Value::as_array)
        .is_some_and(|v| !v.is_empty())
}

/// Checks Calibre's full 4-step `find_plugboard` lookup:
/// `(format, device) -> (format, "any device") -> ("any format", device) -> ("any format", "any device")`.
pub(crate) fn has_any_plugboard(boards: &Value, format: &str, device: &str) -> bool {
    has_format_plugboard(boards, format, device)
        || has_format_plugboard(boards, "any format", device)
}

pub(crate) fn is_ignored_system_dir(name: &str) -> bool {
    name.starts_with(".bindery-")
        || name.starts_with(".Trash-")
        || matches!(
            name,
            ".Trashes" | ".Trash" | ".Spotlight-V100" | ".fseventsd" | ".git"
        )
        || name.eq_ignore_ascii_case("$RECYCLE.BIN")
        || name.eq_ignore_ascii_case("System Volume Information")
}

/// Verify `path` lies inside `base` with no symlinks along any relative component.
/// Supports case-insensitive FAT32/exFAT/APFS volumes where `canonicalize()` may differ in case.
pub(crate) fn verify_no_symlinks_within(base: &Path, path: &Path) -> io::Result<PathBuf> {
    let rel = path
        .strip_prefix(base)
        .map_err(|_| io::Error::other("Path is outside the selected root"))?;
    let mut cur = base.to_path_buf();
    for comp in rel.components() {
        let Component::Normal(name) = comp else {
            return Err(io::Error::other("Invalid relative path component"));
        };
        cur.push(name);
        if fs::symlink_metadata(&cur)?.file_type().is_symlink() {
            return Err(io::Error::other("Refusing to follow symlink"));
        }
    }
    let canon_base = base.canonicalize()?;
    let canon = path.canonicalize()?;
    if !canon.starts_with(&canon_base) {
        return Err(io::Error::other("Path escapes the selected root"));
    }
    Ok(canon)
}

fn check_root(root: &Path) -> io::Result<PathBuf> {
    let root = root.canonicalize()?;
    if !root.is_dir() || root.join("metadata.db").is_file() {
        return Err(io::Error::other(
            "Select a device folder outside the library",
        ));
    }
    Ok(root)
}

pub fn folder_books(root: &Path) -> io::Result<Vec<DeviceBook>> {
    mounted_books(root, &Profile::folder(), Storage::Main)
}

pub fn folder_books_for_library(
    root: &Path,
    library: Option<&Path>,
) -> io::Result<Vec<DeviceBook>> {
    open_mounted_for_library(root, &Profile::folder(), Storage::Main, library)
}

fn scan_metadata(path: &Path, root: &Path, model: &str) -> bindery_formats::BookMetadata {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let mut metadata = if crate::kindle::newer(model)
        && path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("kfx"))
    {
        bindery_formats::kfx_metadata::on_reader(path, root)
    } else {
        bindery_formats::read_metadata(path).unwrap_or_default()
    };
    if model == "JETBOOK"
        && (metadata.title.contains('#')
            || metadata.title.is_empty()
            || metadata.title == "Unknown")
        && (metadata.authors.is_empty() || metadata.authors == ["Unknown"])
        && let Some((author, title)) = stem.rsplit_once('#')
        && !author.is_empty()
        && !title.is_empty()
    {
        metadata.title = title.replace('_', " ");
        metadata.authors = bindery_formats::split_authors(author)
            .iter()
            .map(|s| s.replace('_', " "))
            .collect();
    }
    if metadata.title.is_empty() {
        metadata.title = stem.to_string();
    }
    if model.starts_with("KINDLE") {
        let title = bindery_formats::kfx_metadata::kindle_title(&stem, &metadata.title);
        if title != metadata.title {
            metadata.title = title.to_owned();
        }
    }
    metadata
}

pub(crate) fn scan_book(path: &Path, root: &Path, model: &str, rel: String) -> DeviceBook {
    scanned_book(scan_metadata(path, root, model), rel)
}

fn scanned_book(metadata: bindery_formats::BookMetadata, rel: String) -> DeviceBook {
    DeviceBook {
        uuid: None,
        application_id: None,
        kobo: None,
        collections: vec![],
        title: metadata.title,
        authors: metadata.authors,
        path: rel,
    }
}

pub fn mounted_books(
    root: &Path,
    profile: &Profile,
    storage: Storage,
) -> io::Result<Vec<DeviceBook>> {
    scan_mounted(root, profile, storage, false)
}

fn scan_mounted(
    root: &Path,
    profile: &Profile,
    storage: Storage,
    sync: bool,
) -> io::Result<Vec<DeviceBook>> {
    use crate::device_cache;
    let root = check_root(root)?;
    let settings = config_file(&format!("device_drivers_{}.py.json", profile.config))?;
    let profile = profile.configured(&settings);
    let from_filename = (!profile.read_metadata(&settings))
        .then(|| device_cache::filename_pattern(Some(&profile.send_template(&settings))));
    // USBMS.formats_to_scan_for includes built-ins even when send preferences
    // have been narrowed to a single format.
    let extra: Vec<String> =
        serde_json::from_value(settings["format_map"].clone()).unwrap_or_default();
    let allowed = || profile.formats.iter().chain(&extra);
    // Browsing can fall back to scanning files. Writes must preserve a cache
    // that we cannot decode instead of silently replacing it with an empty one.
    let mut refresh =
        sync && !profile.kobo() && !matches!(profile.config.as_str(), "PRS505" | "PRST1");
    let _lock = refresh.then(|| device_lock(&root)).transpose()?;
    let mut records = match metadata_cache_for(&root, &profile) {
        Err(e) if e.kind() == io::ErrorKind::InvalidData => {
            refresh = false;
            Vec::new()
        }
        result => result?,
    };
    let mut dirty = false;
    let cached: BTreeMap<_, _> = records
        .iter()
        .enumerate()
        .filter_map(|(i, v)| {
            let b = DeviceBook::from_metadata(v).ok()?;
            Some((b.path.clone(), (b, i)))
        })
        .collect();
    let cached_by_alias: HashMap<(FileId, String), String> = cached
        .keys()
        .filter_map(|path| alias_key(&root, path).map(|key| (key, path.clone())))
        .collect();
    refresh &= cached.len() == records.len();
    let mut books = if profile.kobo()
        && storage == Storage::CardA
        && let Some(main) = &profile.main_storage
    {
        crate::device_db::kobo(main, &root, &profile, true, &settings)?
    } else if profile.config == "PRS505" {
        crate::sony::xml_inventory(&root, storage)?.0
    } else if profile.kobo()
        && storage == Storage::Main
        && root.join(".kobo/KoboReader.sqlite").is_file()
    {
        crate::device_db::kobo(&root, &root, &profile, false, &settings)?
    } else if profile.config == "PRST1" {
        crate::device_db::sony_books(&root)?.0
    } else {
        Vec::new()
    };
    for b in &mut books {
        let hit = cached.get(&b.path).or_else(|| {
            alias_key(&root, &b.path)
                .and_then(|key| cached_by_alias.get(&key))
                .and_then(|path| cached.get(path))
        });
        if let Some((c, idx)) = hit {
            let size_ok = records[*idx]["size"].as_u64().is_none_or(|expected| {
                verify_no_symlinks_within(&root, &root.join(&b.path))
                    .and_then(|p| p.metadata())
                    .map(|m| m.len() == expected)
                    .unwrap_or(true)
            });
            if size_ok {
                if b.uuid.is_none() {
                    b.uuid.clone_from(&c.uuid);
                }
                if b.application_id.is_none() && b.uuid.is_some() {
                    b.application_id = c.application_id;
                }
            }
        }
    }
    let mut indexed = books.iter().map(|b| b.path.clone()).collect::<HashSet<_>>();
    let mut indexed_aliases = books
        .iter()
        .filter_map(|b| alias_key(&root, &b.path))
        .collect::<HashSet<_>>();
    let mut stack = if profile.scan_root {
        vec![root.clone()]
    } else {
        profile
            .scan_dirs(storage)
            .iter()
            .map(|d| root.join(d))
            .collect()
    };
    // Flat readers such as COBY and EX124G scan the card root but send to
    // eBooks. Include the upload directory without walking unrelated folders.
    if !profile.recursive {
        for d in profile.dirs(storage) {
            let dir = root.join(d);
            if !stack.contains(&dir) {
                stack.push(dir);
            }
        }
    }
    stack.retain(|p| verify_no_symlinks_within(&root, p).is_ok() && p.is_dir());
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let typ = entry.file_type()?;
            let filename = entry.file_name();
            let filename = filename.to_string_lossy();
            if filename.starts_with("._")
                || is_ignored_system_dir(&filename)
                || (filename.starts_with('.')
                    && (profile.kobo() || profile.config.starts_with("KINDLE")))
            {
                continue;
            }
            if typ.is_dir() {
                if profile.config.starts_with("KINDLE")
                    && path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("sdr"))
                {
                    continue;
                }
                if profile.recursive {
                    stack.push(path);
                }
                continue;
            }
            let is_kepub_epub = path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.to_ascii_lowercase().ends_with(".kepub.epub"));
            if !typ.is_file()
                || !((is_kepub_epub && allowed().any(|ext| ext.eq_ignore_ascii_case("kepub")))
                    || path.extension().and_then(|s| s.to_str()).is_some_and(|s| {
                        (crate::kindle::newer(&profile.config)
                            && (s.eq_ignore_ascii_case("azw3") || s.eq_ignore_ascii_case("kfx")))
                            || allowed().any(|ext| ext.eq_ignore_ascii_case(s))
                    }))
            {
                continue;
            }
            // A device path must round-trip through the slash-separated UTF-8
            // cache. Lossy conversion could select a different file on removal.
            let Some(rel) = path.strip_prefix(&root).unwrap().to_str() else {
                continue;
            };
            if cfg!(unix) && rel.contains('\\') {
                continue;
            }
            let rel = rel.replace(std::path::MAIN_SEPARATOR, "/");
            let alias = alias_key(&root, &rel);
            if !indexed.insert(rel.clone())
                || alias
                    .as_ref()
                    .is_some_and(|key| !indexed_aliases.insert(key.clone()))
            {
                continue;
            }
            let previous = cached.get(&rel).or_else(|| {
                alias
                    .as_ref()
                    .and_then(|key| cached_by_alias.get(key))
                    .and_then(|path| cached.get(path))
            });
            let size = entry.metadata()?.len();
            if let Some((book, i)) = previous
                && records[*i]["size"].as_u64().is_none_or(|n| n == size)
            {
                books.push(book.clone());
                continue;
            }
            // USBMS.update_metadata_item always re-reads a changed file.
            let metadata = match (previous, &from_filename) {
                (None, Some(pattern)) => device_cache::from_filename(&path, pattern),
                _ => scan_metadata(&path, &root, &profile.config),
            };
            if refresh {
                let row = if let Some((_, i)) = previous {
                    &mut records[*i]
                } else {
                    records.push(device_cache::record());
                    records.last_mut().unwrap()
                };
                device_cache::scanned(row, &metadata, &rel, size);
                dirty = true;
            }
            books.push(scanned_book(metadata, rel));
        }
    }
    if refresh {
        let old_count = records.len();
        records.retain(|row| {
            let Some(raw) = row["lpath"].as_str() else {
                return true;
            };
            let rel = crate::normalize_lpath(raw);
            indexed.contains(&rel)
                || !Path::new(&rel)
                    .components()
                    .all(|c| matches!(c, Component::Normal(_)))
                || root.join(&rel).try_exists().unwrap_or(true)
        });
        if dirty || old_count != records.len() {
            // Browsing read-only media remains possible. Explicit writes report errors.
            let _ = save_json(&root.join(profile.mounted_cache()), &records);
        }
    }
    if crate::kindle::newer(&profile.config) {
        let main = match storage {
            Storage::Main => Some(root.as_path()),
            Storage::CardA | Storage::CardB => profile.main_storage.as_deref(),
        };
        if let Some(main) = main {
            crate::kindle::collections(main, &mut books);
        }
    }
    books.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(books)
}

/// Calibre stores a separate display name for each mounted volume.
pub fn storage_name(root: &Path, profile: &Profile) -> io::Result<Option<String>> {
    let root = check_root(root)?;
    let (name, fallback) = profile.drive_info_names();
    let info = Value::Object(read_device_json(&root, name, Some(fallback))?);
    Ok(info["device_name"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned))
}

pub fn rename_storage(
    root: &Path,
    profile: &Profile,
    storage: Storage,
    library: Option<&Path>,
    name: &str,
) -> io::Result<()> {
    if name.trim().is_empty() {
        return Err(io::Error::other("Enter a storage name"));
    }
    let root = check_root(root)?;
    let _lock = device_lock(&root)?;
    update_driveinfo(&root, profile, storage, library, Some(name))
}

fn update_driveinfo(
    root: &Path,
    profile: &Profile,
    storage: Storage,
    library: Option<&Path>,
    new_name: Option<&str>,
) -> io::Result<()> {
    let (name, fallback) = profile.drive_info_names();
    let path = root.join(name);
    let mut info = Value::Object(read_device_json(root, name, Some(fallback))?);
    if info["device_store_uuid"].as_str().is_none_or(str::is_empty) {
        info["device_store_uuid"] = json!(uuid::Uuid::new_v4().to_string());
    }
    if let Some(name) = new_name {
        info["device_name"] = json!(name);
    } else if info["device_name"].as_str().is_none_or(str::is_empty) {
        info["device_name"] =
            json!(profile.mounted_name((storage == Storage::Main).then_some(root)));
    }
    info["location_code"] = json!(match storage {
        Storage::Main => "main",
        Storage::CardA => "A",
        Storage::CardB => "B",
    });
    if let Some(lib) = library {
        info["last_library_uuid"] = json!(library_uuid(lib)?);
    } else if info.get("last_library_uuid").is_none() {
        info["last_library_uuid"] = Value::Null;
    }
    info["calibre_version"] = json!(crate::CALIBRE_COMPAT_VERSION);
    info["date_last_connected"] = json!(chrono::Utc::now().to_rfc3339());
    let prefix = root.to_string_lossy().replace('\\', "/");
    // Windows canonical paths have a verbatim path prefix that calibre does not use.
    let prefix = prefix.strip_prefix("//?/").unwrap_or(&prefix);
    info["prefix"] = json!(format!("{}/", prefix.trim_end_matches('/')));
    save_json(&path, &info)
}

pub fn open_mounted_for_library(
    root: &Path,
    profile: &Profile,
    storage: Storage,
    library: Option<&Path>,
) -> io::Result<Vec<DeviceBook>> {
    let checked = check_root(root)?;
    if matches!(profile.config.as_str(), "PRST1" | "PRS505") {
        crate::sony::coordinate_ids(&checked, profile, storage)?;
        crate::sony::reconnect(&checked, profile, storage, library)?;
    }
    if crate::kindle::newer(&profile.config)
        && storage == Storage::Main
        && let Err(err) = crate::kindle::restore(&checked)
    {
        crate::diag::record(
            "kindle",
            "restore_err",
            format_args!(
                "driver={} root={} err={}",
                profile.config,
                crate::diag::quote(&checked.display().to_string()),
                crate::diag::quote(&err.to_string()),
            ),
        );
    }
    if let Ok(_lock) = device_lock(&checked)
        && let Err(err) = update_driveinfo(&checked, profile, storage, library, None)
    {
        crate::diag::record(
            "folder",
            "driveinfo_err",
            format_args!(
                "driver={} storage={storage:?} err={}",
                profile.config,
                crate::diag::quote(&err.to_string()),
            ),
        );
    }
    let books = scan_mounted(&checked, profile, storage, true)?;
    crate::diag::record(
        "folder",
        "open_ok",
        format_args!(
            "driver={} storage={storage:?} root={} books={}",
            profile.config,
            crate::diag::quote(&checked.display().to_string()),
            books.len(),
        ),
    );
    let manage_mode = config_file("global.py.json")
        .ok()
        .and_then(|g| g["manage_device_metadata"].as_str().map(str::to_owned))
        .unwrap_or_else(|| "manual".into());
    if manage_mode == "on_connect"
        && let Some(lib) = library
    {
        let mut current_books = books;
        // For non-Sony devices, push updated library metadata to metadata.calibre.
        // Sony already refreshed metadata.calibre and its firmware index in sony::reconnect.
        if !matches!(profile.config.as_str(), "PRST1" | "PRS505")
            && sync_mounted_cache_from_library(&checked, lib, profile)? > 0
        {
            current_books = mounted_books(root, profile, storage)?;
        }
        if profile.kobo() {
            let kobo_root = if storage == Storage::Main {
                Some(checked.as_path())
            } else {
                profile.main_storage.as_deref()
            };
            if let Some(kobo_root) = kobo_root {
                let meta_changed = crate::kobo_metadata::sync_for_device(
                    kobo_root,
                    lib,
                    &current_books,
                    &profile.config,
                    Some(storage),
                )?
                .updated
                    > 0;
                let shelves_changed = crate::kobo_shelves::sync_all_for_device(
                    kobo_root,
                    profile.usb_product,
                    lib,
                    &current_books,
                    &profile.config,
                    Some(storage),
                )
                .map_err(io::Error::other)?
                    > 0;
                if meta_changed || shelves_changed {
                    return mounted_books(root, profile, storage);
                }
            }
        }
        return Ok(current_books);
    }
    Ok(books)
}

fn read_library_metadata_for_cache(
    db: &rusqlite::Connection,
    library: &Path,
    id: i64,
) -> io::Result<Option<(Value, serde_json::Map<String, Value>)>> {
    let Some((_, m)) = read_library_book_metadata(db, id)? else {
        return Ok(None);
    };
    let custom =
        bindery_catalogue::custom::device_fields(library, Some(id)).map_err(io::Error::other)?;
    Ok(Some((m, custom)))
}

pub(crate) fn apply_library_updates_to_records(
    records: &mut [Value],
    library: &Path,
    book_ids: Option<&[i64]>,
    only_if_changed: bool,
) -> io::Result<(usize, std::collections::BTreeSet<String>)> {
    if records.is_empty() {
        return Ok((0, std::collections::BTreeSet::new()));
    }
    let norm = |s: &str| s.trim().to_lowercase();
    let norm_authors = |v: &Value| -> Vec<String> {
        v.as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(norm)
            .collect()
    };
    let mut by_uuid: std::collections::HashMap<String, Vec<usize>> =
        std::collections::HashMap::new();
    let mut by_title: std::collections::HashMap<String, Vec<usize>> =
        std::collections::HashMap::new();
    for (idx, rec) in records.iter().enumerate() {
        if let Some(u) = rec["uuid"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            by_uuid.entry(u.to_ascii_lowercase()).or_default().push(idx);
        }
        let title = norm(rec["title"].as_str().unwrap_or_default());
        if !title.is_empty() {
            by_title.entry(title).or_default().push(idx);
        }
    }
    if by_uuid.is_empty() && by_title.is_empty() {
        return Ok((0, std::collections::BTreeSet::new()));
    }

    let db = open_sqlite(
        &library.join("metadata.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(db_error)?;
    let rows: Vec<(i64, Option<String>, Option<String>)> = if let Some(ids) = book_ids {
        let mut out = Vec::with_capacity(ids.len());
        for &id in ids {
            if let Some((raw_uuid, raw_title)) = db
                .query_row("SELECT uuid, title FROM books WHERE id = ?", [id], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?,
                        r.get::<_, Option<String>>(1)?,
                    ))
                })
                .optional()
                .map_err(db_error)?
            {
                out.push((id, raw_uuid, raw_title));
            }
        }
        out
    } else {
        let mut stmt = db
            .prepare("SELECT id, uuid, title FROM books")
            .map_err(db_error)?;
        stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })
        .map_err(db_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_error)?
    };

    let mut updated = 0usize;
    let mut updated_paths = std::collections::BTreeSet::new();
    for (id, raw_uuid, raw_title) in rows {
        let target_uuid = raw_uuid.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let target_title = norm(raw_title.as_deref().unwrap_or_default());

        let mut candidate_indices = std::collections::BTreeSet::new();
        if let Some(u) = target_uuid
            && let Some(idxs) = by_uuid.get(&u.to_ascii_lowercase())
        {
            candidate_indices.extend(idxs.iter().copied());
        }
        if !target_title.is_empty()
            && let Some(idxs) = by_title.get(&target_title)
        {
            candidate_indices.extend(idxs.iter().copied());
        }
        if candidate_indices.is_empty() {
            continue;
        }
        let Some((mut fresh, custom)) = read_library_metadata_for_cache(&db, library, id)? else {
            continue;
        };
        let target_authors = norm_authors(&fresh["authors"]);
        fresh["user_metadata"] = Value::Object(custom);
        for idx in candidate_indices {
            let rec = &mut records[idx];
            let rec_uuid = rec["uuid"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let matched_by_uuid = match (target_uuid, rec_uuid) {
                (Some(tu), Some(ru)) => {
                    if !tu.eq_ignore_ascii_case(ru) {
                        continue;
                    }
                    true
                }
                // Never match a UUID-less record solely by library-local `application_id`,
                // and never let a UUID-less library row overwrite a UUID-bound device record.
                (_, None) => {
                    if target_title.is_empty()
                        || norm(rec["title"].as_str().unwrap_or_default()) != target_title
                        || norm_authors(&rec["authors"]) != target_authors
                    {
                        continue;
                    }
                    false
                }
                (None, Some(_)) => continue,
            };
            let mut changed = false;
            if let (Some(dst), Some(src)) = (rec.as_object_mut(), fresh.as_object()) {
                for (k, v) in src {
                    if !matches!(
                        k.as_str(),
                        // A title or library-local ID match cannot establish identity.
                        "uuid" | "lpath" | "size" | "device_collections" | "path" | "mime"
                    ) && (matched_by_uuid || k != "application_id")
                    {
                        if dst.get(k) != Some(v) {
                            changed = true;
                        }
                        dst.insert(k.clone(), v.clone());
                    }
                }
            }
            if !only_if_changed || changed {
                updated += 1;
                if let Some(lpath) = rec["lpath"].as_str().filter(|s| !s.is_empty()) {
                    updated_paths.insert(crate::normalize_lpath(lpath));
                }
            }
        }
    }
    Ok((updated, updated_paths))
}

fn sync_mounted_cache_from_library(
    root: &Path,
    library: &Path,
    profile: &Profile,
) -> io::Result<usize> {
    if !library.join("metadata.db").is_file() {
        return Ok(0);
    }
    let library = library.canonicalize()?;
    let settings = config_file(&format!("device_drivers_{}.py.json", profile.config))?;
    let profile = profile.configured(&settings);
    let _lock = device_lock(root)?;
    let mut records = match metadata_cache_for(root, &profile) {
        Ok(records) => records,
        Err(err) if err.kind() == io::ErrorKind::InvalidData => {
            crate::diag::record(
                "folder",
                "on_connect_metadata_corrupt_cache",
                format_args!(
                    "driver={} err={}",
                    profile.config,
                    crate::diag::quote(&err.to_string())
                ),
            );
            return Ok(0);
        }
        Err(err) => return Err(err),
    };
    if records.is_empty() {
        return Ok(0);
    }
    let (updated, _) = apply_library_updates_to_records(&mut records, &library, None, true)?;
    if updated > 0 {
        save_json(&root.join(profile.mounted_cache()), &records)?;
        crate::diag::record(
            "folder",
            "on_connect_metadata_ok",
            format_args!("driver={} updated={updated}", profile.config),
        );
    }
    Ok(updated)
}

fn infer_sony_storage(root: &Path, profile: &Profile) -> Storage {
    if let Some(main) = &profile.main_storage
        && main.canonicalize().ok().as_deref() != Some(root)
    {
        return Storage::CardA;
    }
    if profile.config == "PRS505"
        && !root.join("database/cache/media.xml").exists()
        && root.join("Sony Reader/database/cache.xml").exists()
    {
        return Storage::CardA;
    }
    Storage::Main
}

pub fn update_mounted_metadata(
    root: &Path,
    library: &Path,
    profile: &Profile,
    book_ids: &[i64],
) -> io::Result<usize> {
    if book_ids.is_empty() {
        return Ok(0);
    }
    let root = check_root(root)?;
    let library = library.canonicalize()?;
    let settings = config_file(&format!("device_drivers_{}.py.json", profile.config))?;
    let profile = profile.configured(&settings);
    let sony_storage = matches!(profile.config.as_str(), "PRST1" | "PRS505")
        .then(|| infer_sony_storage(&root, &profile))
        .filter(|&storage| match profile.config.as_str() {
            "PRST1" => root.join("Sony_Reader/database/books.db").is_file(),
            "PRS505" => storage != Storage::Main || root.join("database/cache/media.xml").is_file(),
            _ => false,
        });
    let (updated, updated_paths, records) = {
        let _lock = device_lock(&root)?;
        let mut records = metadata_cache_for(&root, &profile)?;
        if records.is_empty() {
            return Ok(0);
        }
        let (updated, updated_paths) =
            apply_library_updates_to_records(&mut records, &library, Some(book_ids), false)?;
        // Defer saving metadata.calibre for Sony readers with a firmware index
        // until sony::sync_updated_metadata has read the pre-update cache and
        // derived previous collections for Calibre-sent books without `_rune_sony_collections`.
        if updated > 0 && sony_storage.is_none() {
            save_json(&root.join(profile.mounted_cache()), &records)?;
        }
        (updated, updated_paths, records)
    };
    if updated > 0
        && let Some(storage) = sony_storage
    {
        crate::sony::sync_updated_metadata(
            &root,
            &profile,
            storage,
            &library,
            &updated_paths,
            &records,
        )?;
    }
    crate::diag::record(
        "folder",
        "update_metadata_ok",
        format_args!(
            "driver={} requested={} updated={updated}",
            profile.config,
            book_ids.len(),
        ),
    );
    Ok(updated)
}

/// Stage the book and its model-specific companion files on the same volume.
/// If updating the device catalogue fails, rename the originals back in place.
pub fn remove_mounted(
    root: &Path,
    model: Option<&Profile>,
    storage: Storage,
    selected: &DeviceBook,
) -> io::Result<Vec<DeviceBook>> {
    if selected
        .kobo
        .as_ref()
        .is_some_and(|b| !b.sideloaded || !b.available_file)
    {
        return Err(io::Error::other(
            "This Kobo catalogue record is managed by the reader",
        ));
    }
    let folder = Profile::folder();
    let profile = model.unwrap_or(&folder);
    crate::diag::record(
        "folder",
        "remove_start",
        format_args!(
            "driver={} storage={storage:?} lpath={}",
            profile.config,
            crate::diag::quote(&selected.path),
        ),
    );
    let root = check_root(root)?;
    let _lock = device_lock(&root)?;
    let rel = Path::new(&selected.path);
    let books = mounted_books(&root, profile, storage)?;
    if !rel.components().all(|c| matches!(c, Component::Normal(_))) || !books.contains(selected) {
        return Err(io::Error::other(
            "The selected book is no longer on this reader",
        ));
    }
    let path = root.join(rel);
    if !fs::symlink_metadata(&path)?.file_type().is_file()
        || verify_no_symlinks_within(&root, &path).is_err()
    {
        return Err(io::Error::other("Select a file on the mounted reader"));
    }
    let mut targets = std::collections::BTreeSet::from([path.clone()]);
    // Drivers append companion extensions to both names. Book.mobi.apnx
    // can belong to Book.mobi or to Book.mobi.azw3 in the same directory.
    let shared = |prefix: &std::ffi::OsStr| {
        books.iter().any(|book| {
            let other = Path::new(&book.path);
            other != rel
                && other.parent() == rel.parent()
                && [other.file_stem(), other.file_name()]
                    .into_iter()
                    .flatten()
                    .any(|name| name.eq_ignore_ascii_case(prefix))
        })
    };
    let stem = rel.file_stem().unwrap();
    let shared_stem = shared(stem);
    if profile.config == "ALEX" {
        if !shared_stem {
            targets.insert(
                path.parent()
                    .unwrap()
                    .join("covers")
                    .join(stem)
                    .with_added_extension("png"),
            );
        }
    } else if !profile.delete_exts.is_empty() {
        let filename = rel.file_name().unwrap();
        for (prefix, in_use) in [(stem, shared_stem), (filename, shared(filename))] {
            if in_use {
                continue;
            }
            for ext in &profile.delete_exts {
                let mut name = prefix.to_owned();
                name.push(ext);
                targets.insert(path.with_file_name(name));
            }
        }
    }
    if profile.config == "KINDLE2" && storage == Storage::Main && !shared_stem {
        let mobi = crate::kindle::Mobi::read(&path).ok().flatten();
        let format = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if let Ok(Some(name)) = crate::kindle::cover_for(&path, format, mobi.as_ref()) {
            for dir in ["amazon-cover-bug", "system/thumbnails"] {
                targets.insert(root.join(dir).join(&name));
            }
        }
    }
    let plan = crate::model_removal::prepare(&root, profile, storage, &selected.path)
        .map_err(io::Error::other)?;
    let cache_path = root.join(profile.mounted_cache());
    targets.insert(cache_path.clone());
    targets.extend(plan.files.iter().cloned());
    targets.extend(plan.rewrites.iter().map(|(p, _)| p.clone()));
    let main = profile
        .main_storage
        .as_ref()
        .map(|p| p.canonicalize())
        .transpose()?;
    let selected_alias = alias_key(&root, &selected.path);
    let mut records = metadata_cache_for(&root, profile)?;
    records.retain(|r| {
        if let Some(p) = r["lpath"].as_str() {
            let norm = crate::normalize_lpath(p);
            if norm == selected.path {
                return false;
            }
            if let Some(target_alias) = &selected_alias
                && alias_key(&root, &norm).as_ref() == Some(target_alias)
            {
                return false;
            }
        }
        true
    });
    let mut cache = NamedTempFile::new_in(&root)?;
    serde_json::to_writer_pretty(&mut cache, &records)?;
    cache.as_file().sync_all()?;
    let stage = tempfile::Builder::new()
        .prefix(".bindery-remove-")
        .tempdir_in(&root)?
        .keep();
    let mut moved = Vec::new();
    let mut written = Vec::new();
    let mut main_stage = None;
    let edit = (|| -> io::Result<()> {
        for source in targets {
            let meta = match fs::symlink_metadata(&source) {
                Ok(m) => m,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            // Only Kindle sidecars are directories. Never recursively delete a
            // directory occupying a cache, thumbnail or bookmark file path.
            if !meta.is_file()
                && !(meta.is_dir()
                    && source
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("sdr"))
                    && profile.delete_exts.iter().any(|ext| ext == ".sdr"))
            {
                return Err(io::Error::other("Unexpected reader companion file type"));
            }
            let containing_root = if source.starts_with(&root) {
                Some(root.as_path())
            } else {
                main.as_deref().filter(|p| source.starts_with(p))
            };
            if meta.file_type().is_symlink()
                || containing_root
                    .is_none_or(|base| verify_no_symlinks_within(base, &source).is_err())
            {
                return Err(io::Error::other(
                    "A reader companion file points outside the selected location",
                ));
            }
            let staging = if source.starts_with(&root) {
                &stage
            } else {
                if main_stage.is_none() {
                    main_stage = Some(
                        tempfile::Builder::new()
                            .prefix(".bindery-remove-")
                            .tempdir_in(main.as_ref().unwrap())?
                            .keep(),
                    );
                }
                main_stage.as_ref().unwrap()
            };
            let temp = staging.join(moved.len().to_string());
            fs::rename(&source, &temp)?;
            moved.push((temp, source));
        }
        for (file, body) in &plan.rewrites {
            crate::kindle::write_at(file, body.as_bytes())?;
            written.push(file.clone());
        }
        cache.persist(&cache_path)?;
        written.push(cache_path);
        plan.commit()
    })();
    if let Err(e) = edit {
        crate::diag::record(
            "folder",
            "remove_rollback",
            format_args!(
                "driver={} storage={storage:?} lpath={} err={}",
                profile.config,
                crate::diag::quote(&selected.path),
                crate::diag::quote(&e.to_string()),
            ),
        );
        let e = undo_removal(e, written, moved);
        if let Some(s) = main_stage {
            let _ = fs::remove_dir(s);
        }
        let _ = fs::remove_dir(&stage);
        return Err(e);
    }
    fs::remove_dir_all(stage)?;
    if let Some(s) = main_stage {
        fs::remove_dir_all(s)?;
    }
    if profile.supports_subdirs {
        let settings = config_file(&format!("device_drivers_{}.py.json", profile.config))
            .unwrap_or(Value::Null);
        let configured = profile.configured(&settings);
        let mut protected = HashSet::new();
        let mut protected_ids = HashSet::new();
        for dir in configured.dirs(storage).iter().filter(|d| !d.is_empty()) {
            let mut cur = root.join(dir);
            while cur != root && cur.starts_with(&root) {
                if let Some(id) = file_id(&cur) {
                    protected_ids.insert(id);
                }
                protected.insert(cur.clone());
                let Some(parent) = cur.parent() else {
                    break;
                };
                cur = parent.to_path_buf();
            }
        }
        let mut next = path.parent();
        while let Some(d) = next {
            if d == root
                || protected.contains(d)
                || file_id(d).is_some_and(|id| protected_ids.contains(&id))
                || fs::remove_dir(d).is_err()
            {
                break;
            }
            next = d.parent();
        }
    }
    crate::diag::record(
        "folder",
        "remove_ok",
        format_args!(
            "driver={} storage={storage:?} lpath={}",
            profile.config,
            crate::diag::quote(&selected.path),
        ),
    );
    mounted_books(&root, profile, storage)
}

fn undo_removal(
    mut error: io::Error,
    written: Vec<PathBuf>,
    moved: Vec<(PathBuf, PathBuf)>,
) -> io::Error {
    for file in written {
        error = undo_transfer(error, None, &file);
    }
    for (backup, target) in moved.into_iter().rev() {
        // A reader can recreate a path while its catalogue is being updated.
        let restore = match fs::symlink_metadata(&target) {
            Ok(_) => Err(io::Error::from(io::ErrorKind::AlreadyExists)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => fs::rename(&backup, &target),
            Err(e) => Err(e),
        };
        if let Err(e) = restore {
            error = io::Error::new(
                error.kind(),
                format!(
                    "{error} Could not restore {} from {}. {e}",
                    target.display(),
                    backup.display()
                ),
            );
        }
    }
    error
}

pub fn send_to_folder(root: &Path, library: &Path, id: i64) -> io::Result<DeviceBook> {
    send_mounted(root, library, id, &Profile::folder(), Storage::Main)
}

// Return whether an existing file is authorized for replacement.
fn resolve_send_name(
    root: &Path,
    mut name: String,
    uuid: Option<&str>,
    records: &[Value],
) -> io::Result<(String, bool)> {
    let target = root.join(&name);
    if !target.try_exists()? {
        return Ok((name, false));
    }
    let target_alias = alias_key(root, &name);
    let mut matched = false;
    for record in records {
        let Some(raw_path) = record["lpath"].as_str() else {
            continue;
        };
        let path = crate::normalize_lpath(raw_path);
        if path != name {
            // Preserve the spelling of existing files on case-insensitive or
            // normalization-insensitive readers without following any symlinks.
            if target_alias.is_none() || alias_key(root, &path) != target_alias {
                continue;
            }
            name = path;
        }
        crate::require_same_book(&name, uuid, record["uuid"].as_str())?;
        matched = true;
    }
    if !matched {
        crate::require_same_book(&name, uuid, None)?;
    }
    Ok((name, true))
}

// Keep calibre's free-space reserve even while staging a replacement.
pub(super) fn check_space(available: u64, needed: u64, main: bool) -> io::Result<()> {
    let reserve = if main { 2 } else { 1 } * 1024 * 1024;
    if available < reserve || needed > available - reserve {
        return Err(io::Error::new(
            io::ErrorKind::StorageFull,
            if main {
                "Not enough space in the reader’s main memory."
            } else {
                "Not enough space on the reader’s storage card."
            },
        ));
    }
    Ok(())
}

// Like USBMS.put_file, restart a failed copy once. Only truncate our staging file.
fn copy_payload(source: &mut (impl io::Read + Seek), target: &mut File) -> io::Result<u64> {
    match io::copy(source, target) {
        Ok(size) => Ok(size),
        Err(_) => {
            std::thread::sleep(std::time::Duration::from_millis(200));
            source.rewind()?;
            target.rewind()?;
            target.set_len(0)?;
            io::copy(source, target)
        }
    }
}

fn transfer_backup(path: &Path, dir: &Path) -> io::Result<NamedTempFile> {
    let mut backup = tempfile::Builder::new()
        .prefix(".bindery-restore-")
        .tempfile_in(dir)?;
    let mut src = File::open(path)?;
    io::copy(&mut src, backup.as_file_mut())?;
    backup.as_file().sync_all()?;
    Ok(backup)
}

fn undo_transfer(error: io::Error, backup: Option<NamedTempFile>, target: &Path) -> io::Error {
    if let Some(backup) = backup {
        if let Err(mut failed) = backup.persist(target) {
            // PersistError owns the old file. Dropping it normally deletes the
            // only remaining copy if the reader cannot complete the rollback.
            failed.file.disable_cleanup(true);
            return io::Error::new(
                error.kind(),
                format!(
                    "{error} Could not restore {}. The backup is at {}. {}",
                    target.display(),
                    failed.file.path().display(),
                    failed.error
                ),
            );
        }
    } else if let Err(e) = fs::remove_file(target)
        && e.kind() != io::ErrorKind::NotFound
    {
        return io::Error::new(
            error.kind(),
            format!(
                "{error} Could not remove the new file {}. {e}",
                target.display()
            ),
        );
    }
    error
}

/// Create the `NOOK/<subdir>` directory inside `root` without following any symlinks.
/// Mirrors Calibre's `NOOK_COLOR.post_open_callback` fallback to `"NOOK"` when the
/// subdirectory cannot be created inside an existing non-symlink `NOOK` directory.
fn ensure_nook_color_dir<'a>(root: &Path, directory: &'a str) -> io::Result<&'a str> {
    let Some(sub) = directory.strip_prefix("NOOK/") else {
        return Ok(directory);
    };
    let nook = root.join("NOOK");
    match fs::symlink_metadata(&nook) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Refusing to follow symlink on reader",
            ));
        }
        Ok(meta) if !meta.file_type().is_dir() => return Ok(directory),
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if fs::create_dir(&nook).is_err() {
                return Ok(directory);
            }
        }
        Err(e) => return Err(e),
    }
    let safe_nook = verify_no_symlinks_within(root, &nook)?;
    let target = safe_nook.join(sub);
    match fs::symlink_metadata(&target) {
        Ok(meta) if meta.file_type().is_symlink() => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Refusing to follow symlink on reader",
        )),
        Ok(meta) if meta.file_type().is_dir() => {
            verify_no_symlinks_within(root, &target)?;
            Ok(directory)
        }
        Ok(_) => Ok("NOOK"),
        Err(e) if e.kind() == io::ErrorKind::NotFound => match fs::create_dir(&target) {
            Ok(()) => {
                verify_no_symlinks_within(root, &target)?;
                Ok(directory)
            }
            Err(_) => Ok("NOOK"),
        },
        Err(_) => Ok("NOOK"),
    }
}

fn is_noclobber_unsupported(err: &io::Error) -> bool {
    if matches!(
        err.kind(),
        io::ErrorKind::Unsupported | io::ErrorKind::PermissionDenied | io::ErrorKind::InvalidInput
    ) {
        return true;
    }
    // On macOS, ENOTSUP (errno 45) is distinct from EOPNOTSUPP (102) and maps to
    // ErrorKind::Uncategorized in std; msdosfs and exfat return ENOTSUP for
    // hard_link / RENAME_EXCL inside tempfile::NamedTempFile::persist_noclobber.
    #[cfg(target_os = "macos")]
    if err.raw_os_error() == Some(45) {
        return true;
    }
    false
}

pub fn send_mounted(
    root: &Path,
    library: &Path,
    id: i64,
    profile: &Profile,
    storage: Storage,
) -> io::Result<DeviceBook> {
    let root = check_root(root)?;
    let library = library.canonicalize()?;
    if root.starts_with(&library) || library.starts_with(&root) {
        return Err(io::Error::other(
            "Library and device directories must be separate",
        ));
    }
    let settings = config_file(&format!("device_drivers_{}.py.json", profile.config))?;
    let formats = profile.formats_from(&settings);
    let mut book = if crate::kindle::newer(&profile.config) {
        TransferBook::from_library_with_apnx(
            &library,
            id,
            &formats,
            &settings["extra_customization"],
        )?
    } else {
        TransferBook::from_library(&library, id, &formats)?
    };
    let profile = profile.configured(&settings);
    crate::diag::record(
        "folder",
        "send_start",
        format_args!(
            "driver={} storage={storage:?} id={id} fmt={} title={}",
            profile.config,
            book.format,
            crate::diag::quote(book.metadata["title"].as_str().unwrap_or("Unknown")),
        ),
    );
    let library_cover = book.file.with_file_name("cover.jpg");
    let mut directory = profile
        .dirs(storage)
        .iter()
        .find(|d| root.join(d).is_dir())
        .or_else(|| profile.dirs(storage).first())
        .map(String::as_str)
        .unwrap_or_default();
    if profile.config == "NOOK_COLOR"
        && storage == Storage::Main
        && profile.usb_product >= 0x0b
        && directory.starts_with("NOOK/")
    {
        directory = ensure_nook_color_dir(&root, directory)?;
    }
    let destination = if directory.is_empty() {
        root.clone()
    } else {
        root.join(directory)
    };
    let mut name = profile.unfitted_name(&book, &settings)?;
    let converted = if profile.config == "KOBOTOUCH" {
        let main = if storage == Storage::Main {
            Some(root.as_path())
        } else {
            profile.main_storage.as_deref()
        };
        crate::kobo_send::prepare(main, profile.usb_product, &settings, &book, &book.file)?
    } else {
        None
    };
    let prepared = if let Some(copy) = &converted {
        crate::diag::record(
            "kobo",
            "prepare_ok",
            format_args!(
                "driver={} src_fmt={} kepub={}",
                profile.config, book.format, copy.kepub,
            ),
        );
        if copy.kepub {
            if name.len() >= 5 && name.as_bytes()[name.len() - 5..].eq_ignore_ascii_case(b".epub") {
                name.truncate(name.len() - 5);
            }
            name.push_str(".kepub.epub");
        }
        // Apply library/plugboard metadata and cover to the ebook-rs output.
        let pb_format = if (copy.kepub || book.format == "kepub")
            && has_any_plugboard(
                &book.plugboards,
                "kepub",
                profile.plugboard_device(&book.plugboards, "kepub"),
            ) {
            "kepub"
        } else {
            "epub"
        };
        let pb_dev = profile.plugboard_device(&book.plugboards, pb_format);
        let mut out_book = book.clone();
        out_book.file = copy.file();
        if copy.kepub {
            out_book.format = "kepub".into();
        }
        out_book.prepared_for_format_with_cover(pb_dev, pb_format, &library_cover)?
    } else {
        let pb_format = if profile.kobo()
            && book.format.eq_ignore_ascii_case("kepub")
            && !has_any_plugboard(
                &book.plugboards,
                "kepub",
                profile.plugboard_device(&book.plugboards, "kepub"),
            ) {
            "epub"
        } else {
            book.format.as_str()
        };
        let pb_device = profile
            .plugboard_device(&book.plugboards, pb_format)
            .to_owned();
        book.prepared_for_format_with_cover(&pb_device, pb_format, &library_cover)?
    };
    // The Sony index has its own plugboard. Evaluate it against the original
    // library metadata, independently of the embedded format's plugboard.
    let sony_incoming = if matches!(profile.config.as_str(), "PRST1" | "PRS505") {
        let device_db = book.plugboarded(&profile.config, "device_db")?;
        Some((book.metadata.clone(), device_db))
    } else {
        None
    };
    // Keep unmodified library metadata for metadata.calibre (plugboards apply
    // only to the embedded file copy and Sony/Kobo device databases).
    book.metadata["user_metadata"] = Value::Object(book.template_fields.clone());
    // The final suffix may have changed to .kepub.epub during conversion.
    name = profile.fit_name_in(&name, &destination)?;
    if !directory.is_empty() {
        name = format!("{directory}/{name}");
    }
    let rel = Path::new(&name);
    if !rel.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(io::Error::other("Invalid relative device path"));
    }
    if profile.config == "PRS505" {
        crate::sony::coordinate_ids(&root, &profile, storage)?;
    }
    let _lock = device_lock(&root)?;
    let mut records = metadata_cache_for(&root, &profile)?;
    let mut dest = root.clone();
    for c in rel.parent().unwrap_or(Path::new("")).components() {
        let Component::Normal(c) = c else {
            return Err(io::Error::other("Unsafe device path"));
        };
        dest.push(c);
        match fs::symlink_metadata(&dest) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Refusing to follow symlink on reader",
                ));
            }
            Ok(meta) if !meta.file_type().is_dir() => {
                return Err(io::Error::other(
                    "Reader destination path is not a directory",
                ));
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => fs::create_dir(&dest)?,
            Err(e) => return Err(e),
        }
        dest = dest.canonicalize()?;
        if !dest.starts_with(&root) {
            return Err(io::Error::other(
                "Device path points outside the mounted folder",
            ));
        }
    }
    let rel_parent = dest
        .strip_prefix(&root)
        .map_err(|_| io::Error::other("Device path points outside the mounted folder"))?;
    let leaf = rel
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| io::Error::other("Invalid relative device path"))?;
    let mut parts = Vec::new();
    for c in rel_parent.components() {
        let Component::Normal(part) = c else {
            return Err(io::Error::other("Unsafe device path"));
        };
        parts.push(
            part.to_str()
                .ok_or_else(|| io::Error::other("Invalid relative device path"))?,
        );
    }
    parts.push(leaf);
    let name = parts.join("/");
    let (name, replace) = resolve_send_name(&root, name, book.metadata["uuid"].as_str(), &records)?;
    let rel = Path::new(&name);
    let mut file = NamedTempFile::new_in(&dest)?;
    let mut source = File::open(&prepared.path)?;
    let size = source.metadata()?.len();
    let target = root.join(rel);
    let backup = if replace {
        let meta = fs::symlink_metadata(&target)?;
        if meta.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Refusing to overwrite a symlink on the reader",
            ));
        }
        meta.len()
    } else {
        0
    };
    let cache_path = root.join(profile.mounted_cache());
    let existing_cache_len = match fs::symlink_metadata(&cache_path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Refusing to overwrite a symlink metadata cache on the reader",
            ));
        }
        Ok(meta) if meta.file_type().is_file() => meta.len(),
        Ok(_) => 0,
        Err(e) if e.kind() == io::ErrorKind::NotFound => 0,
        Err(e) => return Err(e),
    };
    let cache_overhead = if sony_incoming.is_some() {
        existing_cache_len.saturating_mul(2)
    } else {
        existing_cache_len
    };
    check_space(
        fs2::available_space(&dest)?,
        size.saturating_add(backup).saturating_add(cache_overhead),
        storage == Storage::Main,
    )?;
    book.metadata["size"] = json!(size);
    if copy_payload(&mut source, file.as_file_mut())? != size {
        return Err(io::Error::other("Book size changed during transfer"));
    }
    file.as_file().sync_all()?;
    book.metadata["lpath"] = json!(name);
    let record = DeviceBook::from_metadata(&book.metadata)?;
    let sony_plan = if let Some((ref library_meta, ref device_db)) = sony_incoming {
        Some(crate::sony::plan(
            &root,
            &profile,
            storage,
            &settings,
            Some(&library),
            &mut records,
            crate::sony::Incoming {
                cached: &book.metadata,
                library: library_meta,
                device_db,
            },
        )?)
    } else {
        records.retain(|v| {
            v["lpath"]
                .as_str()
                .is_none_or(|p| crate::normalize_lpath(p) != name)
        });
        None
    };
    // These two scalar inputs are only used to choose Kindle page offsets.
    // Device metadata caches encode custom fields separately in user_metadata.
    let apnx_book =
        (crate::kindle::newer(&profile.config) && storage == Storage::Main).then(|| book.clone());
    if crate::kindle::newer(&profile.config)
        && let Some(fields) = book.metadata.as_object_mut()
    {
        for key in [2, 3]
            .into_iter()
            .filter_map(|i| settings["extra_customization"][i].as_str())
            .filter(|s| s.starts_with('#'))
        {
            fields.remove(key);
        }
    }
    if sony_plan.is_none() {
        records.push(book.metadata.clone());
    }
    let mut cache = NamedTempFile::new_in(&root)?;
    serde_json::to_writer_pretty(&mut cache, &records)?;
    cache.flush()?;
    cache.as_file().sync_all()?;
    let previous = match fs::symlink_metadata(&target) {
        Ok(_) if !replace => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("Skipped {name}. A file appeared on the reader during the transfer."),
            ));
        }
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Refusing to overwrite a symlink on the reader",
                ));
            }
            Some(transfer_backup(&target, &dest)?)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let previous_cache = match fs::symlink_metadata(&cache_path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Refusing to overwrite a symlink metadata cache on the reader",
            ));
        }
        Ok(meta) if meta.file_type().is_file() && sony_plan.is_some() => {
            Some(transfer_backup(&cache_path, &root)?)
        }
        Ok(_) => None,
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    if previous.is_some() {
        file.persist(&target)?;
    } else {
        match file.persist_noclobber(&target) {
            Ok(_) => {}
            // FAT32/exFAT USB readers return ENOTSUP (errno 45 on macOS msdosfs/exfat,
            // mapped to ErrorKind::Uncategorized by std) or fall back to EPERM hard_link
            // (Linux vfat/exfat) on RENAME_EXCL/RENAME_NOREPLACE. Re-verify non-existence
            // under the exclusive device_lock and persist via rename.
            Err(e) if is_noclobber_unsupported(&e.error) => {
                crate::diag::record(
                    "folder",
                    "stage_fallback",
                    format_args!(
                        "driver={} kind={:?} raw={:?} lpath={}",
                        profile.config,
                        e.error.kind(),
                        e.error.raw_os_error(),
                        crate::diag::quote(&name),
                    ),
                );
                match fs::symlink_metadata(&target) {
                    Err(meta_err) if meta_err.kind() == io::ErrorKind::NotFound => {
                        e.file.persist(&target)?;
                    }
                    Ok(_) => {
                        return Err(io::Error::new(
                            io::ErrorKind::AlreadyExists,
                            format!(
                                "Skipped {name}. A file appeared on the reader during the transfer."
                            ),
                        ));
                    }
                    Err(meta_err) => return Err(meta_err),
                }
            }
            Err(e) => return Err(e.into()),
        }
    }
    if let Err(e) = cache.persist(&cache_path) {
        crate::diag::record(
            "folder",
            "send_rollback",
            format_args!(
                "driver={} stage=cache lpath={} err={}",
                profile.config,
                crate::diag::quote(&name),
                crate::diag::quote(&e.error.to_string()),
            ),
        );
        return Err(undo_transfer(e.error, previous, &target));
    }
    if let (Some(plan), Some((_, fields))) = (&sony_plan, sony_incoming) {
        for key in ["title", "title_sort", "authors", "author_sort"] {
            book.metadata[key] = fields[key].clone();
        }
        let index = if profile.config == "PRST1" {
            crate::sony::t1(&root, rel, storage, &book, &settings, plan)
        } else {
            crate::sony::xml_send(
                &root,
                profile.main_storage.as_deref(),
                rel,
                storage,
                &book,
                &settings,
                plan,
            )
        };
        if let Err(e) = index {
            crate::diag::record(
                "sony",
                "send_rollback",
                format_args!(
                    "driver={} lpath={} err={}",
                    profile.config,
                    crate::diag::quote(&name),
                    crate::diag::quote(&e.to_string()),
                ),
            );
            let e = undo_transfer(e, previous, &target);
            return Err(undo_transfer(e, previous_cache, &cache_path));
        }
    }
    if let Err(err) = update_driveinfo(&root, &profile, storage, Some(&library), None) {
        crate::diag::record(
            "folder",
            "driveinfo_err",
            format_args!(
                "driver={} storage={storage:?} err={}",
                profile.config,
                crate::diag::quote(&err.to_string()),
            ),
        );
    }
    if let Some(apnx_book) = &apnx_book
        && let Err(err) = crate::kindle::upload(
            &root,
            &profile.config,
            profile.usb_product,
            rel,
            apnx_book,
            &target,
            &settings,
        )
    {
        crate::diag::record(
            "kindle",
            "sidecar_err",
            format_args!(
                "driver={} lpath={} err={}",
                profile.config,
                crate::diag::quote(&name),
                crate::diag::quote(&err.to_string()),
            ),
        );
    }
    if let Err(err) = crate::reader_covers::write(&root, rel, &book, &profile.config) {
        crate::diag::record(
            "folder",
            "cover_err",
            format_args!(
                "driver={} lpath={} err={}",
                profile.config,
                crate::diag::quote(&name),
                crate::diag::quote(&err.to_string()),
            ),
        );
    }
    if profile.kobo()
        && let Err(err) =
            crate::kobo_covers::write(&root, rel, &profile, storage, &library_cover, &settings)
    {
        // Stock treats a cover-cache failure as optional after delivering the book.
        crate::diag::record(
            "kobo",
            "cover_err",
            format_args!(
                "driver={} lpath={} err={}",
                profile.config,
                crate::diag::quote(&name),
                crate::diag::quote(&err.to_string()),
            ),
        );
    }
    if profile.config == "KOBOTOUCH"
        && let Err(err) = crate::kobo_send::after_send(
            &root,
            rel,
            &profile,
            storage,
            book.metadata["size"].as_u64().unwrap_or_default(),
            &settings,
        )
    {
        crate::diag::record(
            "kobo",
            "after_send_err",
            format_args!(
                "driver={} lpath={} err={}",
                profile.config,
                crate::diag::quote(&name),
                crate::diag::quote(&err.to_string()),
            ),
        );
    }
    drop(converted);
    if profile.kobo() && settings["manage_collections"] != false {
        let main = if storage == Storage::Main {
            Some(root.as_path())
        } else {
            profile.main_storage.as_deref()
        };
        if let Some(main) = main {
            crate::kobo_shelves::after_send(main, &profile, &library, &record, storage).map_err(
                |error| {
                    crate::diag::record(
                        "kobo",
                        "shelves_after_send_err",
                        format_args!(
                            "driver={} lpath={} err={}",
                            profile.config,
                            crate::diag::quote(&name),
                            crate::diag::quote(&error.to_string()),
                        ),
                    );
                    io::Error::other(format!("Book sent. Kobo collection update failed. {error}"))
                },
            )?;
        }
    }
    crate::diag::record(
        "folder",
        "send_ok",
        format_args!(
            "driver={} storage={storage:?} lpath={} bytes={size} replace={replace}",
            profile.config,
            crate::diag::quote(&name),
        ),
    );
    Ok(record)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DriverPreferences {
    config: String,
    pub format_map: Vec<String>,
    pub save_template: String,
    pub use_subdirs: bool,
    pub supports_subdirs: bool,
}

fn requires_metadata(config: &str) -> bool {
    matches!(config, "PRS505" | "PRST1" | "SMART_DEVICE_APP")
}

impl DriverPreferences {
    pub fn save(&self) -> io::Result<()> {
        let mut seen = std::collections::BTreeSet::new();
        let formats: Vec<String> = self
            .format_map
            .iter()
            .map(|f| f.trim().to_ascii_lowercase())
            .filter(|f| !f.is_empty() && seen.insert(f.clone()))
            .collect();
        if formats.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Choose at least one accepted format.",
            ));
        }
        let template = self.save_template.trim();
        if template.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Save template cannot be empty.",
            ));
        }
        let name = format!("device_drivers_{}.py.json", self.config);
        edit_config_json(&name, |obj| {
            let save_to_disk = config_file("save_to_disk.py.json").unwrap_or(Value::Null);
            let global_template = save_to_disk["send_template"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let had_driver_template = obj
                .get("save_template")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());
            obj.insert("format_map".into(), serde_json::json!(formats));
            if had_driver_template || global_template != Some(template) {
                obj.insert("save_template".into(), Value::from(template));
            }
            if self.supports_subdirs {
                obj.insert("use_subdirs".into(), Value::Bool(self.use_subdirs));
            }
            Ok(())
        })
    }
}

fn driver_config_lock(dir: &Path) -> io::Result<File> {
    bindery_catalogue::preferences::acquire_path_lock("driver", dir)
}

pub(crate) fn dest_parent(path: &Path) -> io::Result<&Path> {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => Ok(p),
        Some(_) => Ok(Path::new(".")),
        None => Err(io::Error::other("Select a destination file")),
    }
}

pub(crate) fn edit_config_json(
    name: &str,
    edit: impl FnOnce(&mut serde_json::Map<String, Value>) -> io::Result<()>,
) -> io::Result<()> {
    let dir = bindery_catalogue::preferences::config_dir()
        .ok_or_else(|| io::Error::other("No Bindery settings directory"))?;
    let _lock = driver_config_lock(&dir)?;
    let mut settings = config_file(name)?;
    if settings.is_null() {
        settings = serde_json::json!({});
    }
    let obj = settings
        .as_object_mut()
        .ok_or_else(|| io::Error::other(format!("Invalid settings in {name}")))?;
    edit(obj)?;
    save_json(&dir.join(name), &settings)
}

pub(crate) fn read_json<T: serde::de::DeserializeOwned + Default>(path: &Path) -> io::Result<T> {
    match fs::read(path) {
        Ok(b) => {
            let slice = strip_utf8_bom(&b);
            if slice.iter().all(u8::is_ascii_whitespace) {
                Ok(T::default())
            } else {
                serde_json::from_slice(slice).map_err(io::Error::other)
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e),
    }
}

pub(crate) fn save_json(path: &Path, data: &impl Serialize) -> io::Result<()> {
    let dir = dest_parent(path)?;
    fs::create_dir_all(dir)?;
    let mut tmp = NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(&mut tmp, data)?;
    tmp.flush()?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}
pub fn config_file(name: &str) -> io::Result<Value> {
    let Some(dir) = bindery_catalogue::preferences::config_dir() else {
        return Ok(Value::Null);
    };
    let read_one = |path: PathBuf| -> io::Result<Option<Value>> {
        match fs::read(path) {
            Ok(v) => {
                let slice = strip_utf8_bom(&v);
                if slice.iter().all(u8::is_ascii_whitespace) {
                    return Ok(Some(Value::Object(serde_json::Map::new())));
                }
                let mut value = serde_json::from_slice(slice).map_err(io::Error::other)?;
                if name == "device_drivers_KOBOTOUCH.py.json" {
                    crate::kobo_catalogue::migrate_options(&mut value);
                }
                Ok(Some(value))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    };
    if let Some(val) = read_one(dir.join(name))? {
        return Ok(val);
    }
    // Bindery's locks and search index can create its directory before any
    // settings exist. Inherit the entire SmartDevice profile (including its
    // password and bind address) until the user saves a local override.
    if name == crate::wireless::preferences::FILE
        && std::env::var_os("BINDERY_CONFIG_DIRECTORY").is_none_or(|p| p.is_empty())
        && let Some(calibre) = bindery_catalogue::preferences::detected_calibre_config_dir()
        && calibre != dir
    {
        return Ok(read_one(calibre.join(name))?.unwrap_or(Value::Null));
    }
    let fallback = match name {
        "device_drivers_FOLDER_DEVICE_FOR_CONFIG.py.json" => {
            Some("device_drivers_FOLDER_DEVICE.py.json")
        }
        "device_drivers_KOBOTOUCH.py.json" => Some("device_drivers_KOBOTOUCHEXTENDED.py.json"),
        _ => None,
    };
    if let Some(alt) = fallback
        && let Some(val) = read_one(dir.join(alt))?
    {
        return Ok(val);
    }
    Ok(Value::Null)
}

#[cfg(test)]
pub(crate) fn run_in_isolated_config(test_name: &str, env_var: &str, body: impl FnOnce(&Path)) {
    if std::env::var_os(env_var).is_none() {
        let cfg = tempfile::tempdir().unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test_name, "--nocapture"])
            .env(env_var, "1")
            .env("BINDERY_CONFIG_DIRECTORY", cfg.path())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let cfg = bindery_catalogue::preferences::config_dir().unwrap();
    fs::create_dir_all(&cfg).unwrap();
    body(&cfg);
}

#[cfg(test)]
mod driver_prefs_tests {
    use super::*;

    #[test]
    fn removal_rollback_reports_a_conflict_and_restores_the_other_files() {
        let dir = tempfile::tempdir().unwrap();
        let book = dir.path().join("book.epub");
        let cache = dir.path().join("metadata.calibre");
        let saved_book = dir.path().join("0");
        let saved_cache = dir.path().join("1");
        fs::write(&saved_book, b"original book").unwrap();
        fs::write(&book, b"new book").unwrap();
        fs::write(&saved_cache, b"original cache").unwrap();
        fs::write(&cache, b"failed edit").unwrap();
        let error = undo_removal(
            io::Error::other("Commit failed."),
            vec![cache.clone()],
            vec![
                (saved_cache, cache.clone()),
                (saved_book.clone(), book.clone()),
            ],
        );
        assert!(error.to_string().contains("Commit failed."));
        assert!(
            error
                .to_string()
                .contains(&saved_book.display().to_string())
        );
        assert_eq!(fs::read(book).unwrap(), b"new book");
        assert_eq!(fs::read(saved_book).unwrap(), b"original book");
        assert_eq!(fs::read(cache).unwrap(), b"original cache");
    }

    #[test]
    fn failed_transfer_rollback_keeps_and_reports_the_old_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book.epub");
        fs::write(&path, b"previous edition").unwrap();
        let backup = transfer_backup(&path, dir.path()).unwrap();
        let saved_path = backup.path().to_owned();
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        let error = undo_transfer(io::Error::other("Cache failed."), Some(backup), &path);
        assert!(error.to_string().contains("Cache failed."));
        assert!(
            error
                .to_string()
                .contains(&saved_path.display().to_string())
        );
        assert_eq!(fs::read(saved_path).unwrap(), b"previous edition");
        assert!(path.is_dir());
    }

    #[test]
    fn failed_copy_restarts_without_a_partial_prefix_or_tail() {
        struct InterruptedSource(bool);
        impl io::Read for InterruptedSource {
            fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
                if self.0 {
                    return Err(io::Error::other("reader disconnected"));
                }
                self.0 = true;
                out[0] = b'x';
                Ok(1)
            }
        }
        impl Seek for InterruptedSource {
            fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
                assert_eq!(pos, io::SeekFrom::Start(0));
                Ok(0)
            }
        }
        let mut target = tempfile::tempfile().unwrap();
        assert!(copy_payload(&mut InterruptedSource(false), &mut target).is_err());
        assert_eq!(target.metadata().unwrap().len(), 0);
    }

    #[test]
    fn flat_card_scans_include_the_upload_folder_but_skip_unrelated_directories() {
        for (model, ext) in [("COBY", "epub"), ("EX124G", "mobi")] {
            let profile = crate::DRIVERS
                .iter()
                .filter_map(|d| d.profile.as_ref())
                .find(|p| p.config == model)
                .unwrap();
            let dir = tempfile::tempdir().unwrap();
            for folder in ["", "eBooks", "other"] {
                let dest = dir.path().join(folder);
                fs::create_dir_all(&dest).unwrap();
                fs::write(dest.join(format!("Book.{ext}")), b"book").unwrap();
            }
            let books = mounted_books(dir.path(), profile, Storage::CardA).unwrap();
            assert_eq!(books.len(), 2, "{model}");
            assert!(books.iter().any(|b| b.path == format!("eBooks/Book.{ext}")));
            assert!(books.iter().any(|b| b.path == format!("Book.{ext}")));
        }
    }

    #[test]
    fn overlapping_scan_directories_return_one_book() {
        let mut profile = Profile::folder();
        profile.scan_root = false;
        profile.scan_main = vec![String::new(), "Books".into()];
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("Books")).unwrap();
        fs::write(dir.path().join("Books/title.txt"), "Hello").unwrap();
        let books = mounted_books(dir.path(), &profile, Storage::Main).unwrap();
        assert_eq!(books.len(), 1);
    }

    #[test]
    fn mounted_space_check_keeps_main_and_card_reserves() {
        for (slot, reserve) in [
            (Storage::Main, 2 << 20),
            (Storage::CardA, 1 << 20),
            (Storage::CardB, 1 << 20),
        ] {
            let main = slot == Storage::Main;
            assert!(check_space(reserve + 100, 100, main).is_ok());
            let err = check_space(reserve + 99, 100, main).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::StorageFull);
            assert!(
                err.to_string()
                    .contains(if main { "memory" } else { "card" })
            );
            assert!(check_space(0, u64::MAX, main).is_err());
        }
    }

    #[test]
    fn kindle_wireless_filename_fallback_also_applies_to_mobi() {
        let dir = tempfile::tempdir().unwrap();
        let name = "Harbour-asin_B012345678-type_EBOK-v_1.mobi";
        let file = dir.path().join(name);
        std::fs::write(&file, b"missing metadata").unwrap();
        let scanned = scan_book(&file, dir.path(), "KINDLE2", name.into());
        assert_eq!(scanned.title, "Harbour");
        assert_eq!(scanned.path, name);
        assert_ne!(
            scan_book(&file, dir.path(), "ANDROID", name.into()).title,
            "Harbour"
        );
    }

    #[test]
    fn usb_model_names_do_not_change_registry_defaults() {
        for (model, vendor, product, expected) in [
            ("WAYTEQ", 0x05e8, 0x0726, "SPC Dickens"),
            ("TOLINO", 0, 0x6053, "tolino epos"),
            ("TOLINO", 0, 0x8000, "tolino vision 6"),
        ] {
            let original = crate::DRIVERS
                .iter()
                .filter_map(|d| d.profile.as_ref())
                .find(|p| p.config == model)
                .unwrap();
            let mut detected = original.clone();
            detected.configure_usb(vendor, product, 0);
            assert_eq!(detected.gui_name, expected);
            assert_ne!(original.gui_name, expected);
        }
    }

    #[test]
    fn android_card_b_uses_root_even_with_custom_card_a() {
        let android = crate::DRIVERS
            .iter()
            .filter_map(|d| d.profile.as_ref())
            .find(|p| p.config == "ANDROID")
            .unwrap();
        let profile =
            android.configured(&serde_json::json!({"extra_customization":["Books","Card Books"]}));
        assert_eq!(profile.dirs(Storage::CardA), ["Card Books"]);
        assert_eq!(profile.dirs(Storage::CardB), [""]);
        let profile = android.configured(
            &serde_json::json!({"extra_customization":[["eBooks/import","Books"],["Card, Books"]]}),
        );
        assert_eq!(profile.main, ["eBooks/import", "Books"]);
        assert_eq!(profile.scan_main, ["eBooks", "Books"]);
        assert_eq!(profile.card_a, ["Card, Books"]);
    }

    #[test]
    fn driver_preferences_roundtrip_preserves_extra_customization() {
        run_in_isolated_config(
            "folder::driver_prefs_tests::driver_preferences_roundtrip_preserves_extra_customization",
            "BINDERY_DRIVER_PREFS_ROUNDTRIP_CHILD",
            |dir| {
                let legacy_file = dir.join("device_drivers_FOLDER_DEVICE.py.json");
                fs::write(
                    &legacy_file,
                    r#"{"extra_customization": ["preserve-me", true], "read_metadata": false, "use_subdirs": false}"#,
                )
                .unwrap();

                let profile = Profile::folder();
                assert_eq!(profile.config, "FOLDER_DEVICE_FOR_CONFIG");
                let mut prefs = profile.driver_preferences().unwrap();
                assert!(!prefs.use_subdirs);
                prefs.format_map = vec!["EPUB".into(), "azw3".into(), "epub".into()];
                prefs.save_template = "{authors}/{title}".into();
                prefs.use_subdirs = true;
                prefs.save().unwrap();

                let reloaded = profile.driver_preferences().unwrap();
                assert_eq!(reloaded.format_map, vec!["epub", "azw3"]);
                assert_eq!(reloaded.save_template, "{authors}/{title}");
                assert!(reloaded.use_subdirs);
                // Saving a flat template with use_subdirs = false disables subdirs cleanly.
                prefs.save_template = "{title} - {authors}".into();
                prefs.use_subdirs = false;
                prefs.save().unwrap();
                assert!(!profile.driver_preferences().unwrap().use_subdirs);
                prefs.save_template = "{authors}/{title}".into();
                prefs.use_subdirs = true;
                prefs.save().unwrap();
                let reader = tempfile::tempdir().unwrap();
                let file = reader.path().join("The_New_Title.epub");
                fs::write(
                    &file,
                    include_bytes!("../../formats/tests/fixtures/harbour.epub"),
                )
                .unwrap();
                let scan = || {
                    mounted_books(reader.path(), &profile, Storage::Main)
                        .unwrap()
                        .remove(0)
                };
                assert_eq!(scan().title, "The New Title");
                prefs.save_template = "{series}/{authors} - {title}".into();
                prefs.save().unwrap();
                fs::rename(
                    file,
                    reader.path().join("Jane_Doe & Sam_West - My_Title.epub"),
                )
                .unwrap();
                let book = scan();
                assert_eq!(book.title, "My Title");
                assert_eq!(book.authors, ["Jane Doe", "Sam West"]);
                fs::write(
                    reader.path().join(profile.mounted_cache()),
                    json!([{"lpath":book.path,"size":1,"title":"Stale"}]).to_string(),
                )
                .unwrap();
                assert_eq!(scan().title, "Harbour Ledger");
                for model in ["PRST1", "PRS505"] {
                    let mut forced = profile.clone();
                    forced.config = model.into();
                    assert!(forced.read_metadata(&json!({"read_metadata":false})));
                }

                let canonical_file = dir.join("device_drivers_FOLDER_DEVICE_FOR_CONFIG.py.json");
                let raw: Value =
                    serde_json::from_slice(&fs::read(&canonical_file).unwrap()).unwrap();
                assert_eq!(raw["extra_customization"], json!(["preserve-me", true]));
            },
        );
    }

    #[test]
    fn verify_no_symlinks_within_blocks_symlinks_and_allows_case_insensitive_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Reader");
        fs::create_dir_all(root.join(".KOBO")).unwrap();
        fs::write(root.join(".KOBO/KOBOREADER.SQLITE"), b"db").unwrap();
        let root = root.canonicalize().unwrap();

        // Exact path succeeds
        assert!(verify_no_symlinks_within(&root, &root.join(".KOBO/KOBOREADER.SQLITE")).is_ok());

        // On case-insensitive filesystems (macOS APFS, Windows NTFS/FAT32), lowercase lookup succeeds
        if root.join(".kobo/KoboReader.sqlite").exists() {
            assert!(
                verify_no_symlinks_within(&root, &root.join(".kobo/KoboReader.sqlite")).is_ok()
            );
        }

        // Symlinks (leaf and ancestor) are strictly rejected on Unix
        #[cfg(unix)]
        {
            let outside = tmp.path().join("outside.txt");
            fs::write(&outside, b"secret").unwrap();
            std::os::unix::fs::symlink(&outside, root.join("link.epub")).unwrap();
            assert!(verify_no_symlinks_within(&root, &root.join("link.epub")).is_err());

            let inside_dir = root.join("real_dir");
            fs::create_dir_all(&inside_dir).unwrap();
            fs::write(inside_dir.join("book.epub"), b"ok").unwrap();
            std::os::unix::fs::symlink(&inside_dir, root.join("link_dir")).unwrap();
            assert!(verify_no_symlinks_within(&root, &root.join("link_dir/book.epub")).is_err());
        }
    }

    #[test]
    fn config_file_treats_empty_and_whitespace_files_as_empty_object() {
        run_in_isolated_config(
            "folder::driver_prefs_tests::config_file_treats_empty_and_whitespace_files_as_empty_object",
            "BINDERY_CONFIG_FILE_EMPTY_JSON_CHILD",
            |dir| {
                fs::write(dir.join("empty.json"), b"").unwrap();
                fs::write(dir.join("whitespace.json"), b" \t\r\n ").unwrap();
                fs::write(dir.join("corrupt.json"), b"{bad").unwrap();

                assert_eq!(config_file("empty.json").unwrap(), json!({}));
                assert_eq!(config_file("whitespace.json").unwrap(), json!({}));
                assert!(config_file("corrupt.json").is_err());
                assert_eq!(config_file("missing.json").unwrap(), Value::Null);
            },
        );
    }

    #[cfg(unix)]
    #[test]
    fn metadata_cache_and_driveinfo_reject_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside.json");
        fs::write(&outside, b"[]").unwrap();
        let dev = tmp.path().join("Reader");
        fs::create_dir_all(&dev).unwrap();
        let dev = dev.canonicalize().unwrap();

        std::os::unix::fs::symlink(&outside, dev.join("metadata.calibre")).unwrap();
        assert!(metadata_cache_for(&dev, &Profile::folder()).is_err());
        fs::remove_file(dev.join("metadata.calibre")).unwrap();

        std::os::unix::fs::symlink(&outside, dev.join(".metadata.calibre")).unwrap();
        assert!(metadata_cache_for(&dev, &Profile::folder()).is_err());
        fs::remove_file(dev.join(".metadata.calibre")).unwrap();

        std::os::unix::fs::symlink(&outside, dev.join("driveinfo.calibre")).unwrap();
        assert!(update_driveinfo(&dev, &Profile::folder(), Storage::Main, None, None).is_err());
    }

    #[test]
    fn device_plugboard_scales_ten_point_rating_for_templates_and_restores_output() {
        let boards = json!({
            "epub": {
                "any device": [
                    ["{rating:rating_to_stars()} {title}", "title"]
                ]
            }
        });
        let book = TransferBook {
            file: PathBuf::new(),
            format: "epub".into(),
            metadata: json!({
                "title": "Dune",
                "authors": ["Frank Herbert"],
                "rating": 6
            }),
            plugboards: boards,
            stored: Default::default(),
            template_fields: Default::default(),
        };
        let out = book.plugboarded("KOBOTOUCH", "epub").unwrap();
        assert_eq!(out["title"], "★★★ Dune");
        assert_eq!(out["rating"], 6);

        let half_star_boards = json!({
            "device_db": {
                "PRST1": [
                    ["{rating:rating_to_stars(1)} {title}", "title"]
                ]
            }
        });
        let sony_source = json!({"title": "Dune", "rating": 7.0});
        let sony_out =
            apply_device_plugboard(&sony_source, &half_star_boards, "device_db", "PRST1", None)
                .unwrap();
        assert_eq!(sony_out["title"], "★★★⯨ Dune");
        assert_eq!(sony_out["rating"], 7.0);

        let unrated = json!({"title": "Dune", "rating": Value::Null});
        let unrated_out =
            apply_device_plugboard(&unrated, &half_star_boards, "device_db", "PRST1", None)
                .unwrap();
        assert_eq!(unrated_out["title"], "Dune");
        assert!(unrated_out["rating"].is_null());

        // Plugboards targeting `rating` directly must NOT be overwritten by the old rating
        // and must scale 0–5 star output back onto the 0–10 device scale (or keep null if cleared).
        let set_rating_boards = json!({
            "epub": {
                "any device": [["4.5", "rating"]]
            }
        });
        let rated_changed = apply_device_plugboard(
            &json!({"title": "Dune", "rating": 6}),
            &set_rating_boards,
            "epub",
            "KOBOTOUCH",
            None,
        )
        .unwrap();
        assert_eq!(rated_changed["rating"], 9.0);

        let unrated_changed = apply_device_plugboard(
            &json!({"title": "Dune", "rating": Value::Null}),
            &set_rating_boards,
            "epub",
            "KOBOTOUCH",
            None,
        )
        .unwrap();
        assert_eq!(unrated_changed["rating"], 9.0);

        let clear_rating_boards = json!({
            "epub": {
                "any device": [["", "rating"]]
            }
        });
        let cleared = apply_device_plugboard(
            &json!({"title": "Dune", "rating": 8}),
            &clear_rating_boards,
            "epub",
            "KOBOTOUCH",
            None,
        )
        .unwrap();
        assert!(cleared["rating"].is_null());
    }

    #[test]
    fn prepared_for_format_preserves_commas_and_colons_inside_identifier_values() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("harbour.epub");
        fs::write(
            &src,
            include_bytes!("../../formats/tests/fixtures/harbour.epub"),
        )
        .unwrap();
        let book = TransferBook {
            file: src,
            format: "epub".into(),
            metadata: json!({
                "title": "Harbour Ledger",
                "authors": ["Ada"],
                "identifiers": {
                    "uri": "https://example.com/a,isbn:0000000000",
                    "isbn": "9780441172696"
                }
            }),
            plugboards: json!({}),
            stored: Default::default(),
            template_fields: Default::default(),
        };
        let prepared = book.prepared_for("KOBOTOUCH").unwrap();
        let embedded = bindery_formats::read_metadata(&prepared.path).unwrap();
        assert_eq!(
            embedded.identifiers.get("uri").map(String::as_str),
            Some("https://example.com/a,isbn:0000000000")
        );
        assert_eq!(
            embedded.identifiers.get("isbn").map(String::as_str),
            Some("9780441172696")
        );
    }

    #[test]
    fn format_sqlite_timestamp_and_news_template_suppress_undefined_datetimes() {
        for sentinel in [
            "0100-12-31T18:00:00-06:00",
            "0100-12-31 18:00",
            "0101-01-01 00:00:00+00:00",
            "None",
            "",
        ] {
            assert_eq!(
                format_sqlite_timestamp(Some(sentinel.into())),
                "None",
                "input={sentinel:?}"
            );
        }
        assert_eq!(
            format_sqlite_timestamp(Some("2024-05-01 12:30:00".into())),
            "2024-05-01T12:30:00+00:00"
        );
        let today = chrono::Local::now().date_naive().format("%Y-%-m-%-d");
        for sentinel in ["0100-12-31T18:00:00-06:00", "0100-12-31 18:00"] {
            let news_book = TransferBook {
                file: PathBuf::new(),
                format: "epub".into(),
                metadata: json!({
                    "title": "Daily Paper",
                    "tags": ["News"],
                    "pubdate": sentinel
                }),
                plugboards: json!({}),
                stored: Default::default(),
                template_fields: Default::default(),
            };
            assert_eq!(
                news_book.news_template().as_deref(),
                Some(format!("{{title}}_{today}").as_str())
            );
        }
    }

    #[test]
    fn dest_parent_normalizes_bare_filename_and_rejects_empty_or_root() {
        assert_eq!(dest_parent(Path::new("book.epub")).unwrap(), Path::new("."));
        assert_eq!(
            dest_parent(Path::new("sub/book.epub")).unwrap(),
            Path::new("sub")
        );
        assert!(dest_parent(Path::new("")).is_err());
        assert!(dest_parent(Path::new("/")).is_err());
    }

    #[test]
    fn apply_library_metadata_formats_naive_timestamps_and_rating() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = tmp.path().join("Library");
        bindery_catalogue::create(&lib).unwrap();
        let src = tmp.path().join("book.txt");
        fs::write(&src, "text").unwrap();
        let id = bindery_catalogue::add(&lib, &src, &bindery_catalogue::Import::default()).unwrap();
        let fields = json!({
            "title": "Dune",
            "title_sort": "Dune",
            "authors": ["Frank Herbert"],
            "author_sort": "Herbert, Frank",
            "tags": ["Sci-Fi"],
            "languages": ["eng"],
            "identifiers": {"isbn": "123"},
            "uuid": "u-1",
            "series": "Dune",
            "series_index": 1.0,
            "publisher": "   ",
            "comments": "",
            "pubdate": "1965-08-01 00:00:00",
            "last_modified": "2024-05-01 12:30:00",
            "timestamp": "0101-01-01T00:00:00+00:00",
            "rating": 4.5
        });
        let mut target = json!({});
        apply_library_metadata(&mut target, &fields, &lib, id).unwrap();
        assert_eq!(target["pubdate"], "1965-08-01T00:00:00+00:00");
        assert_eq!(target["last_modified"], "2024-05-01T12:30:00+00:00");
        assert_eq!(target["timestamp"], "None");
        assert_eq!(target["rating"], 9.0);
        assert!(target["publisher"].is_null());
        assert!(target["comments"].is_null());
        assert_eq!(target["series"], "Dune");
        assert_eq!(target["series_index"], 1.0);
    }

    #[test]
    fn send_mounted_rejects_internal_symlink_parent_and_update_matches_uuid_case_insensitively() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = tmp.path().join("Library");
        bindery_catalogue::create(&lib).unwrap();
        let src = tmp.path().join("dune.txt");
        fs::write(&src, "Desert planet").unwrap();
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

        #[cfg(unix)]
        {
            let dev = tmp.path().join("SymlinkParentDev");
            fs::create_dir_all(dev.join("real_dir")).unwrap();
            std::os::unix::fs::symlink(dev.join("real_dir"), dev.join("Herbert, Frank")).unwrap();
            let err = send_to_folder(&dev, &lib, id).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{err}");
        }

        let dev = tmp.path().join("CaseUuidDev");
        fs::create_dir_all(&dev).unwrap();
        let sent = send_to_folder(&dev, &lib, id).unwrap();
        let cache_path = dev.join(Profile::folder().mounted_cache());
        let mut records: Vec<Value> =
            serde_json::from_slice(&fs::read(&cache_path).unwrap()).unwrap();
        records[0]["uuid"] = json!(sent.uuid.as_deref().unwrap().to_ascii_uppercase());
        records[0]["application_id"] = Value::Null;
        fs::write(&cache_path, serde_json::to_vec(&records).unwrap()).unwrap();

        bindery_catalogue::edit(
            &lib,
            id,
            &[("title".into(), "Dune Revised".into())].into(),
            None,
        )
        .unwrap();
        let updated = update_mounted_metadata(&dev, &lib, &Profile::folder(), &[id]).unwrap();
        assert_eq!(updated, 1);
        let books = folder_books(&dev).unwrap();
        assert_eq!(books[0].title, "Dune Revised");
    }

    #[test]
    fn nook_color_directory_setup_blocks_symlinks_and_falls_back_safely() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = tmp.path().join("Library");
        bindery_catalogue::create(&lib).unwrap();
        let src = tmp.path().join("dune.epub");
        fs::write(
            &src,
            include_bytes!("../../formats/tests/fixtures/harbour.epub"),
        )
        .unwrap();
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

        let mut nook = crate::DRIVERS
            .iter()
            .filter_map(|d| d.profile.as_ref())
            .find(|p| p.config == "NOOK_COLOR")
            .unwrap()
            .clone();
        nook.apply_usb_revision(0x000e, 0x0100);

        #[cfg(unix)]
        {
            let outside = tmp.path().join("Outside");
            fs::create_dir_all(&outside).unwrap();
            let dev = tmp.path().join("SymlinkNook");
            fs::create_dir_all(&dev).unwrap();
            std::os::unix::fs::symlink(&outside, dev.join("NOOK")).unwrap();
            let err = send_mounted(&dev, &lib, id, &nook, Storage::Main).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{err}");
            assert!(
                !outside.join("Books").exists(),
                "must never create subdirectories inside a symlinked NOOK target"
            );
        }

        // When NOOK is a real directory but NOOK/Books is occupied by a file,
        // fall back cleanly to NOOK/.
        let fallback_dev = tmp.path().join("FallbackNook");
        fs::create_dir_all(fallback_dev.join("NOOK")).unwrap();
        fs::write(fallback_dev.join("NOOK/Books"), b"file").unwrap();
        let sent = send_mounted(&fallback_dev, &lib, id, &nook, Storage::Main).unwrap();
        assert!(sent.path.starts_with("NOOK/"), "got {}", sent.path);
        assert!(!sent.path.starts_with("NOOK/Books/"), "got {}", sent.path);
        assert!(fallback_dev.join(&sent.path).is_file());
    }

    #[test]
    fn noclobber_fallback_matches_unsupported_fs_errors_and_never_swallows_collisions() {
        assert!(is_noclobber_unsupported(&io::Error::from(
            io::ErrorKind::Unsupported
        )));
        assert!(is_noclobber_unsupported(&io::Error::from(
            io::ErrorKind::PermissionDenied
        )));
        assert!(is_noclobber_unsupported(&io::Error::from(
            io::ErrorKind::InvalidInput
        )));
        #[cfg(target_os = "macos")]
        assert!(is_noclobber_unsupported(&io::Error::from_raw_os_error(45)));
        assert!(!is_noclobber_unsupported(&io::Error::from(
            io::ErrorKind::AlreadyExists
        )));
        assert!(!is_noclobber_unsupported(&io::Error::from(
            io::ErrorKind::NotFound
        )));
    }

    #[test]
    fn send_mounted_overwrite_and_second_book_with_existing_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = tmp.path().join("Lib");
        bindery_catalogue::create(&lib).unwrap();
        let epub = tmp.path().join("harbour.epub");
        fs::write(
            &epub,
            include_bytes!("../../formats/tests/fixtures/harbour.epub"),
        )
        .unwrap();
        let id1 = bindery_catalogue::add(
            &lib,
            &epub,
            &bindery_catalogue::Import {
                title: "First Book".into(),
                authors: vec!["Ada".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let id2 = bindery_catalogue::add(
            &lib,
            &epub,
            &bindery_catalogue::Import {
                title: "Second Book".into(),
                authors: vec!["Ada".into()],
                ..Default::default()
            },
        )
        .unwrap();

        let dev = tmp.path().join("Reader");
        fs::create_dir_all(&dev).unwrap();
        let profile = Profile::folder();
        let first = send_mounted(&dev, &lib, id1, &profile, Storage::Main).unwrap();
        // Sending a second book when metadata.calibre already exists and then
        // overwriting the first book both exercise transfer_backup (must work on Windows too).
        let second = send_mounted(&dev, &lib, id2, &profile, Storage::Main).unwrap();
        let overwritten = send_mounted(&dev, &lib, id1, &profile, Storage::Main).unwrap();
        assert_eq!(overwritten.path, first.path);
        let books = open_mounted_for_library(&dev, &profile, Storage::Main, None).unwrap();
        assert_eq!(books.len(), 2);
        assert!(books.iter().any(|b| b.path == first.path));
        assert!(books.iter().any(|b| b.path == second.path));
    }

    #[test]
    fn scan_and_remove_deduplicate_same_file_case_and_nfd_aliases() {
        let tmp = tempfile::tempdir().unwrap();
        let dev = tmp.path().join("Reader");
        fs::create_dir_all(&dev).unwrap();
        let epub_bytes = include_bytes!("../../formats/tests/fixtures/harbour.epub");

        let profile = Profile::folder();
        let cache_name = profile.mounted_cache();

        // Ancestor directory symlinks must never be aliased to real directories.
        #[cfg(unix)]
        {
            fs::create_dir_all(dev.join("real")).unwrap();
            fs::write(dev.join("real/book.epub"), epub_bytes).unwrap();
            std::os::unix::fs::symlink(dev.join("real"), dev.join("link")).unwrap();
            assert!(alias_key(&dev, "real/book.epub").is_some());
            assert!(alias_key(&dev, "link/book.epub").is_none());
            fs::remove_file(dev.join("link")).unwrap();
            fs::remove_dir_all(dev.join("real")).unwrap();
        }

        // Test case-differing alias (applies on macOS/Windows/FAT32/exFAT).
        fs::create_dir_all(dev.join("books")).unwrap();
        fs::write(dev.join("books/dune.epub"), epub_bytes).unwrap();
        let case_insensitive = dev.join("Books/Dune.epub").try_exists().unwrap_or(false);
        if case_insensitive {
            let cache = json!([{
                "lpath": "Books/Dune.epub",
                "title": "Dune",
                "authors": ["Frank Herbert"],
                "uuid": "uuid-dune-case",
                "size": epub_bytes.len(),
            }]);
            save_json(&dev.join(cache_name), &cache).unwrap();
            let books = open_mounted_for_library(&dev, &profile, Storage::Main, None).unwrap();
            assert_eq!(
                books.len(),
                1,
                "case alias must not produce duplicate books"
            );
            assert_eq!(books[0].uuid.as_deref(), Some("uuid-dune-case"));
            let cache_after: Vec<Value> =
                serde_json::from_slice(&fs::read(dev.join(cache_name)).unwrap()).unwrap();
            assert_eq!(cache_after.len(), 1);
            let after_remove =
                remove_mounted(&dev, Some(&profile), Storage::Main, &books[0]).unwrap();
            assert!(after_remove.is_empty());
            let cache_empty: Vec<Value> =
                serde_json::from_slice(&fs::read(dev.join(cache_name)).unwrap()).unwrap();
            assert!(cache_empty.is_empty());
        }

        // Test NFD + non-ASCII case alias on disk vs NFC in metadata cache (macOS APFS/HFS+).
        let nfd_dev = tmp.path().join("NfdReader");
        fs::create_dir_all(&nfd_dev).unwrap();
        fs::write(nfd_dev.join("e\u{0301}te\u{0301}.epub"), epub_bytes).unwrap();
        let norm_insensitive = nfd_dev
            .join("\u{00c9}t\u{00e9}.epub")
            .try_exists()
            .unwrap_or(false);
        if norm_insensitive {
            assert_eq!(
                alias_key(&nfd_dev, "e\u{0301}te\u{0301}.epub"),
                alias_key(&nfd_dev, "\u{00c9}t\u{00e9}.epub"),
            );
            let cache = json!([{
                "lpath": "\u{00c9}t\u{00e9}.epub",
                "title": "\u{00c9}t\u{00e9}",
                "authors": ["Ada"],
                "uuid": "uuid-ete-nfc",
                "size": epub_bytes.len(),
            }]);
            save_json(&nfd_dev.join(cache_name), &cache).unwrap();
            let books = open_mounted_for_library(&nfd_dev, &profile, Storage::Main, None).unwrap();
            assert_eq!(
                books.len(),
                1,
                "NFD/NFC non-ASCII case alias must not produce duplicate books"
            );
            assert_eq!(books[0].uuid.as_deref(), Some("uuid-ete-nfc"));
            let after_remove =
                remove_mounted(&nfd_dev, Some(&profile), Storage::Main, &books[0]).unwrap();
            assert!(after_remove.is_empty());
            let cache_empty: Vec<Value> =
                serde_json::from_slice(&fs::read(nfd_dev.join(cache_name)).unwrap()).unwrap();
            assert!(cache_empty.is_empty());
        }
    }

    #[test]
    fn scan_mounted_skips_windows_system_and_recycle_directories() {
        let tmp = tempfile::tempdir().unwrap();
        let dev = tmp.path().join("Reader");
        fs::create_dir_all(dev.join("$RECYCLE.BIN/S-1-5-21")).unwrap();
        fs::create_dir_all(dev.join("$Recycle.Bin")).unwrap();
        fs::create_dir_all(dev.join("System Volume Information")).unwrap();
        fs::write(dev.join("$RECYCLE.BIN/S-1-5-21/deleted.txt"), "trash").unwrap();
        fs::write(dev.join("$Recycle.Bin/deleted2.txt"), "trash").unwrap();
        fs::write(
            dev.join("System Volume Information/IndexerVolumeGuid.txt"),
            "system",
        )
        .unwrap();
        fs::write(dev.join("Live.txt"), "live book").unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(
                dev.join("System Volume Information"),
                fs::Permissions::from_mode(0o000),
            );
        }

        let kobo = crate::DRIVERS
            .iter()
            .find_map(|d| d.profile.as_ref().filter(|p| p.config == "KOBOTOUCH"))
            .unwrap();
        for profile in [Profile::folder(), kobo.clone()] {
            let books = mounted_books(&dev, &profile, Storage::Main).unwrap();
            assert_eq!(books.len(), 1, "driver={}", profile.config);
            assert_eq!(books[0].path, "Live.txt", "driver={}", profile.config);
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(
                dev.join("System Volume Information"),
                fs::Permissions::from_mode(0o755),
            );
        }
    }

    #[test]
    fn uuidless_metadata_sync_never_stamps_or_matches_application_id_across_libraries() {
        let dir = tempfile::tempdir().unwrap();
        let lib_a = dir.path().join("LibA");
        let lib_b = dir.path().join("LibB");
        bindery_catalogue::create(&lib_a).unwrap();
        bindery_catalogue::create(&lib_b).unwrap();
        let epub = dir.path().join("book.epub");
        fs::write(&epub, b"dummy").unwrap();
        let id_a = bindery_catalogue::add(
            &lib_a,
            &epub,
            &bindery_catalogue::Import {
                title: "Dune".into(),
                authors: vec!["Frank Herbert".into()],
                fields: [("publisher".into(), "Chilton".into())].into(),
                ..Default::default()
            },
        )
        .unwrap();
        let id_b = bindery_catalogue::add(
            &lib_b,
            &epub,
            &bindery_catalogue::Import {
                title: "Sourdough Baking".into(),
                authors: vec!["Jane Doe".into()],
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(id_a, id_b);

        let dev = dir.path().join("Kobo");
        fs::create_dir_all(&dev).unwrap();
        fs::write(dev.join("Dune.epub"), b"dummy").unwrap();
        let profile = Profile::folder();
        let cache = profile.mounted_cache();
        save_json(
            &dev.join(cache),
            &[json!({
                "lpath": "Dune.epub",
                "title": "Dune",
                "authors": ["Frank Herbert"],
                "publisher": null,
                "uuid": null,
                "application_id": null,
                "size": 5
            })],
        )
        .unwrap();

        assert_eq!(
            update_mounted_metadata(&dev, &lib_a, &profile, &[id_a]).unwrap(),
            1
        );
        let after_a: Vec<Value> = read_device_json(&dev, cache, None).unwrap();
        assert_eq!(after_a[0]["publisher"], "Chilton");
        assert!(
            after_a[0]["application_id"].is_null(),
            "title match must not stamp library-local application_id: {:?}",
            after_a[0]
        );

        // Even if an external tool left `application_id: 1` with `uuid: null`,
        // switching to LibB must never overwrite Dune with Sourdough Baking.
        let mut poisoned = after_a;
        poisoned[0]["application_id"] = json!(id_b);
        save_json(&dev.join(cache), &poisoned).unwrap();
        assert_eq!(
            update_mounted_metadata(&dev, &lib_b, &profile, &[id_b]).unwrap(),
            0
        );
        let after_b: Vec<Value> = read_device_json(&dev, cache, None).unwrap();
        assert_eq!(after_b[0]["title"], "Dune");
        assert_eq!(after_b[0]["publisher"], "Chilton");
        let scanned = mounted_books(&dev, &profile, Storage::Main).unwrap();
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].application_id, None);

        // A UUID-less library row with the same title+author must NEVER overwrite
        // a UUID-bound device record.
        let dup_b = bindery_catalogue::add(
            &lib_b,
            &epub,
            &bindery_catalogue::Import {
                title: "Dune".into(),
                authors: vec!["Frank Herbert".into()],
                fields: [("publisher".into(), "WrongLib".into())].into(),
                ..Default::default()
            },
        )
        .unwrap();
        let db_b = Connection::open(lib_b.join("metadata.db")).unwrap();
        db_b.execute_batch("DROP TRIGGER IF EXISTS books_update_trg;")
            .unwrap();
        db_b.execute("UPDATE books SET uuid = NULL WHERE id = ?", [dup_b])
            .unwrap();
        drop(db_b);
        save_json(
            &dev.join(cache),
            &[json!({
                "lpath": "Dune.epub",
                "title": "Dune",
                "authors": ["Frank Herbert"],
                "publisher": "Chilton",
                "uuid": "bound-device-uuid",
                "application_id": id_a,
                "size": 5
            })],
        )
        .unwrap();
        assert_eq!(
            update_mounted_metadata(&dev, &lib_b, &profile, &[dup_b]).unwrap(),
            0
        );
        let after_bound: Vec<Value> = read_device_json(&dev, cache, None).unwrap();
        assert_eq!(after_bound[0]["publisher"], "Chilton");
    }

    #[test]
    fn windows_backslash_lpath_and_bom_whitespace_json_and_driveinfo_preservation() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = tmp.path().join("Lib");
        bindery_catalogue::create(&lib).unwrap();
        let epub_src = tmp.path().join("dune.epub");
        let epub_bytes = include_bytes!("../../formats/tests/fixtures/harbour.epub");
        fs::write(&epub_src, epub_bytes).unwrap();
        let id = bindery_catalogue::add(
            &lib,
            &epub_src,
            &bindery_catalogue::Import {
                title: "Dune".into(),
                authors: vec!["Frank Herbert".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let book_uuid = bindery_catalogue::metadata(&lib, id).unwrap()["uuid"]
            .as_str()
            .unwrap()
            .to_owned();

        let dev = tmp.path().join("Reader");
        fs::create_dir_all(dev.join("Frank Herbert")).unwrap();
        let profile = Profile::folder();
        let rel = profile
            .book_name_in(
                &TransferBook::from_library(&lib, id, &["epub".into()]).unwrap(),
                &Value::Null,
                Path::new(""),
            )
            .unwrap();
        let target = dev.join(&rel);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, epub_bytes).unwrap();
        let win_lpath = rel.replace('/', "\\");

        // Write UTF-8 BOM-prefixed metadata.calibre with Windows backslash lpath and device_collections.
        let mut cache_bytes = b"\xEF\xBB\xBF".to_vec();
        cache_bytes.extend_from_slice(
            serde_json::to_string(&json!([{
                "lpath": win_lpath,
                "title": "Dune",
                "authors": ["Frank Herbert"],
                "uuid": book_uuid,
                "application_id": id,
                "device_collections": ["SciFi"],
                "size": epub_bytes.len(),
            }]))
            .unwrap()
            .as_bytes(),
        );
        fs::write(dev.join("metadata.calibre"), cache_bytes).unwrap();
        // Whitespace-only driveinfo.calibre must be treated as empty/default.
        fs::write(dev.join("driveinfo.calibre"), b"\xEF\xBB\xBF  \r\n\t ").unwrap();

        let books = open_mounted_for_library(&dev, &profile, Storage::Main, Some(&lib)).unwrap();
        assert_eq!(books.len(), 1);
        assert_eq!(books[0].path, rel);
        assert_eq!(books[0].uuid.as_deref(), Some(book_uuid.as_str()));
        assert_eq!(books[0].application_id, Some(id));
        assert_eq!(books[0].collections, vec!["SciFi"]);

        // Same-book replacement must succeed despite original backslash lpath in cache.
        let replaced = send_mounted(&dev, &lib, id, &profile, Storage::Main).unwrap();
        assert_eq!(replaced.path, rel);
        let cache_after: Vec<Value> =
            read_device_json(&dev, profile.mounted_cache(), None).unwrap();
        assert_eq!(cache_after.len(), 1);
        assert_eq!(cache_after[0]["lpath"], rel);

        // Opening without a library (None) must preserve existing last_library_uuid in driveinfo.
        let lib_uuid = library_uuid(&lib).unwrap();
        let (drive_primary, drive_legacy) = profile.drive_info_names();
        let drive_before: Value =
            read_device_json(&dev, drive_primary, Some(drive_legacy)).unwrap();
        assert_eq!(drive_before["last_library_uuid"], lib_uuid);
        let _ = open_mounted_for_library(&dev, &profile, Storage::Main, None).unwrap();
        let drive_after: Value = read_device_json(&dev, drive_primary, Some(drive_legacy)).unwrap();
        assert_eq!(drive_after["last_library_uuid"], lib_uuid);

        // read_json and config_file tolerate UTF-8 BOM and whitespace-only content.
        let bom_path = tmp.path().join("bom.json");
        fs::write(&bom_path, b"\xEF\xBB\xBF{\"k\": 1}").unwrap();
        let parsed: Value = read_json(&bom_path).unwrap();
        assert_eq!(parsed["k"], 1);
        fs::write(&bom_path, b"\xEF\xBB\xBF \n\t").unwrap();
        let empty: Value = read_json(&bom_path).unwrap();
        assert_eq!(empty, Value::Null);
    }

    #[test]
    fn config_file_accepts_utf8_bom_and_whitespace_only() {
        run_in_isolated_config(
            "folder::driver_prefs_tests::config_file_accepts_utf8_bom_and_whitespace_only",
            "BINDERY_TEST_BOM_CFG",
            |cfg| {
                fs::write(cfg.join("bom_test.json"), b"\xEF\xBB\xBF{\"flag\":true}").unwrap();
                assert_eq!(config_file("bom_test.json").unwrap()["flag"], true);
                fs::write(cfg.join("ws_test.json"), b"\xEF\xBB\xBF  \n\t ").unwrap();
                assert_eq!(config_file("ws_test.json").unwrap(), json!({}));
            },
        );
    }

    #[test]
    fn sanitize_windows_reserved_and_shorten_components_preserve_guards() {
        assert_eq!(sanitize_windows_reserved("NUL.txt"), "NUL_.txt");
        assert_eq!(sanitize_windows_reserved("CON"), "CON_");
        assert_eq!(sanitize_windows_reserved("CON.epub"), "CON_.epub");
        assert_eq!(sanitize_windows_reserved("AUX.1"), "AUX_.1");
        assert_eq!(sanitize_windows_reserved("CON .epub"), "CON_.epub");
        assert_eq!(sanitize_windows_reserved("COM9.txt"), "COM9_.txt");
        assert_eq!(sanitize_windows_reserved("Normal.epub"), "Normal.epub");

        let long_parts = vec![
            "A".repeat(120),
            "B".repeat(120),
            format!("{}.kepub.epub", "C".repeat(120)),
        ];
        let short = shorten_components_to(120, &long_parts, true);
        assert!(short.iter().all(|p| !p.is_empty()), "{short:?}");
        assert!(short.last().unwrap().ends_with(".kepub.epub"), "{short:?}");

        let tight_parts = vec!["AuthorName".into(), "ShortTitle.kepub.epub".into()];
        let shortened = shorten_components_to(22, &tight_parts, true);
        let joined = shortened.join("/");
        assert!(
            joined.chars().count() <= 22,
            "stalled at len {}: {joined}",
            joined.chars().count()
        );
        assert!(joined.ends_with(".kepub.epub"), "{joined}");
    }

    #[test]
    fn open_mounted_on_connect_syncs_generic_device_metadata_cache() {
        run_in_isolated_config(
            "folder::driver_prefs_tests::open_mounted_on_connect_syncs_generic_device_metadata_cache",
            "BINDERY_ON_CONNECT_GENERIC_CHILD",
            |cfg| {
                let tmp = tempfile::tempdir().unwrap();
                let lib = tmp.path().join("Lib");
                let dev = tmp.path().join("Kindle");
                fs::create_dir_all(&dev).unwrap();
                bindery_catalogue::create(&lib).unwrap();
                let epub_src = tmp.path().join("dune.epub");
                fs::write(
                    &epub_src,
                    include_bytes!("../../formats/tests/fixtures/harbour.epub"),
                )
                .unwrap();
                let id = bindery_catalogue::add(
                    &lib,
                    &epub_src,
                    &bindery_catalogue::Import {
                        title: "Dune".into(),
                        authors: vec!["Frank Herbert".into()],
                        ..Default::default()
                    },
                )
                .unwrap();

                let profile = Profile::folder();
                let sent = send_mounted(&dev, &lib, id, &profile, Storage::Main).unwrap();
                assert_eq!(sent.title, "Dune");

                let mut edits = std::collections::BTreeMap::new();
                edits.insert("title".into(), "Dune (Revised)".into());
                edits.insert("publisher".into(), "Chilton".into());
                bindery_catalogue::edit(&lib, id, &edits, None).unwrap();

                // In manual mode, open_mounted_for_library must not mutate metadata.calibre.
                fs::write(
                    cfg.join("global.py.json"),
                    br#"{"manage_device_metadata":"manual"}"#,
                )
                .unwrap();
                let manual_books =
                    open_mounted_for_library(&dev, &profile, Storage::Main, Some(&lib)).unwrap();
                assert_eq!(manual_books[0].title, "Dune");

                // In on_connect mode, open_mounted_for_library updates metadata.calibre and returns fresh titles.
                fs::write(
                    cfg.join("global.py.json"),
                    br#"{"manage_device_metadata":"on_connect"}"#,
                )
                .unwrap();
                let connected_books =
                    open_mounted_for_library(&dev, &profile, Storage::Main, Some(&lib)).unwrap();
                assert_eq!(connected_books[0].title, "Dune (Revised)");
                let cache: Vec<Value> =
                    read_device_json(&dev, profile.mounted_cache(), None).unwrap();
                assert_eq!(cache[0]["title"], "Dune (Revised)");
                assert_eq!(cache[0]["publisher"], "Chilton");
            },
        );
    }

    #[test]
    fn update_mounted_metadata_syncs_sony_firmware_index() {
        run_in_isolated_config(
            "folder::driver_prefs_tests::update_mounted_metadata_syncs_sony_firmware_index",
            "BINDERY_SONY_UPDATE_META_CHILD",
            |cfg| {
                fs::write(
                    cfg.join("global.py.json"),
                    br#"{"manage_device_metadata":"manual"}"#,
                )
                .unwrap();

                let tmp = tempfile::tempdir().unwrap();
                let lib = tmp.path().join("Lib");
                let sony_dev = tmp.path().join("SonyT1");
                fs::create_dir_all(sony_dev.join("Sony_Reader/database")).unwrap();
                bindery_catalogue::create(&lib).unwrap();
                let epub_src = tmp.path().join("book.epub");
                fs::write(
                    &epub_src,
                    include_bytes!("../../formats/tests/fixtures/harbour.epub"),
                )
                .unwrap();
                let id = bindery_catalogue::add(
                    &lib,
                    &epub_src,
                    &bindery_catalogue::Import {
                        title: "Original Title".into(),
                        authors: vec!["Ada North".into()],
                        ..Default::default()
                    },
                )
                .unwrap();

                let db = Connection::open(sony_dev.join("Sony_Reader/database/books.db")).unwrap();
                db.execute_batch(
                    "CREATE TABLE books (
                        _id INTEGER PRIMARY KEY AUTOINCREMENT,
                        title TEXT, author TEXT, source_id INTEGER,
                        added_date INTEGER, modified_date INTEGER,
                        file_path TEXT, file_name TEXT, file_size INTEGER,
                        mime_type TEXT, corrupted INTEGER, prevent_delete INTEGER,
                        thumbnail TEXT
                    );
                    CREATE TABLE collection (_id INTEGER PRIMARY KEY AUTOINCREMENT, title TEXT, source_id INTEGER);
                    CREATE TABLE collections (_id INTEGER PRIMARY KEY AUTOINCREMENT, collection_id INTEGER, content_id INTEGER, added_order INTEGER);",
                )
                .unwrap();
                drop(db);

                let prst1 = crate::DRIVERS
                    .iter()
                    .find_map(|d| d.profile.as_ref().filter(|p| p.config == "PRST1"))
                    .unwrap();
                let sent = send_mounted(&sony_dev, &lib, id, prst1, Storage::Main).unwrap();
                assert_eq!(sent.title, "Original Title");

                let mut edits = std::collections::BTreeMap::new();
                edits.insert("title".into(), "Updated Sony Title".into());
                edits.insert("authors".into(), "Grace Hopper".into());
                bindery_catalogue::edit(&lib, id, &edits, None).unwrap();

                let updated = update_mounted_metadata(&sony_dev, &lib, prst1, &[id]).unwrap();
                assert_eq!(updated, 1);

                let db = Connection::open(sony_dev.join("Sony_Reader/database/books.db")).unwrap();
                let (title, author): (String, String) = db
                    .query_row(
                        "SELECT title, author FROM books WHERE file_path = ?",
                        [&sent.path],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .unwrap();
                assert_eq!(title, "Updated Sony Title");
                assert_eq!(author, "Grace Hopper");
            },
        );
    }

    #[test]
    fn update_mounted_metadata_prunes_removed_tag_for_calibre_sent_sony_book() {
        run_in_isolated_config(
            "folder::driver_prefs_tests::update_mounted_metadata_prunes_removed_tag_for_calibre_sent_sony_book",
            "BINDERY_SONY_PRUNE_TAG_CHILD",
            |cfg| {
                fs::write(
                    cfg.join("global.py.json"),
                    br#"{"manage_device_metadata":"on_send"}"#,
                )
                .unwrap();

                let tmp = tempfile::tempdir().unwrap();
                let lib = tmp.path().join("Lib");
                let sony_dev = tmp.path().join("SonyT1");
                fs::create_dir_all(sony_dev.join("Sony_Reader/database")).unwrap();
                bindery_catalogue::create(&lib).unwrap();
                let epub_src = tmp.path().join("book.epub");
                fs::write(
                    &epub_src,
                    include_bytes!("../../formats/tests/fixtures/harbour.epub"),
                )
                .unwrap();
                let id = bindery_catalogue::add(
                    &lib,
                    &epub_src,
                    &bindery_catalogue::Import {
                        title: "Dune".into(),
                        authors: vec!["Frank Herbert".into()],
                        fields: [("tags".into(), "OldTag, KeepTag".into())].into(),
                        ..Default::default()
                    },
                )
                .unwrap();

                let db = Connection::open(sony_dev.join("Sony_Reader/database/books.db")).unwrap();
                db.execute_batch(
                    "CREATE TABLE books (
                        _id INTEGER PRIMARY KEY AUTOINCREMENT,
                        title TEXT, author TEXT, source_id INTEGER,
                        added_date INTEGER, modified_date INTEGER,
                        file_path TEXT, file_name TEXT, file_size INTEGER,
                        mime_type TEXT, corrupted INTEGER, prevent_delete INTEGER,
                        thumbnail TEXT
                    );
                    CREATE TABLE collection (_id INTEGER PRIMARY KEY AUTOINCREMENT, title TEXT, source_id INTEGER);
                    CREATE TABLE collections (_id INTEGER PRIMARY KEY AUTOINCREMENT, collection_id INTEGER, content_id INTEGER, added_order INTEGER);",
                )
                .unwrap();
                drop(db);

                let prst1 = crate::DRIVERS
                    .iter()
                    .find_map(|d| d.profile.as_ref().filter(|p| p.config == "PRST1"))
                    .unwrap();
                let sent = send_mounted(&sony_dev, &lib, id, prst1, Storage::Main).unwrap();

                // Simulate a Calibre-sent book: remove `_rune_sony_collections` from metadata.calibre,
                // and add a manual device shelf that must survive pruning.
                let mut cache: Vec<Value> =
                    read_device_json(&sony_dev, prst1.mounted_cache(), None).unwrap();
                cache[0]
                    .as_object_mut()
                    .unwrap()
                    .remove("_rune_sony_collections");
                save_json(&sony_dev.join(prst1.mounted_cache()), &cache).unwrap();

                let db = Connection::open(sony_dev.join("Sony_Reader/database/books.db")).unwrap();
                let book_row_id: i64 = db
                    .query_row(
                        "SELECT _id FROM books WHERE file_path = ?",
                        [&sent.path],
                        |r| r.get(0),
                    )
                    .unwrap();
                db.execute(
                    "INSERT INTO collection(title, source_id) VALUES('ManualShelf', 0)",
                    [],
                )
                .unwrap();
                let manual_id = db.last_insert_rowid();
                db.execute(
                    "INSERT INTO collections(collection_id, content_id, added_order) VALUES(?, ?, 0)",
                    rusqlite::params![manual_id, book_row_id],
                )
                .unwrap();
                drop(db);

                // Remove OldTag and add NewTag in the library.
                let mut edits = std::collections::BTreeMap::new();
                edits.insert("tags".into(), "KeepTag, NewTag".into());
                bindery_catalogue::edit(&lib, id, &edits, None).unwrap();

                let updated = update_mounted_metadata(&sony_dev, &lib, prst1, &[id]).unwrap();
                assert_eq!(updated, 1);

                let db = Connection::open(sony_dev.join("Sony_Reader/database/books.db")).unwrap();
                let mut stmt = db
                    .prepare(
                        "SELECT c.title FROM collection c
                         JOIN collections m ON m.collection_id = c._id
                         WHERE m.content_id = ?
                         ORDER BY c.title",
                    )
                    .unwrap();
                let member_collections: Vec<String> = stmt
                    .query_map([book_row_id], |r| r.get(0))
                    .unwrap()
                    .collect::<Result<_, _>>()
                    .unwrap();
                assert_eq!(
                    member_collections,
                    vec!["KeepTag", "ManualShelf", "NewTag"],
                    "OldTag must be pruned while KeepTag, NewTag, and ManualShelf remain"
                );
                let remaining_old: i64 = db
                    .query_row(
                        "SELECT count(*) FROM collection WHERE title = 'OldTag'",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(remaining_old, 0, "empty OldTag collection must be removed");

                let after_cache: Vec<Value> =
                    read_device_json(&sony_dev, prst1.mounted_cache(), None).unwrap();
                assert_eq!(after_cache[0]["tags"], json!(["KeepTag", "NewTag"]));
                assert_eq!(
                    after_cache[0]["_rune_sony_collections"],
                    json!(["KeepTag", "NewTag"])
                );
                assert_eq!(
                    after_cache[0]["device_collections"],
                    json!(["KeepTag", "ManualShelf", "NewTag"])
                );
            },
        );
    }

    #[test]
    fn folder_books_for_library_syncs_metadata_on_connect() {
        run_in_isolated_config(
            "folder::driver_prefs_tests::folder_books_for_library_syncs_metadata_on_connect",
            "BINDERY_FOLDER_ON_CONNECT_CHILD",
            |cfg| {
                let tmp = tempfile::tempdir().unwrap();
                let lib = tmp.path().join("Lib");
                let dev = tmp.path().join("FolderDev");
                fs::create_dir_all(&dev).unwrap();
                bindery_catalogue::create(&lib).unwrap();
                let epub_src = tmp.path().join("dune.epub");
                fs::write(
                    &epub_src,
                    include_bytes!("../../formats/tests/fixtures/harbour.epub"),
                )
                .unwrap();
                let id = bindery_catalogue::add(
                    &lib,
                    &epub_src,
                    &bindery_catalogue::Import {
                        title: "Dune".into(),
                        authors: vec!["Frank Herbert".into()],
                        ..Default::default()
                    },
                )
                .unwrap();

                let sent = send_to_folder(&dev, &lib, id).unwrap();
                assert_eq!(sent.title, "Dune");

                let mut edits = std::collections::BTreeMap::new();
                edits.insert("title".into(), "Dune (Updated)".into());
                edits.insert("publisher".into(), "Ace Books".into());
                bindery_catalogue::edit(&lib, id, &edits, None).unwrap();

                fs::write(
                    cfg.join("global.py.json"),
                    br#"{"manage_device_metadata":"manual"}"#,
                )
                .unwrap();
                let manual = folder_books_for_library(&dev, Some(&lib)).unwrap();
                assert_eq!(manual[0].title, "Dune");

                fs::write(
                    cfg.join("global.py.json"),
                    br#"{"manage_device_metadata":"on_connect"}"#,
                )
                .unwrap();
                let synced = folder_books_for_library(&dev, Some(&lib)).unwrap();
                assert_eq!(synced[0].title, "Dune (Updated)");
                let cache: Vec<Value> =
                    read_device_json(&dev, Profile::folder().mounted_cache(), None).unwrap();
                assert_eq!(cache[0]["title"], "Dune (Updated)");
                assert_eq!(cache[0]["publisher"], "Ace Books");
            },
        );
    }
}
