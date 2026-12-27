//! Nickel's catalogue includes directory-backed audiobooks and store entries
//! which can be listed even when there is no downloadable file on the volume.
use crate::{DeviceBook, device_db, folder::Profile, kobo_covers};
use rusqlite::{Connection, Row, types::ValueRef};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::BTreeSet, path::Path};

pub(crate) fn json_bool(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        Value::Number(n) if n.as_i64() == Some(0) => Some(false),
        Value::Number(n) if n.as_i64() == Some(1) => Some(true),
        _ => None,
    }
}

/// Map legacy `KOBOTOUCHEXTENDED` driver keys onto their modern `KOBOTOUCH`
/// equivalents in-memory without modifying the on-disk file.
pub(crate) fn migrate_kte_options(settings: &mut Value) {
    let Some(map) = settings.as_object_mut() else {
        return;
    };
    if map.get("kepubify").is_none_or(Value::is_null)
        && let Some(val) = map.get("extra_features").cloned()
        && !val.is_null()
    {
        map.insert("kepubify".into(), val);
    }
    if map.get("affect_hyphenation").is_none_or(Value::is_null) {
        if map
            .get("disable_hyphenation")
            .and_then(json_bool)
            .unwrap_or(false)
        {
            map.insert("affect_hyphenation".into(), Value::Bool(true));
        } else if let Some(val) = map.get("hyphenate").cloned()
            && !val.is_null()
        {
            map.insert("affect_hyphenation".into(), val);
        }
    }
}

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
    migrate_kte_options(settings);
    let Some(old) = settings["extra_customization"].as_array() else {
        return;
    };
    if old.len() < 11
        || !matches!(old[0], Value::Null | Value::String(_))
        || !old[1..9].iter().all(Value::is_boolean)
    {
        return;
    }
    let (series, css, newer, title, rest) = match &old[9..] {
        [
            Value::Bool(fw),
            title @ (Value::Null | Value::String(_)),
            rest @ ..,
        ] => (true, false, *fw, title.as_str().unwrap_or_default(), rest),
        [
            Value::Bool(series),
            Value::Bool(fw),
            title @ (Value::Null | Value::String(_)),
            rest @ ..,
        ] => (
            *series,
            false,
            *fw,
            title.as_str().unwrap_or_default(),
            rest,
        ),
        [
            Value::Bool(series),
            Value::Bool(css),
            Value::Bool(fw),
            title @ (Value::Null | Value::String(_)),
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
    migrated[FIELDS[0]] = Value::String(old[0].as_str().unwrap_or_default().to_owned());
    for (key, value) in FIELDS[1..].iter().zip(&old[1..9]) {
        migrated[*key] = value.clone();
    }
    settings["extra_customization"] = Value::Array(rest.to_vec());
    for (key, value) in migrated.as_object().unwrap() {
        if settings.get(key).is_none() {
            settings[key] = value.clone();
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KoboBook {
    pub content_id: String,
    pub available_file: bool,
    pub sideloaded: bool,
    pub allows_shelves: bool,
    /// Original field names and values, including non-numeric series numbers.
    pub metadata: std::collections::BTreeMap<String, String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Visibility {
    #[serde(deserialize_with = "crate::folder::nullable_bool_false")]
    show_archived_books: bool,
    #[serde(deserialize_with = "crate::folder::nullable_bool_false")]
    show_previews: bool,
    #[serde(deserialize_with = "crate::folder::nullable_bool_false")]
    show_recommendations: bool,
}

fn field(r: &Row<'_>, name: &str) -> rusqlite::Result<Option<String>> {
    let idx = match r.as_ref().column_index(name) {
        Ok(idx) => idx,
        Err(rusqlite::Error::InvalidColumnName(_)) => return Ok(None),
        Err(e) => return Err(e),
    };
    match r.get_ref(idx)? {
        ValueRef::Text(v) => Ok(Some(
            std::str::from_utf8(v)
                .map_err(|e| rusqlite::Error::Utf8Error(idx, e))?
                .to_owned(),
        )),
        ValueRef::Integer(n) => Ok(Some(n.to_string())),
        ValueRef::Real(n) => Ok(Some(n.to_string())),
        ValueRef::Null | ValueRef::Blob(_) => Ok(None),
    }
}

fn validate_row_utf8(r: &Row<'_>) -> rusqlite::Result<()> {
    for i in 0..r.as_ref().column_count() {
        if let ValueRef::Text(v) = r.get_ref(i)? {
            std::str::from_utf8(v).map_err(|e| rusqlite::Error::Utf8Error(i, e))?;
        }
    }
    Ok(())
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
    fn visible(
        &self,
        r: &Row<'_>,
        downloaded: bool,
        access: i64,
        userid: Option<&str>,
    ) -> rusqlite::Result<bool> {
        let opt = &self.options;
        let expiry = field(r, "___ExpirationStatus")?;
        // Touch selects FavouritesIndex together with expiration from v16.
        // On reduced schemas calibre falls back to a query without expiry.
        let expired = expiry.as_deref() == Some("3")
            || (self.legacy || r.as_ref().column_index("FavouritesIndex").is_ok())
                && matches!(r.get_ref("___ExpirationStatus"), Ok(ValueRef::Null));
        let type6 = field(r, "ContentType")?.as_deref() == Some("6");
        if !self.legacy && (self.version >= 71 || self.overdrive) {
            let store = matches!(access, 1 | 2) || (self.overdrive && matches!(access, 8 | 9));
            return Ok(access == -1 && downloaded
                || store && (downloaded || opt.show_archived_books)
                || opt.show_previews && access == 6 && userid.is_some_and(|s| !s.is_empty())
                || opt.show_recommendations && matches!(access, -1 | 4 | 6) && userid == Some(""));
        }
        if !self.legacy && self.version >= 65 {
            return Ok((!expired || opt.show_archived_books && !type6)
                && (access == -1 && downloaded
                    || matches!(access, 1 | 2)
                    || opt.show_previews && access == 6 && userid.is_some_and(|s| !s.is_empty())
                    || opt.show_recommendations
                        && matches!(access, -1 | 4 | 6)
                        && userid == Some("")));
        }
        if self.version >= if self.legacy { 8 } else { 16 }
            && expired
            && (!opt.show_archived_books || type6)
        {
            return Ok(false);
        }
        Ok(self.version < 33
            || (access != 6 || opt.show_previews) && (downloaded || opt.show_recommendations))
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
        json_bool(&prefs["extra_customization"][6])
            .or_else(|| json_bool(&prefs["support_newer_firmware"]))
            .unwrap_or(false)
    } else {
        json_bool(&prefs["support_newer_firmware"]).unwrap_or(false)
    };
    if ver < 1 || (!allow_newer && ver > max) {
        return Err(format!(
            "Unsupported Kobo database version {ver} (expected 1–{max})"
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
            show_archived_books: json_bool(&conf[3]).unwrap_or(true),
            show_previews: !json_bool(&conf[4]).unwrap_or(false),
            show_recommendations: json_bool(&conf[5]).unwrap_or(false),
        }
    } else {
        serde_json::from_value(settings.clone()).unwrap_or_default()
    };
    let fw = kobo_covers::KoboVersion::read(main).firmware;
    let version = crate::kobo_db::db_version(db)?;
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
        validate_row_utf8(r)?;
        let content_id_idx = r.as_ref().column_index("ContentID")?;
        let id = match r.get_ref(content_id_idx)? {
            ValueRef::Text(v) => std::str::from_utf8(v)
                .map_err(|e| rusqlite::Error::Utf8Error(content_id_idx, e))?
                .to_owned(),
            _ => continue,
        };
        let mime = field(r, "MimeType")?.unwrap_or_default();
        let access = field(r, "Accessibility")?
            .and_then(|a| a.parse::<i64>().ok())
            .unwrap_or(-1);
        let downloaded = field(r, "IsDownloaded")?
            .map(|s| matches!(s.to_ascii_lowercase().as_str(), "1" | "true"))
            .unwrap_or(true);
        let userid = field(r, "___UserID")?;
        if !reader.visible(r, downloaded, access, userid.as_deref())? {
            continue;
        }
        let external = version >= 65 && field(r, "ExternalId")?.is_some_and(|s| !s.is_empty());
        let Some(path) = reader.path(
            &id,
            &field(r, "ContentType")?.unwrap_or_else(|| "6".into()),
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
        let entry = match crate::folder::verify_no_symlinks_within(root, &disk) {
            Ok(real) => Some(real),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => continue,
        };
        let available_file = entry.as_ref().is_some_and(|p| p.is_file());
        let mut groups = Vec::new();
        let mut allow = true;
        let mut add = |text: &str| groups.push(text.to_string());
        match field(r, "ReadStatus")?.as_deref() {
            Some("1") => add("Im_Reading"),
            Some("2") => add("Read"),
            Some("3") => add("Closed"),
            _ => (),
        }
        if field(r, "___ExpirationStatus")?.as_deref() == Some("3") {
            add("Expired");
            allow = false;
        }
        if field(r, "FavouritesIndex")?.as_deref() == Some("1") {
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
            } else if version >= 71 && matches!(access, 1 | 2) {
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
                            && let Some(s) = field(r, n)?
                        {
                            metadata.insert(n.into(), s);
                        }
                    }
                }
            }
        }
        let mut title = field(r, "Title")?.unwrap_or_else(|| "Unknown".into());
        if entry.is_none() && (downloaded || legacy) && !(legacy && mime == "Shortcover") {
            title = format!("FILE MISSING: {title}");
        }
        books.push(DeviceBook {
            title,
            authors: bindery_formats::split_authors(
                field(r, "Attribution")?.as_deref().unwrap_or("Unknown"),
            ),
            path,
            uuid: None,
            application_id: None,
            collections: groups,
            kobo: Some(Box::new(KoboBook {
                sideloaded: id.starts_with("file:///mnt/") || id.starts_with("/mnt/"),
                content_id: id,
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
                r.visible(row, true, -1, None)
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

    #[test]
    fn invalid_utf8_in_kobo_content_or_shelves_surfaces_corrupted_db_error() {
        let profiles: Vec<_> = ["KOBOTOUCH", "KOBO"]
            .into_iter()
            .map(|cfg| {
                crate::DRIVERS
                    .iter()
                    .find_map(|d| d.profile.as_ref().filter(|p| p.config == cfg))
                    .unwrap()
                    .clone()
            })
            .collect();

        for (label, setup) in [
            (
                "invalid UTF-8 Title",
                "CREATE TABLE content(ContentID, BookID, Title, Attribution, MimeType, IsDownloaded);
                 INSERT INTO content VALUES('file:///mnt/onboard/book.epub', NULL, CAST(X'41e3' AS TEXT), 'Author', 'application/epub+zip', 'true');",
            ),
            (
                "invalid UTF-8 ContentID",
                "CREATE TABLE content(ContentID, BookID, Title, Attribution, MimeType, IsDownloaded);
                 INSERT INTO content VALUES(CAST(X'41e3' AS TEXT), NULL, 'Good Title', 'Author', 'application/epub+zip', 'true');",
            ),
            (
                "invalid UTF-8 Attribution",
                "CREATE TABLE content(ContentID, BookID, Title, Attribution, MimeType, IsDownloaded);
                 INSERT INTO content VALUES('file:///mnt/onboard/book.epub', NULL, 'Good Title', CAST(X'41e3' AS TEXT), 'application/epub+zip', 'true');",
            ),
            (
                "invalid UTF-8 ShelfName",
                "CREATE TABLE content(ContentID, BookID, Title, Attribution, MimeType, IsDownloaded);
                 CREATE TABLE ShelfContent(ContentId, ShelfName, _IsDeleted);
                 INSERT INTO content VALUES('file:///mnt/onboard/book.epub', NULL, 'Good Title', 'Author', 'application/epub+zip', 'true');
                 INSERT INTO ShelfContent VALUES('file:///mnt/onboard/book.epub', CAST(X'41e3' AS TEXT), 'false');",
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            std::fs::create_dir_all(root.join(".kobo")).unwrap();
            std::fs::write(root.join("book.epub"), b"epub").unwrap();
            Connection::open(root.join(".kobo/KoboReader.sqlite"))
                .unwrap()
                .execute_batch(setup)
                .unwrap();

            for profile in &profiles {
                let err = crate::device_db::kobo(&root, &root, profile, false, &Value::Null)
                    .unwrap_err();
                assert_eq!(err.kind(), std::io::ErrorKind::InvalidData, "{label}");
                let msg = err.to_string();
                assert!(
                    msg.contains("The Kobo database is corrupted"),
                    "{label} ({}): {msg}",
                    profile.config
                );
                assert!(
                    msg.contains("sign back in"),
                    "{label} ({}): {msg}",
                    profile.config
                );
            }
        }
    }

    #[test]
    fn migrate_options_accepts_null_columns_and_title_in_all_three_layouts() {
        for (tail, expected_series, expected_css) in [
            (serde_json::json!([true, null]), true, false),
            (serde_json::json!([false, true, null]), false, false),
            (serde_json::json!([false, true, true, null]), false, true),
        ] {
            let mut old =
                serde_json::json!([null, true, false, true, false, true, true, false, true]);
            old.as_array_mut()
                .unwrap()
                .extend_from_slice(tail.as_array().unwrap());
            old.as_array_mut().unwrap().push(serde_json::json!("rest"));
            let mut settings = serde_json::json!({"extra_customization": old});
            migrate_options(&mut settings);
            assert_eq!(settings["collections_columns"], "");
            assert_eq!(settings["debugging_title"], "");
            assert_eq!(settings["update_series"], expected_series);
            assert_eq!(settings["update_device_metadata"], expected_series);
            assert_eq!(settings["modify_css"], expected_css);
            assert_eq!(settings["support_newer_firmware"], true);
            assert_eq!(settings["upload_covers"], true);
            assert_eq!(settings["extra_customization"], serde_json::json!(["rest"]));
        }
    }

    #[test]
    fn books_handles_zero_row_dbversion_and_integer_visibility_booleans() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join(".kobo")).unwrap();
        std::fs::write(root.join("book.epub"), b"epub").unwrap();
        let db = Connection::open(root.join(".kobo/KoboReader.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE dbversion (version INTEGER);
             CREATE TABLE content (ContentID, BookID, Title, Attribution, MimeType, Accessibility, IsDownloaded);
             INSERT INTO content VALUES ('file:///mnt/onboard/book.epub', NULL, 'Dune', 'Frank Herbert', 'application/epub+zip', -1, 'true');",
        )
        .unwrap();

        let profile = crate::DRIVERS
            .iter()
            .find_map(|d| d.profile.as_ref().filter(|p| p.config == "KOBOTOUCH"))
            .unwrap();
        let list = books(&root, &root, &db, profile, false, &Value::Null).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].title, "Dune");

        // Integer 0/1 booleans must deserialize Visibility cleanly without resetting all fields.
        db.execute("INSERT INTO dbversion VALUES (175)", [])
            .unwrap();
        db.execute(
            "INSERT INTO content VALUES ('store-archived', NULL, 'Archived Book', 'Auth', 'application/x-kobo-epub+zip', 1, 'false')",
            [],
        )
        .unwrap();
        let settings = serde_json::json!({
            "show_archived_books": 1,
            "show_previews": 0,
            "show_recommendations": 0
        });
        let list = books(&root, &root, &db, profile, false, &settings).unwrap();
        assert!(
            list.iter().any(|b| b.title == "Archived Book"),
            "show_archived_books: 1 must include archived store book: {list:?}"
        );
    }
}
