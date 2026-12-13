//! Nickel's catalogue includes directory-backed audiobooks and store entries
//! which can be listed even when there is no downloadable file on the volume.
use crate::{DeviceBook, device_db, folder::Profile, kobo_covers};
use rusqlite::{Connection, Row, types::ValueRef};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeSet, io, path::Path};

// KoboTouch used three positional layouts before switching to named options.
// Leave the original file alone until the user actually saves their settings.
pub(crate) fn migrate_options(settings: &mut Value) {
    const FIELDS: [&str; 9] = [
        "collections_columns",
        "create_collections",
        "delete_empty_collections",
        "upload_covers",
        "upload_grayscale",
        "keep_cover_aspect",
        "show_archived_books",
        "show_previews",
        "show_recommendations",
    ];
    let Some(old) = settings["extra_customization"].as_array() else {
        return;
    };
    if old.len() < 11 || !old[0].is_string() || !old[1..9].iter().all(Value::is_boolean) {
        return;
    }
    let (series, css, newer, title, rest) = match &old[9..] {
        [Value::Bool(fw), Value::String(title), rest @ ..] => {
            (true, false, *fw, title.as_str(), rest)
        }
        [
            Value::Bool(series),
            Value::Bool(fw),
            Value::String(title),
            rest @ ..,
        ] => (*series, false, *fw, title.as_str(), rest),
        [
            Value::Bool(series),
            Value::Bool(css),
            Value::Bool(fw),
            title,
            rest @ ..,
        ] => (*series, *css, *fw, title.as_str().unwrap_or_default(), rest),
        _ => return,
    };
    let mut migrated = serde_json::json!({
        "manage_collections": true,
        "update_series": series,
        "update_device_metadata": series,
        "modify_css": css,
        "support_newer_firmware": newer,
        "debugging_title": title,
    });
    for (key, value) in FIELDS.into_iter().zip(old) {
        migrated[key] = value.clone();
    }
    settings["extra_customization"] = Value::Array(rest.to_vec());
    for (key, value) in migrated.as_object().unwrap() {
        if settings.get(key).is_none() {
            settings[key] = value.clone();
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct KoboBook {
    pub content_id: String,
    pub mime: String,
    pub available_file: bool,
    pub sideloaded: bool,
    pub allows_shelves: bool,
    /// Original field names and values, including non-numeric series numbers.
    pub metadata: std::collections::BTreeMap<String, String>,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Visibility {
    #[serde(deserialize_with = "crate::folder::nullable_bool_false")]
    pub show_archived_books: bool,
    #[serde(deserialize_with = "crate::folder::nullable_bool_false")]
    pub show_previews: bool,
    #[serde(deserialize_with = "crate::folder::nullable_bool_false")]
    pub show_recommendations: bool,
}
impl Visibility {
    const FILE: &'static str = "device_drivers_KOBOTOUCH.py.json";
    pub fn load() -> io::Result<Self> {
        Ok(serde_json::from_value(crate::folder::config_file(Self::FILE)?).unwrap_or_default())
    }
    pub fn save(self) -> io::Result<()> {
        let dir = bindery_catalogue::preferences::config_dir()
            .ok_or_else(|| io::Error::other("Missing reader settings directory"))?;
        let _lock = crate::folder::driver_config_lock(&dir)?;
        let mut config = crate::folder::config_file(Self::FILE)?;
        if config.is_null() {
            config = serde_json::json!({});
        }
        let obj = config
            .as_object_mut()
            .ok_or_else(|| io::Error::other("Invalid KoboTouch settings"))?;
        for (name, v) in serde_json::to_value(self)?.as_object().unwrap() {
            obj.insert(name.clone(), v.clone());
        }
        crate::folder::save_json(&dir.join(Self::FILE), &config)
    }
}

fn field(r: &Row<'_>, name: &str) -> Option<String> {
    match r.get_ref(name).ok()? {
        ValueRef::Text(v) => Some(String::from_utf8_lossy(v).into_owned()),
        ValueRef::Integer(n) => Some(n.to_string()),
        ValueRef::Real(n) => Some(n.to_string()),
        _ => None,
    }
}

struct Reader {
    legacy: bool,
    version: i64,
    overdrive: bool,
    series_list: bool,
    stats: bool,
    tolino: bool,
    options: Visibility,
}

impl Reader {
    fn visible(&self, r: &Row<'_>, downloaded: bool, access: i64, userid: Option<&str>) -> bool {
        let opt = &self.options;
        let expiry = field(r, "___ExpirationStatus");
        // Touch selects FavouritesIndex together with expiration from v16.
        // On reduced schemas calibre falls back to a query without expiry.
        let expired = expiry.as_deref() == Some("3")
            || (self.legacy || r.as_ref().column_index("FavouritesIndex").is_ok())
                && matches!(r.get_ref("___ExpirationStatus"), Ok(ValueRef::Null));
        let type6 = field(r, "ContentType").as_deref() == Some("6");
        if !self.legacy && (self.version >= 71 || self.overdrive) {
            let store = matches!(access, 1 | 2) || (self.overdrive && matches!(access, 8 | 9));
            return access == -1 && downloaded
                || store && (downloaded || opt.show_archived_books)
                || opt.show_previews && access == 6 && userid.is_some_and(|s| !s.is_empty())
                || opt.show_recommendations && matches!(access, -1 | 4 | 6) && userid == Some("");
        }
        if !self.legacy && self.version >= 65 {
            return (!expired || opt.show_archived_books && !type6)
                && (access == -1 && downloaded
                    || matches!(access, 1 | 2)
                    || opt.show_previews && access == 6 && userid.is_some_and(|s| !s.is_empty())
                    || opt.show_recommendations
                        && matches!(access, -1 | 4 | 6)
                        && userid == Some(""));
        }
        if self.version >= if self.legacy { 8 } else { 16 }
            && expired
            && (!opt.show_archived_books || type6)
        {
            return false;
        }
        self.version < 33
            || (access != 6 || opt.show_previews) && (downloaded || opt.show_recommendations)
    }

    fn path(&self, id: &str, kind: &str, mime: &str, external: bool, card: bool) -> Option<String> {
        let p = id.strip_prefix("file://").unwrap_or(id);
        if p.starts_with("/mnt/") {
            return p
                .strip_prefix(if card { "/mnt/sd/" } else { "/mnt/onboard/" })
                .map(str::to_string);
        }
        if id.contains('/') || !matches!(kind, "6" | "10") {
            return None;
        }
        if card && external {
            return Some(format!("koboExtStorage/kepub/{id}"));
        }
        if card || external {
            return None;
        }
        match mime {
            "Shortcover" if kind == "6" => Some(format!("{id}.kobo")),
            "application/octet-stream" | "application/x-kobo-mp3z" if !self.legacy => {
                Some(format!(".kobo/audiobook/{id}"))
            }
            "audio/mpeg" if self.tolino => Some(format!(".kobo/audiobook/{id}")),
            "application/x-kobo-epub+zip" => Some(format!(".kobo/kepub/{id}")),
            "application/epub+zip" if self.tolino => Some(format!(".kobo/kepub/{id}")),
            _ => None,
        }
    }
}

pub(super) fn firmware(main: &Path) -> Vec<u32> {
    kobo_covers::version_info(main)
        .split(',')
        .nth(2)
        .unwrap_or("")
        .split('.')
        .map(str::parse)
        .collect::<Result<_, _>>()
        .unwrap_or_default()
}

/// Pre-shelf KOBO readers support targeted content edits, but not Touch
/// metadata or shelf writes. Never infer support from a missing version.
pub(super) fn pre_shelf(legacy: bool, version: i64) -> bool {
    legacy && (1..53).contains(&version)
}

/// All Kobo database writes must honor the model's schema and firmware limits.
/// KoboTouch checks the major/minor pair only. The last number is a build.
pub(crate) fn check_database(
    ver: i64,
    fw: &[u32],
    prefs: &Value,
    legacy: bool,
) -> Result<(), String> {
    let max = if legacy { 170 } else { 222 };
    let allow_newer = if legacy {
        prefs["extra_customization"][6]
            .as_bool()
            .or_else(|| prefs["support_newer_firmware"].as_bool())
            .unwrap_or(false)
    } else {
        prefs["support_newer_firmware"].as_bool().unwrap_or(false)
    };
    if ver < 53 || (!allow_newer && ver > max) {
        return Err(format!(
            "Unsupported Kobo database version {ver} (expected 53–{max})"
        ));
    }
    let major = fw.first().copied().unwrap_or_default();
    let minor = fw.get(1).copied().unwrap_or_default();
    if !legacy && !allow_newer && (major, minor) > (6, 0) {
        return Err(format!(
            "Kobo firmware {major}.{minor} is newer than supported. Database editing is disabled."
        ));
    }
    Ok(())
}

pub(super) fn supports_series_list(version: i64, fw: &[u32]) -> bool {
    version >= 136 && fw >= &[4, 20, 14601][..]
}

pub(crate) fn books(
    main: &Path,
    root: &Path,
    db: &Connection,
    profile: &Profile,
    card: bool,
    settings: &Value,
) -> rusqlite::Result<Vec<DeviceBook>> {
    let legacy = profile.config == "KOBO";
    let conf = &settings["extra_customization"];
    let options = if legacy {
        Visibility {
            show_archived_books: conf[3].as_bool().unwrap_or(true),
            show_previews: !conf[4].as_bool().unwrap_or(false),
            show_recommendations: conf[5].as_bool().unwrap_or(false),
        }
    } else {
        serde_json::from_value(settings.clone()).unwrap_or_default()
    };
    let fw = firmware(main);
    let version = if device_db::has(db, "dbversion", "version")? {
        db.query_row("SELECT version FROM dbversion LIMIT 1", [], |r| r.get(0))?
    } else {
        0
    };
    let reader = Reader {
        legacy,
        version,
        options,
        tolino: kobo_covers::is_tolino(profile.usb_product, Some(main)),
        overdrive: fw.as_slice() >= &[4, 0, 7523][..],
        series_list: supports_series_list(version, &fw),
        stats: version >= 168 && fw.as_slice() >= &[4, 32, 19501][..],
    };
    let columns: BTreeSet<String> = db
        .prepare("SELECT lower(name) FROM pragma_table_info('content')")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut shelves = if device_db::has(db, "ShelfContent", "ShelfName")? {
        device_db::groups(
            db,
            "SELECT ContentId,ShelfName FROM ShelfContent
             WHERE typeof(ContentId)='text' AND typeof(ShelfName)='text'
             AND lower(CAST(_IsDeleted AS TEXT)) IN ('false','0') ORDER BY ShelfName",
        )?
    } else {
        Default::default()
    };
    let mut stmt =
        db.prepare("SELECT * FROM content WHERE BookID IS NULL AND ContentID IS NOT NULL")?;
    let mut rows = stmt.query([])?;
    let mut books = Vec::new();
    while let Some(r) = rows.next()? {
        let Ok(id) = r.get::<_, String>("ContentID") else {
            continue;
        };
        let mime = field(r, "MimeType").unwrap_or_default();
        let access = field(r, "Accessibility")
            .and_then(|a| a.parse::<i64>().ok())
            .unwrap_or(-1);
        let downloaded = field(r, "IsDownloaded")
            .map(|s| matches!(s.to_ascii_lowercase().as_str(), "1" | "true"))
            .unwrap_or(true);
        let userid = field(r, "___UserID");
        if !reader.visible(r, downloaded, access, userid.as_deref()) {
            continue;
        }
        let external = version >= 65 && field(r, "ExternalId").is_some_and(|s| !s.is_empty());
        let Some(path) = reader.path(
            &id,
            &field(r, "ContentType").unwrap_or_else(|| "6".into()),
            &mime,
            external,
            card,
        ) else {
            continue;
        };
        if !device_db::local(&path) {
            continue;
        }
        let disk = root.join(&path);
        let entry = match disk.canonicalize() {
            Ok(real) if real.starts_with(root) => Some(real),
            Ok(_) => continue,
            Err(_) if disk.is_symlink() => continue,
            Err(_) => None,
        };
        let available_file = entry.as_ref().is_some_and(|p| p.is_file());
        let mut groups = Vec::new();
        let mut allow = true;
        let mut add = |text: &str| groups.push(text.to_string());
        match field(r, "ReadStatus").as_deref() {
            Some("1") => add("Im_Reading"),
            Some("2") => add("Read"),
            Some("3") => add("Closed"),
            _ => (),
        }
        if field(r, "___ExpirationStatus").as_deref() == Some("3") {
            add("Expired");
            allow = false;
        }
        if field(r, "FavouritesIndex").as_deref() == Some("1") {
            add("Shortlist");
        }
        if !legacy
            && matches!(
                mime.as_str(),
                "application/octet-stream" | "application/x-kobo-mp3z"
            )
        {
            add("Audiobook");
        }
        if !legacy && !downloaded {
            if (version < 56 && access <= 1) || (version >= 56 && access == -1) {
                add("Deleted");
                allow = false;
            } else if !legacy && version >= 71 && matches!(access, 1 | 2) {
                add("Archived");
                allow = true;
            }
        }
        match access {
            6 => {
                add(if !legacy && userid.as_deref() == Some("") {
                    "Recommendation"
                } else {
                    "Preview"
                });
                allow = false;
            }
            4 => {
                add("Recommendation");
                allow = false;
            }
            8 if !legacy => {
                add("Kobo Plus");
                allow = true;
            }
            9 if !legacy => {
                add("OverDrive");
                allow = true;
            }
            _ => (),
        }
        if allow && !legacy {
            groups.extend(shelves.remove(&id).unwrap_or_default());
        }
        let mut metadata = std::collections::BTreeMap::new();
        if !legacy {
            for (enabled, names) in [
                (true, &["Description", "Publisher", "DateCreated"][..]),
                (version >= 33, &["Language"]),
                (version >= 46, &["ISBN"]),
                (version >= 65, &["Series", "SeriesNumber", "Subtitle"]),
                (reader.series_list, &["SeriesID", "SeriesNumberFloat"]),
                (
                    reader.stats,
                    &[
                        "StorePages",
                        "StoreWordCount",
                        "StoreTimeToReadLowerEstimate",
                        "StoreTimeToReadUpperEstimate",
                    ],
                ),
            ] {
                if enabled {
                    for &n in names {
                        if columns.contains(&n.to_ascii_lowercase())
                            && let Some(s) = field(r, n)
                        {
                            metadata.insert(n.into(), s);
                        }
                    }
                }
            }
        }
        let mut title = field(r, "Title").unwrap_or_else(|| "Unknown".into());
        if entry.is_none() && (downloaded || legacy) && !(legacy && mime == "Shortcover") {
            title = format!("FILE MISSING: {title}");
        }
        books.push(DeviceBook {
            title,
            authors: field(r, "Attribution")
                .unwrap_or_else(|| "Unknown".into())
                .split('&')
                .map(|s| s.trim().into())
                .collect(),
            path,
            uuid: None,
            application_id: None,
            collections: groups,
            kobo: Some(Box::new(KoboBook {
                sideloaded: id.starts_with("file:///mnt/") || id.starts_with("/mnt/"),
                content_id: id,
                mime,
                available_file,
                allows_shelves: allow,
                metadata,
            })),
        });
    }
    Ok(books)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn firmware_guard_compares_major_minor_even_when_build_is_missing() {
        for fw in [&[7][..], &[6, 1]] {
            assert!(check_database(200, fw, &Value::Null, false).is_err());
        }
        for fw in [&[6, 0, 999999][..], &[], &[6]] {
            check_database(200, fw, &Value::Null, false).unwrap();
        }
        let prefs = serde_json::json!({"support_newer_firmware": true});
        check_database(200, &[7], &prefs, false).unwrap();
    }

    #[test]
    fn null_expiration_is_distinct_from_an_older_missing_column() {
        let db = Connection::open_in_memory().unwrap();
        let mut reader = Reader {
            legacy: false,
            version: 65,
            overdrive: false,
            series_list: false,
            stats: false,
            tolino: false,
            options: Visibility::default(),
        };
        let visible = |r: &Reader, fields: &str| {
            db.query_row(&format!("SELECT {fields}"), [], |row| {
                Ok(r.visible(row, true, -1, None))
            })
            .unwrap()
        };
        let null = "NULL AS ___ExpirationStatus, 6 AS ContentType, 0 AS FavouritesIndex";
        assert!(visible(
            &reader,
            "NULL AS ___ExpirationStatus, 6 AS ContentType"
        ));
        assert!(!visible(&reader, null));
        assert!(visible(&reader, "6 AS ContentType"));
        reader.options.show_archived_books = true;
        assert!(!visible(&reader, null));
        assert!(visible(
            &reader,
            "NULL AS ___ExpirationStatus, 16 AS ContentType, 0 AS FavouritesIndex"
        ));
        reader.version = 71;
        assert!(visible(&reader, null));
        reader.legacy = true;
        reader.version = 8;
        assert!(!visible(&reader, null));
    }
}
