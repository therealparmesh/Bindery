mod common;

use bindery_devices::{
    DRIVERS, DeviceBook, eject_mounted, folder, is_mtp_usb_device, kobo_catalogue, kobo_metadata,
    kobo_shelves,
};
use image::{ImageFormat, Rgb, RgbImage};
use rusqlite::Connection;
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

fn run_in_isolated_config(test_name: &str, env_guard: &str, body: impl FnOnce(&Path)) {
    if let Some(cfg) = common::isolated_config_dir(test_name, env_guard) {
        body(&cfg);
    }
}

fn kobo_profile(product: u16) -> folder::Profile {
    let mut profile = DRIVERS
        .iter()
        .find(|d| d.profile.as_ref().is_some_and(|p| p.config == "KOBOTOUCH"))
        .unwrap()
        .profile
        .clone()
        .unwrap();
    profile.usb_product = product;
    profile
}

fn kindle_profile(product: u16) -> folder::Profile {
    let mut profile = DRIVERS
        .iter()
        .find(|d| d.profile.as_ref().is_some_and(|p| p.config == "KINDLE2"))
        .unwrap()
        .profile
        .clone()
        .unwrap();
    profile.usb_product = product;
    profile
}

fn create_kobo_db(root: &Path, full_schema: bool) -> PathBuf {
    let kobo_dir = root.join(".kobo");
    fs::create_dir_all(&kobo_dir).unwrap();
    fs::write(
        kobo_dir.join("version"),
        "N418000000000,4.1.15,4.38.21908,4.1.15,4.1.15,00000000-0000-0000-0000-000000000389",
    )
    .unwrap();
    let db_path = kobo_dir.join("KoboReader.sqlite");
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE dbversion (version INTEGER); INSERT INTO dbversion VALUES (175);",
    )
    .unwrap();
    if full_schema {
        conn.execute_batch(
            "CREATE TABLE content (
                ContentID TEXT PRIMARY KEY,
                BookID TEXT,
                ContentType TEXT DEFAULT '6',
                MimeType TEXT DEFAULT 'application/epub+zip',
                Title TEXT,
                Attribution TEXT,
                Description TEXT,
                Publisher TEXT,
                DateCreated TEXT,
                ISBN TEXT,
                Language TEXT,
                Series TEXT,
                SeriesNumber TEXT,
                SeriesID TEXT,
                SeriesNumberFloat REAL,
                Subtitle TEXT,
                StorePages INTEGER,
                StoreWordCount INTEGER,
                StoreTimeToReadLowerEstimate INTEGER,
                StoreTimeToReadUpperEstimate INTEGER,
                Accessibility INTEGER DEFAULT -1,
                IsDownloaded TEXT DEFAULT 'true',
                ImageId TEXT
            );",
        )
        .unwrap();
    } else {
        conn.execute_batch(
            "CREATE TABLE content (
                ContentID TEXT PRIMARY KEY,
                BookID TEXT,
                ContentType TEXT DEFAULT '6',
                MimeType TEXT DEFAULT 'application/epub+zip',
                Title TEXT,
                Attribution TEXT,
                Series TEXT,
                SeriesNumber TEXT,
                Accessibility INTEGER DEFAULT -1,
                IsDownloaded TEXT DEFAULT 'true'
            );",
        )
        .unwrap();
    }
    conn.execute_batch(
        "CREATE TABLE Shelf (
            CreationDate TEXT,
            Id TEXT,
            InternalName TEXT,
            LastModified TEXT,
            Name TEXT PRIMARY KEY,
            Type TEXT,
            _IsDeleted TEXT DEFAULT 'false',
            _IsVisible TEXT DEFAULT 'true',
            _IsSynced TEXT DEFAULT 'false'
        );
        CREATE TABLE ShelfContent (
            ShelfName TEXT,
            ContentId TEXT,
            DateModified TEXT,
            _IsDeleted TEXT DEFAULT 'false',
            _IsSynced TEXT DEFAULT 'false',
            PRIMARY KEY (ShelfName, ContentId)
        );
        CREATE TABLE Activity (
            Id TEXT,
            Enabled TEXT,
            Type TEXT,
            Action INTEGER,
            Date TEXT,
            Data BLOB
        );",
    )
    .unwrap();
    db_path
}

fn create_minimal_epub(path: &Path, css: &str) {
    let file = File::create(path).unwrap();
    let mut zip = ZipWriter::new(file);
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let deflated =
        SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    zip.start_file("mimetype", stored).unwrap();
    zip.write_all(b"application/epub+zip").unwrap();
    zip.start_file("META-INF/container.xml", deflated).unwrap();
    zip.write_all(
        br#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#,
    )
    .unwrap();
    zip.start_file("OEBPS/content.opf", deflated).unwrap();
    zip.write_all(
        br#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Style Book</dc:title>
    <dc:creator>Author One</dc:creator>
    <dc:language>en</dc:language>
    <dc:identifier id="uid">urn:uuid:11111111-1111-1111-1111-111111111111</dc:identifier>
  </metadata>
  <manifest>
    <item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
    <item id="css" href="style.css" media-type="text/css"/>
  </manifest>
  <spine><itemref idref="ch1"/></spine>
</package>"#,
    )
    .unwrap();
    zip.start_file("OEBPS/ch1.xhtml", deflated).unwrap();
    zip.write_all(
        br#"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml"><head><link rel="stylesheet" href="style.css"/></head><body><p>Hello</p></body></html>"#,
    )
    .unwrap();
    zip.start_file("OEBPS/style.css", deflated).unwrap();
    zip.write_all(css.as_bytes()).unwrap();
    zip.finish().unwrap();
}

fn create_minimal_mobi(path: &Path, text_len: u32, asin: &str) {
    // Build a minimal valid PalmDOC + MOBI header with EXTH 113 (ASIN) and 501 (CDE=EBOK)
    let mut header = vec![0u8; 94];
    header[..4].copy_from_slice(b"TEST");
    header[60..68].copy_from_slice(b"BOOKMOBI");
    header[76..78].copy_from_slice(&2u16.to_be_bytes());
    let rec0_start: u32 = 94;
    let mut exth = Vec::new();
    exth.extend_from_slice(b"EXTH");
    let mut records = Vec::new();
    for (kind, val) in [(113u32, asin.as_bytes()), (501u32, b"EBOK")] {
        records.extend_from_slice(&kind.to_be_bytes());
        records.extend_from_slice(&((8 + val.len()) as u32).to_be_bytes());
        records.extend_from_slice(val);
    }
    let exth_len = (12 + records.len()) as u32;
    exth.extend_from_slice(&exth_len.to_be_bytes());
    exth.extend_from_slice(&2u32.to_be_bytes());
    exth.extend_from_slice(&records);

    let mobi_hdr_len: u32 = 232;
    let mut rec0 = vec![0u8; 16 + mobi_hdr_len as usize];
    rec0[4..8].copy_from_slice(&text_len.to_be_bytes());
    rec0[16..20].copy_from_slice(b"MOBI");
    rec0[20..24].copy_from_slice(&mobi_hdr_len.to_be_bytes());
    rec0[0x68..0x6c].copy_from_slice(&6u32.to_be_bytes());
    rec0[0x80..0x84].copy_from_slice(&0x40u32.to_be_bytes()); // has EXTH
    rec0.extend_from_slice(&exth);

    let rec0_end = rec0_start + rec0.len() as u32;
    header[78..82].copy_from_slice(&rec0_start.to_be_bytes());
    header[86..90].copy_from_slice(&rec0_end.to_be_bytes());

    let mut out = header;
    out.extend_from_slice(&rec0);
    out.extend_from_slice(b"BODY");
    fs::write(path, out).unwrap();
}

#[test]
fn kobo_metadata_sync_updates_series_subtitle_stats_core_and_handles_old_schema() {
    run_in_isolated_config(
        "kobo_metadata_sync_updates_series_subtitle_stats_core_and_handles_old_schema",
        "BINDERY_PARITY_KOBO_META_CHILD",
        |cfg| {
            let dir = tempfile::tempdir().unwrap();
            let lib = dir.path().join("Library");
            let dev = dir.path().join("Kobo");
            bindery_catalogue::create(&lib).unwrap();
            fs::create_dir_all(&dev).unwrap();

            // Missing DB returns Ok(default)
            let empty_report =
                kobo_metadata::sync_for_device(&dev, &lib, &[], "KOBOTOUCH", None).unwrap();
            assert_eq!(empty_report, kobo_metadata::SyncReport::default());

            let src = dir.path().join("book.txt");
            fs::write(&src, "content").unwrap();
            let id =
                bindery_catalogue::add(&lib, &src, &bindery_catalogue::Import::default()).unwrap();
            let mut fields = BTreeMap::new();
            fields.insert("title".into(), "Dune Messiah".into());
            fields.insert("authors".into(), "Frank Herbert".into());
            fields.insert("series".into(), "Dune Chronicles".into());
            fields.insert("series_index".into(), "2.5".into());
            fields.insert("publisher".into(), "Chilton".into());
            fields.insert("comments".into(), "Second novel in the Dune saga.".into());
            fields.insert("identifiers".into(), "isbn:9780441172696".into());
            fields.insert("languages".into(), "eng".into());
            fields.insert("pubdate".into(), "1969-10-15T00:00:00+00:00".into());
            bindery_catalogue::edit(&lib, id, &fields, None).unwrap();

            let db_path = create_kobo_db(&dev, true);
            let conn = Connection::open(&db_path).unwrap();
            conn.execute(
                "INSERT INTO content (ContentID, BookID, Title, Attribution, Series, SeriesNumber) \
                 VALUES ('file:///mnt/onboard/Herbert/Dune Messiah.epub', NULL, 'Old Title', 'Old Author', NULL, NULL)",
                [],
            )
            .unwrap();
            // Also insert a purchased store kepub row
            conn.execute(
                "INSERT INTO content (ContentID, BookID, Title, Attribution, MimeType) \
                 VALUES ('store-kepub-uuid-1', NULL, 'Store Original', 'Store Author', 'application/x-kobo-epub+zip')",
                [],
            )
            .unwrap();
            drop(conn);

            // Configure KOBOTOUCH metadata sync
            fs::write(
                cfg.join("device_drivers_KOBOTOUCH.py.json"),
                serde_json::to_vec(&json!({
                    "update_device_metadata": true,
                    "update_series": false,
                    "force_series_id": true,
                    "use_series_index_template": true,
                    "series_index_template": "{series_index}",
                    "update_subtitle": true,
                    "subtitle_template": "{series} #{series_index}",
                    "update_bookstats": true,
                    "bookstats_pagecount_template": "320",
                    "bookstats_wordcount_template": "85000",
                    "bookstats_timetoread_lower_template": "4.25",
                    "bookstats_timetoread_upper_template": "6",
                    "update_core_metadata": true,
                    "update_purchased_kepubs": false
                }))
                .unwrap(),
            )
            .unwrap();

            let books = vec![
                DeviceBook {
                    title: "Old Title".into(),
                    authors: vec!["Old Author".into()],
                    path: "Herbert/Dune Messiah.epub".into(),
                    uuid: None,
                    application_id: Some(id),
                    kobo: None,
                    collections: vec![],
                },
                DeviceBook {
                    title: "Store Original".into(),
                    authors: vec!["Store Author".into()],
                    path: ".kobo/kepub/store-kepub-uuid-1".into(),
                    uuid: None,
                    application_id: Some(id),
                    kobo: Some(Box::new(kobo_catalogue::KoboBook {
                        content_id: "store-kepub-uuid-1".into(),
                        available_file: false,
                        sideloaded: false,
                        allows_shelves: true,
                        metadata: BTreeMap::new(),
                    })),
                    collections: vec![],
                },
            ];

            let report =
                kobo_metadata::sync_for_device(&dev, &lib, &books, "KOBOTOUCH", None).unwrap();
            assert_eq!(report.matched, 2);
            assert_eq!(report.updated, 1);

            struct KoboRow {
                title: String,
                attribution: String,
                series: String,
                series_number: String,
                series_id: String,
                series_number_float: f64,
                subtitle: String,
                pages: i64,
                words: i64,
                ttr_lower: f64,
                ttr_upper: i64,
                publisher: String,
                isbn: String,
                language: String,
            }
            let conn = Connection::open(&db_path).unwrap();
            let row = conn
                .query_row(
                    "SELECT Title, Attribution, Series, SeriesNumber, SeriesID, SeriesNumberFloat, Subtitle, \
                            StorePages, StoreWordCount, StoreTimeToReadLowerEstimate, StoreTimeToReadUpperEstimate, \
                            Publisher, ISBN, Language \
                     FROM content WHERE ContentID = 'file:///mnt/onboard/Herbert/Dune Messiah.epub'",
                    [],
                    |r| {
                        Ok(KoboRow {
                            title: r.get(0)?,
                            attribution: r.get(1)?,
                            series: r.get(2)?,
                            series_number: r.get(3)?,
                            series_id: r.get(4)?,
                            series_number_float: r.get(5)?,
                            subtitle: r.get(6)?,
                            pages: r.get(7)?,
                            words: r.get(8)?,
                            ttr_lower: r.get(9)?,
                            ttr_upper: r.get(10)?,
                            publisher: r.get(11)?,
                            isbn: r.get(12)?,
                            language: r.get(13)?,
                        })
                    },
                )
                .unwrap();
            assert_eq!(row.title, "Dune Messiah");
            assert_eq!(row.attribution, "Frank Herbert");
            assert_eq!(row.series, "Dune Chronicles");
            assert_eq!(row.series_number, "2.5");
            assert_eq!(row.series_id, "Dune Chronicles");
            assert!((row.series_number_float - 2.5).abs() < 1e-6);
            assert_eq!(row.subtitle, "Dune Chronicles #2.5");
            assert_eq!(row.pages, 320);
            assert_eq!(row.words, 85000);
            assert_eq!(row.ttr_lower, 4.25);
            assert_eq!(row.ttr_upper, 6);
            assert_eq!(row.publisher, "Chilton");
            assert_eq!(row.isbn, "9780441172696");
            assert_eq!(row.language, "en");

            // Purchased store kepub must stay completely untouched when both
            // update_purchased_kepubs and update_series are false (calibre driver.py:3286-3291).
            let (store_title, store_series): (String, Option<String>) = conn
                .query_row(
                    "SELECT Title, Series FROM content WHERE ContentID = 'store-kepub-uuid-1'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(store_title, "Store Original");
            assert_eq!(store_series, None);
            drop(conn);

            // Enabling update_series updates only Series on the purchased store kepub
            // while keeping core metadata untouched when update_purchased_kepubs is false.
            let prefs_path = cfg.join("device_drivers_KOBOTOUCH.py.json");
            let mut prefs: serde_json::Value =
                serde_json::from_slice(&fs::read(&prefs_path).unwrap()).unwrap();
            prefs["update_series"] = json!(true);
            fs::write(&prefs_path, serde_json::to_vec(&prefs).unwrap()).unwrap();
            let series_report =
                kobo_metadata::sync_for_device(&dev, &lib, &books, "KOBOTOUCH", None).unwrap();
            assert_eq!(series_report.matched, 2);
            assert_eq!(series_report.updated, 1);
            let conn = Connection::open(&db_path).unwrap();
            let (store_title, store_series): (String, Option<String>) = conn
                .query_row(
                    "SELECT Title, Series FROM content WHERE ContentID = 'store-kepub-uuid-1'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(store_title, "Store Original");
            assert_eq!(store_series.as_deref(), Some("Dune Chronicles"));
            drop(conn);

            // Second sync with unchanged library metadata is a no-op (report.updated == 0)
            let noop_report =
                kobo_metadata::sync_for_device(&dev, &lib, &books, "KOBOTOUCH", None).unwrap();
            assert_eq!(noop_report.matched, 2);
            assert_eq!(noop_report.updated, 0);

            // device_db plugboard transforms metadata written to KoboReader.sqlite
            Connection::open(lib.join("metadata.db"))
                .unwrap()
                .execute(
                    "INSERT OR REPLACE INTO preferences(key,val) VALUES('plugboards',?)",
                    [json!({"device_db": {"KOBOTOUCH": [["[{series} {series_index}] {title}", "title"]]}}).to_string()],
                )
                .unwrap();
            let prefs_path = cfg.join("device_drivers_KOBOTOUCH.py.json");
            let mut prefs: serde_json::Value =
                serde_json::from_slice(&fs::read(&prefs_path).unwrap()).unwrap();
            prefs["subtitle_template"] = json!("{title}");
            prefs["bookstats_pagecount_template"] = json!("");
            fs::write(&prefs_path, prefs.to_string()).unwrap();
            let pb_report =
                kobo_metadata::sync_for_device(&dev, &lib, &books, "KOBOTOUCH", None).unwrap();
            assert_eq!(pb_report.updated, 1);
            let conn = Connection::open(&db_path).unwrap();
            let pb_title: String = conn
                .query_row(
                    "SELECT Title FROM content WHERE ContentID = 'file:///mnt/onboard/Herbert/Dune Messiah.epub'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(pb_title, "[Dune Chronicles 2.5] Dune Messiah");
            let pair:(String,Option<i64>)=conn.query_row("SELECT Subtitle,StorePages FROM content WHERE ContentID='file:///mnt/onboard/Herbert/Dune Messiah.epub'",[],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
            assert_eq!(pair, ("Dune Messiah".into(), None));
            drop(conn);

            // Removing a library date or the enabled subtitle template must clear
            // the previous value rather than leaving stale metadata on the reader.
            prefs["subtitle_template"] = serde_json::Value::Null;
            fs::write(&prefs_path, prefs.to_string()).unwrap();
            bindery_catalogue::edit(&lib, id, &[("pubdate".into(), String::new())].into(), None)
                .unwrap();
            let db = Connection::open(lib.join("metadata.db")).unwrap();
            db.execute(
                "UPDATE comments SET text = '  keep spacing  ' WHERE book=?",
                [id],
            )
            .unwrap();
            drop(db);
            kobo_metadata::sync_for_device(&dev, &lib, &books, "KOBOTOUCH", None).unwrap();
            let conn = Connection::open(&db_path).unwrap();
            let row: (Option<String>, Option<String>,String) = conn.query_row(
                "SELECT Subtitle, DateCreated, Description FROM content WHERE ContentID='file:///mnt/onboard/Herbert/Dune Messiah.epub'",
                [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
            assert_eq!(row, (None, None, "  keep spacing  ".into()));
            drop(conn);

            // Older Kobo DB schema without SeriesNumberFloat/Subtitle/StorePages must still work
            let old_dev = dir.path().join("OldKobo");
            let old_db = create_kobo_db(&old_dev, false);
            let old_conn = Connection::open(&old_db).unwrap();
            old_conn
                .execute(
                    "INSERT INTO content (ContentID, BookID, Title, Attribution) \
                     VALUES ('file:///mnt/sd/Herbert/Dune Messiah.epub', NULL, 'Old', 'Old')",
                    [],
                )
                .unwrap();
            drop(old_conn);

            let old_report =
                kobo_metadata::sync_for_device(&old_dev, &lib, &books[..1], "KOBOTOUCH", None)
                    .unwrap();
            assert_eq!(old_report.updated, 1);
            let old_conn = Connection::open(&old_db).unwrap();
            let (series, num): (String, String) = old_conn
                .query_row(
                    "SELECT Series, SeriesNumber FROM content WHERE ContentID = 'file:///mnt/sd/Herbert/Dune Messiah.epub'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(series, "Dune Chronicles");
            assert_eq!(num, "2.5");
        },
    );
}

#[test]
fn kobo_shelves_template_sync_all_and_delete_empty_bookshelves() {
    run_in_isolated_config(
        "kobo_shelves_template_sync_all_and_delete_empty_bookshelves",
        "BINDERY_PARITY_KOBO_SHELVES_CHILD",
        |cfg| {
            let dir = tempfile::tempdir().unwrap();
            let lib = dir.path().join("Library");
            let dev = dir.path().join("Kobo");
            bindery_catalogue::create(&lib).unwrap();
            fs::create_dir_all(dev.join("Books")).unwrap();

            let src = dir.path().join("book.txt");
            fs::write(&src, "hello").unwrap();
            let id =
                bindery_catalogue::add(&lib, &src, &bindery_catalogue::Import::default()).unwrap();
            let mut fields = BTreeMap::new();
            fields.insert("title".into(), "Foundation".into());
            fields.insert("authors".into(), "Isaac Asimov".into());
            fields.insert("tags".into(), "SciFi, IgnoredShelf".into());
            fields.insert("series".into(), "Foundation Series".into());
            bindery_catalogue::edit(&lib, id, &fields, None).unwrap();

            fs::write(dev.join("Books/Foundation.epub"), b"epub").unwrap();
            let db_path = create_kobo_db(&dev, true);
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "INSERT INTO content (ContentID, BookID, Title, Attribution) \
                 VALUES ('file:///mnt/onboard/Books/Foundation.epub', NULL, 'Foundation', 'Isaac Asimov');
                 INSERT INTO Shelf (CreationDate, Id, InternalName, LastModified, Name, Type, _IsDeleted, _IsVisible, _IsSynced) VALUES
                   ('2025-01-01T00:00:00Z', 'StaleUnsynced', 'StaleUnsynced', '2025-01-01T00:00:00Z', 'StaleUnsynced', 'UserTag', 'false', 'true', 'false'),
                   ('2025-01-01T00:00:00Z', 'StaleSynced', 'StaleSynced', '2025-01-01T00:00:00Z', 'StaleSynced', 'UserTag', 'false', 'true', 'true'),
                   ('2025-01-01T00:00:00Z', 'Shortlist', 'Shortlist', '2025-01-01T00:00:00Z', 'Shortlist', 'UserTag', 'false', 'true', 'false'),
                   ('2025-01-01T00:00:00Z', 'SysShelf', 'SysShelf', '2025-01-01T00:00:00Z', 'SysShelf', 'SystemTag', 'false', 'true', 'false'),
                   ('2025-01-01T00:00:00Z', 'Ordinary', 'Ordinary', '2025-01-01T00:00:00Z', 'Ordinary', 'UserTag', 'false', 'true', 'false'),
                   ('2025-01-01T00:00:00Z', 'KeepEmpty', 'KeepEmpty', '2025-01-01T00:00:00Z', 'KeepEmpty', 'UserTag', 'false', 'true', 'false');
                 INSERT INTO ShelfContent (ShelfName, ContentId, DateModified, _IsDeleted, _IsSynced) VALUES
                   ('StaleUnsynced', 'file:///mnt/onboard/Books/Foundation.epub', '2025-01-01T00:00:00Z', 'false', 'false'),
                   ('StaleSynced', 'file:///mnt/onboard/Books/Foundation.epub', '2025-01-01T00:00:00Z', 'false', 'true');
                 INSERT INTO Activity (Id, Enabled, Type, Action, Date) VALUES
                   ('StaleUnsynced', 'true', 'Shelf', 1, '2025-01-01T00:00:00Z'),
                   ('StaleSynced', 'true', 'Shelf', 1, '2025-01-01T00:00:00Z');",
            )
            .unwrap();
            drop(conn);

            fs::write(
                cfg.join("device_drivers_KOBOTOUCH.py.json"),
                serde_json::to_vec(&json!({
                    "manage_collections": true,
                    "use_collections_columns": true,
                    "collections_columns": "tags",
                    "use_collections_template": true,
                    "collections_template": "{series}:@:TemplateShelf",
                    "create_collections": true,
                    "delete_empty_collections": true,
                    "ignore_collections_names": "IgnoredShelf, KeepEmpty"
                }))
                .unwrap(),
            )
            .unwrap();

            let books = vec![DeviceBook {
                title: "Foundation".into(),
                authors: vec!["Isaac Asimov".into()],
                path: "Books/Foundation.epub".into(),
                uuid: None,
                application_id: Some(id),
                kobo: None,
                collections: vec![],
            }];

            let ordinary_shelf_exists = || {
                Connection::open(&db_path).unwrap().query_row(
                    "SELECT EXISTS(SELECT 1 FROM Shelf WHERE Name='Ordinary' AND _IsDeleted='false')",
                    [], |r| r.get::<_,bool>(0),
                ).unwrap()
            };
            for prefs in [json!({}), json!({"manage_device_metadata":"manual"})] {
                fs::write(cfg.join("global.py.json"), prefs.to_string()).unwrap();
                assert_eq!(
                    kobo_shelves::sync_all_for_device(&dev, 0, &lib, &[], "KOBOTOUCH", None)
                        .unwrap(),
                    0
                );
                assert!(ordinary_shelf_exists());
            }
            fs::write(
                cfg.join("global.py.json"),
                br#"{"manage_device_metadata":"on_connect"}"#,
            )
            .unwrap();

            let changes =
                kobo_shelves::sync_all_for_device(&dev, 0, &lib, &books, "KOBOTOUCH", None)
                    .unwrap();
            assert!(changes > 0);
            assert!(!ordinary_shelf_exists());

            let conn = Connection::open(&db_path).unwrap();
            let mut stmt = conn
                .prepare("SELECT ShelfName FROM ShelfContent WHERE _IsDeleted = 'false' ORDER BY ShelfName")
                .unwrap();
            let active_links: Vec<String> = stmt
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert_eq!(
                active_links,
                vec!["Foundation Series", "SciFi", "TemplateShelf"]
            );

            // StaleUnsynced was empty and unsynced -> deleted from Shelf and Activity
            let unsynced_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM Shelf WHERE Name = 'StaleUnsynced'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(unsynced_count, 0);

            // StaleSynced was empty and synced -> soft-deleted (_IsDeleted = 'true')
            let synced_deleted: String = conn
                .query_row(
                    "SELECT _IsDeleted FROM Shelf WHERE Name = 'StaleSynced'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(synced_deleted, "true");

            // Activity rows for deleted shelves were cleaned
            let activity_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM Activity WHERE Type = 'Shelf'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(activity_count, 0);

            // Protected, SystemTag, and ignored empty shelves remain untouched
            for preserved in ["Shortlist", "SysShelf", "KeepEmpty"] {
                let deleted: String = conn
                    .query_row(
                        "SELECT _IsDeleted FROM Shelf WHERE Name = ?",
                        [preserved],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(deleted, "false", "shelf {preserved} must be preserved");
            }

            // A fresh empty shelf is removed on the next sync_all_for_device pass while KeepEmpty stays
            conn.execute(
                "INSERT INTO Shelf (CreationDate, Id, InternalName, LastModified, Name, Type, _IsDeleted, _IsVisible, _IsSynced) \
                 VALUES ('2025-01-01T00:00:00Z', 'ExtraEmpty', 'ExtraEmpty', '2025-01-01T00:00:00Z', 'ExtraEmpty', 'UserTag', 'false', 'true', 'false')",
                [],
            )
            .unwrap();
            drop(stmt);
            drop(conn);
            let removed =
                kobo_shelves::sync_all_for_device(&dev, 0, &lib, &books, "KOBOTOUCH", None)
                    .unwrap();
            assert_eq!(removed, 1);

            // Omitted manage_collections defaults to true consistently with configured()
            let conn = Connection::open(&db_path).unwrap();
            conn.execute("DELETE FROM ShelfContent", []).unwrap();
            drop(conn);
            fs::write(
                cfg.join("device_drivers_KOBOTOUCH.py.json"),
                serde_json::to_vec(&json!({
                    "use_collections_columns": true,
                    "collections_columns": "tags",
                    "create_collections": true
                }))
                .unwrap(),
            )
            .unwrap();
            let omitted_changes =
                kobo_shelves::sync_all_for_device(&dev, 0, &lib, &books, "KOBOTOUCH", None)
                    .unwrap();
            assert!(omitted_changes > 0);
            fs::write(
                cfg.join("global.py.json"),
                br#"{"manage_device_metadata":"on_send"}"#,
            )
            .unwrap();
            let sent =
                folder::send_mounted(&dev, &lib, id, &kobo_profile(0x4232), folder::Storage::Main)
                    .unwrap();
            let conn = Connection::open(&db_path).unwrap();
            let future_id = format!("file:///mnt/onboard/{}", sent.path);
            assert!(
                !conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM content WHERE ContentID=?)",
                        [&future_id],
                        |r| r.get::<_, bool>(0)
                    )
                    .unwrap()
            );
            assert!(conn.query_row("SELECT EXISTS(SELECT 1 FROM ShelfContent WHERE ContentId=? AND ShelfName='SciFi')",[future_id],|r|r.get::<_,bool>(0)).unwrap());
        },
    );
}

#[test]
fn kobo_shelves_skips_localized_protected_internal_name_without_rollback() {
    run_in_isolated_config(
        "kobo_shelves_skips_localized_protected_internal_name_without_rollback",
        "BINDERY_PARITY_KOBO_LOCALIZED_SHELF_CHILD",
        |cfg| {
            let dir = tempfile::tempdir().unwrap();
            let lib = dir.path().join("Library");
            let dev = dir.path().join("Kobo");
            bindery_catalogue::create(&lib).unwrap();
            fs::create_dir_all(dev.join("Books")).unwrap();

            let src = dir.path().join("book.txt");
            fs::write(&src, "hello").unwrap();
            let id1 =
                bindery_catalogue::add(&lib, &src, &bindery_catalogue::Import::default()).unwrap();
            let mut f1 = BTreeMap::new();
            f1.insert("title".into(), "Book One".into());
            f1.insert("authors".into(), "Author A".into());
            // Book 1 desires SciFi (normal) and is currently on localized Favoris (InternalName=Shortlist) + StaleUser
            f1.insert("tags".into(), "SciFi".into());
            bindery_catalogue::edit(&lib, id1, &f1, None).unwrap();

            let id2 =
                bindery_catalogue::add(&lib, &src, &bindery_catalogue::Import::default()).unwrap();
            let mut f2 = BTreeMap::new();
            f2.insert("title".into(), "Book Two".into());
            f2.insert("authors".into(), "Author B".into());
            // Book 2 desires Favoris (collides with localized Shortlist!) AND Classics (normal)
            f2.insert("tags".into(), "Favoris, Classics".into());
            bindery_catalogue::edit(&lib, id2, &f2, None).unwrap();

            fs::write(dev.join("Books/One.epub"), b"epub1").unwrap();
            fs::write(dev.join("Books/Two.epub"), b"epub2").unwrap();
            let db_path = create_kobo_db(&dev, true);
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "INSERT INTO content (ContentID, BookID, Title, Attribution) VALUES
                   ('file:///mnt/onboard/Books/One.epub', NULL, 'Book One', 'Author A'),
                   ('file:///mnt/onboard/Books/Two.epub', NULL, 'Book Two', 'Author B');
                 INSERT INTO Shelf (CreationDate, Id, InternalName, LastModified, Name, Type, _IsDeleted, _IsVisible, _IsSynced) VALUES
                   ('2025-01-01T00:00:00Z', 'Favoris', 'Shortlist', '2025-01-01T00:00:00Z', 'Favoris', 'UserTag', 'false', 'true', 'false'),
                   ('2025-01-01T00:00:00Z', 'StaleUser', 'StaleUser', '2025-01-01T00:00:00Z', 'StaleUser', 'UserTag', 'false', 'true', 'false');
                 INSERT INTO ShelfContent (ShelfName, ContentId, DateModified, _IsDeleted, _IsSynced) VALUES
                   ('Favoris', 'file:///mnt/onboard/Books/One.epub', '2025-01-01T00:00:00Z', 'false', 'false'),
                   ('StaleUser', 'file:///mnt/onboard/Books/One.epub', '2025-01-01T00:00:00Z', 'false', 'false');",
            )
            .unwrap();
            drop(conn);

            fs::write(
                cfg.join("global.py.json"),
                serde_json::to_vec(&json!({ "manage_device_metadata": "on_connect" })).unwrap(),
            )
            .unwrap();
            fs::write(
                cfg.join("device_drivers_KOBOTOUCH.py.json"),
                serde_json::to_vec(&json!({
                    "manage_collections": true,
                    "use_collections_columns": true,
                    "collections_columns": "tags",
                    "create_collections": true
                }))
                .unwrap(),
            )
            .unwrap();

            let books = vec![
                DeviceBook {
                    title: "Book One".into(),
                    authors: vec!["Author A".into()],
                    path: "Books/One.epub".into(),
                    uuid: None,
                    application_id: Some(id1),
                    kobo: None,
                    collections: vec![],
                },
                DeviceBook {
                    title: "Book Two".into(),
                    authors: vec!["Author B".into()],
                    path: "Books/Two.epub".into(),
                    uuid: None,
                    application_id: Some(id2),
                    kobo: None,
                    collections: vec![],
                },
            ];

            let changes =
                kobo_shelves::sync_all_for_device(&dev, 0, &lib, &books, "KOBOTOUCH", None)
                    .unwrap();
            assert_eq!(changes, 3, "SciFi added, StaleUser removed, Classics added");

            let conn = Connection::open(&db_path).unwrap();
            let mut stmt = conn
                .prepare(
                    "SELECT ShelfName FROM ShelfContent WHERE ContentId = ? AND _IsDeleted = 'false' ORDER BY ShelfName",
                )
                .unwrap();
            let b1_shelves: Vec<String> = stmt
                .query_map(["file:///mnt/onboard/Books/One.epub"], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert_eq!(b1_shelves, vec!["Favoris", "SciFi"]);

            let b2_shelves: Vec<String> = stmt
                .query_map(["file:///mnt/onboard/Books/Two.epub"], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert_eq!(b2_shelves, vec!["Classics"]);
        },
    );
}

#[test]
fn kobo_legacy_device_uses_kobo_config_extra_customization_and_170_db_cap() {
    run_in_isolated_config(
        "kobo_legacy_device_uses_kobo_config_extra_customization_and_170_db_cap",
        "BINDERY_PARITY_KOBO_LEGACY_SHELF_CHILD",
        |cfg| {
            let dir = tempfile::tempdir().unwrap();
            let lib = dir.path().join("Library");
            let dev = dir.path().join("LegacyKobo");
            bindery_catalogue::create(&lib).unwrap();
            fs::create_dir_all(dev.join("Books")).unwrap();

            let src = dir.path().join("book.txt");
            fs::write(&src, "hello").unwrap();
            let id =
                bindery_catalogue::add(&lib, &src, &bindery_catalogue::Import::default()).unwrap();
            let mut fields = BTreeMap::new();
            fields.insert("title".into(), "Legacy Book".into());
            fields.insert("authors".into(), "Author".into());
            fields.insert("tags".into(), "LegacyTag".into());
            fields.insert("series".into(), "TouchSeries".into());
            bindery_catalogue::edit(&lib, id, &fields, None).unwrap();

            fs::write(dev.join("Books/Legacy.epub"), b"epub").unwrap();
            let db_path = create_kobo_db(&dev, true);
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "UPDATE dbversion SET version = 171;
                 INSERT INTO content (ContentID, BookID, Title, Attribution)
                   VALUES ('file:///mnt/onboard/Books/Legacy.epub', NULL, 'Legacy Book', 'Author');",
            )
            .unwrap();
            drop(conn);

            // KOBOTOUCH uses series; legacy KOBO uses extra_customization[0] = "tags" (collections_columns unset!)
            fs::write(
                cfg.join("device_drivers_KOBOTOUCH.py.json"),
                serde_json::to_vec(&json!({
                    "manage_collections": true,
                    "use_collections_columns": true,
                    "collections_columns": "series",
                    "create_collections": true
                }))
                .unwrap(),
            )
            .unwrap();
            fs::write(
                cfg.join("device_drivers_KOBO.py.json"),
                serde_json::to_vec(&json!({
                    "extra_customization": ["tags", true, true, true, false, false, false],
                    "create_collections": true
                }))
                .unwrap(),
            )
            .unwrap();

            let books = vec![DeviceBook {
                title: "Legacy Book".into(),
                authors: vec!["Author".into()],
                path: "Books/Legacy.epub".into(),
                uuid: None,
                application_id: Some(id),
                kobo: None,
                collections: vec![],
            }];

            // DB version 171 exceeds legacy KOBO's 170 cap -> no changes
            let capped =
                kobo_shelves::sync_all_for_device(&dev, 0, &lib, &books, "KOBO", None).unwrap();
            assert_eq!(capped, 0, "legacy KOBO must refuse DB version > 170");

            // Drop DB version to 170 -> legacy KOBO loads device_drivers_KOBO.py.json and
            // reads shelf columns from extra_customization[0] ("tags"), NOT KOBOTOUCH's "series".
            let conn = Connection::open(&db_path).unwrap();
            conn.execute("UPDATE dbversion SET version = 170", [])
                .unwrap();
            drop(conn);

            let legacy_changes =
                kobo_shelves::sync_all_for_device(&dev, 0, &lib, &books, "KOBO", None).unwrap();
            assert_eq!(legacy_changes, 1);

            let conn = Connection::open(&db_path).unwrap();
            let mut stmt = conn
                .prepare("SELECT ShelfName FROM ShelfContent WHERE _IsDeleted = 'false' ORDER BY ShelfName")
                .unwrap();
            let shelves: Vec<String> = stmt
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert_eq!(shelves, vec!["LegacyTag"]);
            drop(stmt);
            drop(conn);

            // Verify KOBOTOUCH still syncs at DB version 171 using its own config
            let conn = Connection::open(&db_path).unwrap();
            conn.execute("UPDATE dbversion SET version = 171", [])
                .unwrap();
            drop(conn);
            let touch_changes =
                kobo_shelves::sync_all_for_device(&dev, 0, &lib, &books, "KOBOTOUCH", None)
                    .unwrap();
            assert_eq!(touch_changes, 1);
            let conn = Connection::open(&db_path).unwrap();
            let mut stmt = conn
                .prepare("SELECT ShelfName FROM ShelfContent WHERE _IsDeleted = 'false' ORDER BY ShelfName")
                .unwrap();
            let shelves: Vec<String> = stmt
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert_eq!(shelves, vec!["LegacyTag", "TouchSeries"]);
            drop(stmt);

            // Older readers store reading state in content, without shelf tables.
            conn.execute_batch(
                "DROP TABLE ShelfContent; DROP TABLE Shelf;
                UPDATE dbversion SET version=14;
                ALTER TABLE content ADD COLUMN ReadStatus INTEGER DEFAULT 1;
                ALTER TABLE content ADD COLUMN FirstTimeReading TEXT DEFAULT 'false';
                ALTER TABLE content ADD COLUMN FavouritesIndex INTEGER DEFAULT -1;
                ALTER TABLE content ADD COLUMN DateLastRead TEXT;
                INSERT INTO content(ContentID) VALUES ('file:///mnt/sd/Books/Legacy.epub');",
            )
            .unwrap();
            fs::write(
                cfg.join("global.py.json"),
                br#"{"manage_device_metadata":"on_connect"}"#,
            )
            .unwrap();
            let sync =
                || kobo_shelves::sync_all_for_device(&dev, 0, &lib, &books, "KOBO", None).unwrap();
            let state = |volume: &str| {
                conn.query_row(
                "SELECT ReadStatus,FirstTimeReading,FavouritesIndex,DateLastRead IS NOT NULL FROM content WHERE ContentID=?",
                [format!("file:///mnt/{volume}/Books/Legacy.epub")],
                |r| Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,i64>(2)?,r.get::<_,bool>(3)?))).unwrap()
            };
            for (tags, status, fav) in [
                ("Read, Shortlist", 2, 1),
                ("Closed", 3, -1),
                ("Im_Reading", 1, -1),
                ("", 0, -1),
            ] {
                fields.insert("tags".into(), tags.into());
                bindery_catalogue::edit(&lib, id, &fields, None).unwrap();
                assert_eq!(sync(), 1);
                assert_eq!(sync(), 0);
                assert_eq!(
                    state("onboard"),
                    (status, (status == 0).to_string(), fav, true)
                );
                assert_eq!(state("sd"), (1, "false".into(), -1, false));
            }
        },
    );
}

#[test]
fn user_defined_driver_matches_an_explicit_revision_including_ffff() {
    let base = DRIVERS
        .iter()
        .find(|d| d.class.ends_with(".USER_DEFINED"))
        .expect("USER_DEFINED driver in inventory")
        .clone();

    // drivers.json has null BCD by default
    let mut blank_bcd = base.clone();
    blank_bcd.apply_user_defined(&json!({
        "extra_customization": ["0x1234", "0x5678", ""]
    }));
    assert!(blank_bcd.candidate(0x1234, 0x5678, 0x0100));
    assert!(blank_bcd.candidate(0x1234, 0x5678, 0x0999));
    assert!(!blank_bcd.candidate(0x1234, 0x9999, 0x0100));

    let mut ffff_bcd = base.clone();
    ffff_bcd.apply_user_defined(&json!({
        "extra_customization": ["0x2237", "0x4232", "0xffff"]
    }));
    assert!(!ffff_bcd.candidate(0x2237, 0x4232, 0x0110));
    assert!(ffff_bcd.candidate(0x2237, 0x4232, 0xffff));

    for invalid in ["not hex", "0x0x12", "0x10000"] {
        let mut bad = base.clone();
        bad.apply_user_defined(&json!({"extra_customization":["0x2237","0x4232",invalid]}));
        assert!(!bad.candidate(0x2237, 0x4232, 0x0110));
    }
    // Calibre 9.20 marks slots 4–7 unused. Old PNP labels must not
    // reject a reader identified by USB IDs or change its configured swap.
    let mut old = base.clone();
    let options = json!([
        "1234",
        "5678",
        "0100",
        "",
        "OLD_VENDOR",
        "OLD_MAIN",
        "OLD_CARD",
        "OLD_ID",
        "Books",
        "Card",
        true
    ]);
    old.apply_user_defined(&json!({"extra_customization":options}));
    assert!(old.candidate(0x1234, 0x5678, 0x0100));
    assert!(old.matches_usb_strings("Current", "Reader", "Serial"));
    assert_eq!(
        old.profile
            .as_ref()
            .unwrap()
            .swap_storage("windows", (0x1234, 0x5678, 0x0100), &options),
        Some(true)
    );
    let mut exact_bcd = base;
    exact_bcd.apply_user_defined(&json!({
        "extra_customization": ["0x2237", "0x4232", "0x0200"]
    }));
    assert!(exact_bcd.candidate(0x2237, 0x4232, 0x0200));
    assert!(!exact_bcd.candidate(0x2237, 0x4232, 0x0201));
}

#[test]
fn kindle_folder_connected_places_apnx_in_sdr_and_overwrites_by_default() {
    run_in_isolated_config(
        "kindle_folder_connected_places_apnx_in_sdr_and_overwrites_by_default",
        "BINDERY_PARITY_KINDLE_SDR_CHILD",
        |_cfg| {
            let dir = tempfile::tempdir().unwrap();
            let lib = dir.path().join("Library");
            let dev = dir.path().join("Kindle");
            bindery_catalogue::create(&lib).unwrap();
            // Existing .sdr directory triggers sidecar placement even when usb_product == 0
            fs::create_dir_all(dev.join("documents/existing.sdr")).unwrap();

            let mobi_src = dir.path().join("sample.mobi");
            create_minimal_mobi(&mobi_src, 50_000, "B00TEST123");
            let id = bindery_catalogue::add(&lib, &mobi_src, &bindery_catalogue::Import::default())
                .unwrap();

            let profile = kindle_profile(0);
            let sent =
                folder::send_mounted(&dev, &lib, id, &profile, folder::Storage::Main).unwrap();
            let sent_path = Path::new(&sent.path);
            let stem = sent_path.file_stem().unwrap().to_str().unwrap();
            let sdr_apnx = dev
                .join(sent_path.parent().unwrap())
                .join(format!("{stem}.sdr"))
                .join(format!("{stem}.apnx"));
            assert!(
                sdr_apnx.is_file(),
                "expected APNX inside .sdr/ at {}",
                sdr_apnx.display()
            );

            // Corrupt existing APNX and re-send: default overwrite_apnx=true must overwrite it
            fs::write(&sdr_apnx, b"stale").unwrap();
            folder::send_mounted(&dev, &lib, id, &profile, folder::Storage::Main).unwrap();
            assert_ne!(fs::read(&sdr_apnx).unwrap(), b"stale");
        },
    );
}

#[test]
fn kobo_elipsa_2e_dimensions_and_color_png_covers_and_kepub_modify_css() {
    run_in_isolated_config(
        "kobo_elipsa_2e_dimensions_and_color_png_covers_and_kepub_modify_css",
        "BINDERY_PARITY_KOBO_COVERS_CSS_CHILD",
        |cfg| {
            let dir = tempfile::tempdir().unwrap();
            let lib = dir.path().join("Library");
            let dev = dir.path().join("Kobo");
            bindery_catalogue::create(&lib).unwrap();
            create_kobo_db(&dev, true);

            // Configure color PNG covers (upload_grayscale: false, png_covers: true) + modify_css
            fs::write(
                cfg.join("device_drivers_KOBOTOUCH.py.json"),
                serde_json::to_vec(&json!({
                    "upload_covers": true,
                    "upload_grayscale": false,
                    "png_covers": true,
                    "keep_cover_aspect": false,
                    "kepubify": false,
                    "modify_css": true,
                    "per_device_css": "{\"pid=-1\": \"body { line-height: 1.5; }\"}"
                }))
                .unwrap(),
            )
            .unwrap();

            // Write non-UTF-8 kobo_extra.css on the reader root — must not abort transfer
            fs::write(
                dev.join("kobo_extra.css"),
                b"/* caf\xe9 */\np { margin: 0; }\n",
            )
            .unwrap();

            // Add an already-.kepub file with a red/blue color cover.jpg
            let kepub_src = dir.path().join("already.kepub");
            create_minimal_epub(&kepub_src, "p { color: black; }");
            let id =
                bindery_catalogue::add(&lib, &kepub_src, &bindery_catalogue::Import::default())
                    .unwrap();

            let mut cover_img = RgbImage::from_pixel(400, 600, Rgb([220, 40, 30]));
            cover_img.put_pixel(10, 10, Rgb([20, 60, 230]));
            let mut cover_bytes = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(cover_img)
                .write_to(&mut cover_bytes, ImageFormat::Jpeg)
                .unwrap();
            bindery_catalogue::edit(
                &lib,
                id,
                &BTreeMap::new(),
                Some(Some(cover_bytes.get_ref())),
            )
            .unwrap();

            // Send with Kobo Elipsa 2E USB PID (0x4236)
            let profile = kobo_profile(0x4236);
            let sent =
                folder::send_mounted(&dev, &lib, id, &profile, folder::Storage::Main).unwrap();
            assert!(
                sent.path.ends_with(".kepub.epub"),
                "expected .kepub.epub, got {}",
                sent.path
            );

            // Verify modify_css ran via ebook-rs extra_css (including lossy non-UTF-8 kobo_extra.css + per_device_css)
            let mut archive = ZipArchive::new(File::open(dev.join(&sent.path)).unwrap()).unwrap();
            let mut css = String::new();
            for i in 0..archive.len() {
                let mut f = archive.by_index(i).unwrap();
                let name = f.name().unwrap().into_owned();
                if name.ends_with(".css") || name.ends_with(".xhtml") || name.ends_with(".html") {
                    let mut s = String::new();
                    f.read_to_string(&mut s).unwrap();
                    css.push_str(&s);
                }
            }
            assert!(css.contains("margin: 0;"), "missing kobo_extra.css: {css}");
            assert!(
                css.contains("line-height: 1.5;"),
                "missing per_device_css: {css}"
            );

            // Locate the uploaded N3_FULL.parsed cover in .kobo-images
            let mut full_cover = None;
            let mut stack = vec![dev.join(".kobo-images")];
            while let Some(d) = stack.pop() {
                if !d.is_dir() {
                    continue;
                }
                for entry in fs::read_dir(d).unwrap() {
                    let p = entry.unwrap().path();
                    if p.is_dir() {
                        stack.push(p);
                    } else if p
                        .file_name()
                        .and_then(|s| s.to_str())
                        .is_some_and(|n| n.ends_with("N3_FULL.parsed"))
                    {
                        full_cover = Some(p);
                    }
                }
            }
            let full_cover = full_cover.expect("Elipsa 2E N3_FULL.parsed cover uploaded");
            let raw = fs::read(&full_cover).unwrap();
            // Calibre KOBOTOUCH.png_covers requires upload_grayscale=True; with upload_grayscale=False
            // covers are encoded as color JPEG (not uncompressed 24-bit PNG).
            assert!(
                raw.starts_with(&[0xFF, 0xD8, 0xFF]),
                "expected color JPEG cover when upload_grayscale is false"
            );
            let decoded = image::load_from_memory(&raw).unwrap();
            // Elipsa 2E full-screen cover must be 1404x1872
            assert_eq!((decoded.width(), decoded.height()), (1404, 1872));
            // Must retain color (R != G)
            let rgb = decoded.to_rgb8();
            let px = rgb.get_pixel(500, 500);
            assert!(px[0] > px[1] + 50, "expected color JPEG, got {px:?}");
        },
    );
}

#[test]
fn kobo_transfer_save_rejects_non_object_json() {
    run_in_isolated_config(
        "kobo_transfer_save_rejects_non_object_json",
        "BINDERY_PARITY_KOBO_VIS_CHILD",
        |cfg| {
            fs::write(cfg.join("device_drivers_KOBOTOUCH.py.json"), b"[1, 2, 3]").unwrap();
            assert!(bindery_devices::kobo_send::Settings::set_kepubify(false).is_err());
            assert!(
                bindery_devices::kobo_covers::Preferences::set_upload_covers(false, true).is_err()
            );
        },
    );
}

#[test]
fn mtp_usb_detection_avoids_camera_false_positives_and_eject_validates_path() {
    // Generic Still Image PTP camera (e.g. Canon 0x04a9) with (6, 1, 1) and no MTP string -> false
    assert!(!is_mtp_usb_device(0x04a9, &[(6, 1, 1, None)]));
    assert!(!is_mtp_usb_device(0x04a9, &[(6, 1, 1, Some("PTP"))]));
    // Explicit MTP interface string -> true even for unknown vendor
    assert!(is_mtp_usb_device(0x1234, &[(6, 1, 1, Some("MTP"))]));
    assert!(is_mtp_usb_device(
        0x1234,
        &[(0xFF, 0xFF, 0x00, Some("Android MTP Interface"))]
    ));
    // Apple devices (0x05ac) are excluded even when exposing Still Image / MTP interfaces
    assert!(!is_mtp_usb_device(0x05ac, &[(6, 1, 1, Some("MTP"))]));
    // Known MTP e-reader vendors with (6, 1, 1) -> true
    assert!(is_mtp_usb_device(0x1949, &[(6, 1, 1, None)]));
    assert!(is_mtp_usb_device(0x2080, &[(6, 1, 1, None)]));

    // eject_mounted rejects nonexistent paths cleanly
    let err = eject_mounted(Path::new("/nonexistent/bindery-device-volume-12345")).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
}

#[test]
fn folder_and_boox_compat_driveinfo_cache_lock_pages_sort_map_timestamps_and_resilience() {
    run_in_isolated_config(
        "folder_and_boox_compat_driveinfo_cache_lock_pages_sort_map_timestamps_and_resilience",
        "BINDERY_PARITY_FOLDER_BOOX_COMPAT_CHILD",
        |cfg| {
            let dir = tempfile::tempdir().unwrap();
            let lib = dir.path().join("Library");
            bindery_catalogue::create(&lib).unwrap();
            bindery_catalogue::custom::create(&lib, "shelf", "Shelf", "text", false, json!({}))
                .unwrap();

            let src = dir.path().join("book.txt");
            fs::write(&src, "Some prose for folder and boox.").unwrap();
            let id =
                bindery_catalogue::add(&lib, &src, &bindery_catalogue::Import::default()).unwrap();
            let mut fields = BTreeMap::new();
            fields.insert("title".into(), "Compat Novel".into());
            fields.insert("authors".into(), "Jane Austen & Mary Shelley".into());
            fields.insert("#shelf".into(), "Favorites".into());
            bindery_catalogue::edit(&lib, id, &fields, None).unwrap();

            // Inject a naive SQLite timestamp and books_pages_link row (pages > 0)
            let conn = Connection::open(lib.join("metadata.db")).unwrap();
            conn.create_scalar_function(
                "title_sort",
                1,
                rusqlite::functions::FunctionFlags::SQLITE_UTF8,
                |ctx| ctx.get::<String>(0),
            )
            .unwrap();
            conn.execute(
                "UPDATE books SET last_modified = '2026-03-15 08:30:00', timestamp = '2026-03-14 07:00:00' WHERE id = ?",
                [id],
            )
            .unwrap();
            conn.execute(
                "CREATE TABLE IF NOT EXISTS books_pages_link (id INTEGER PRIMARY KEY, book INTEGER UNIQUE, pages INTEGER, algorithm INTEGER, format TEXT, format_size INTEGER, needs_scan INTEGER)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT OR REPLACE INTO books_pages_link (book, pages, algorithm, format, format_size, needs_scan) VALUES (?, 342, 0, 'TXT', 31, 0)",
                [id],
            )
            .unwrap();
            drop(conn);

            // Legacy FOLDER_DEVICE config fallback
            fs::write(
                cfg.join("device_drivers_FOLDER_DEVICE.py.json"),
                serde_json::to_vec(&json!({
                    "save_template": "{author_sort}/{title}"
                }))
                .unwrap(),
            )
            .unwrap();

            // Pre-existing non-hidden driveinfo from an older Bindery installation
            let dev = dir.path().join("FolderDev");
            fs::create_dir_all(&dev).unwrap();
            let legacy_uuid = "11111111-2222-3333-4444-555555555555";
            fs::write(
                dev.join("driveinfo.calibre"),
                serde_json::to_vec(&json!({
                    "device_store_uuid": legacy_uuid,
                    "device_name": "My Custom Folder"
                }))
                .unwrap(),
            )
            .unwrap();

            let profile = folder::Profile::folder();
            assert_eq!(profile.config, "FOLDER_DEVICE_FOR_CONFIG");
            assert_eq!(profile.cache, "metadata.calibre");
            let sent =
                folder::send_mounted(&dev, &lib, id, &profile, folder::Storage::Main).unwrap();
            assert!(!dev.join(".bindery-device.lock").exists());

            // The runtime driver writes a hidden file with the original identity
            let di: serde_json::Value =
                serde_json::from_slice(&fs::read(dev.join(".driveinfo.calibre")).unwrap()).unwrap();
            assert_eq!(di["device_store_uuid"], legacy_uuid);
            assert_eq!(di["device_name"], "My Custom Folder");

            // metadata.calibre schema checks: author_sort_map, device_collections, pages, +00:00 timestamps
            let cache: Vec<serde_json::Value> =
                serde_json::from_slice(&fs::read(dev.join(".metadata.calibre")).unwrap()).unwrap();
            assert_eq!(cache.len(), 1);
            let rec = &cache[0];
            assert_eq!(rec["author_sort_map"]["Jane Austen"], "Austen, Jane");
            assert_eq!(rec["author_sort_map"]["Mary Shelley"], "Shelley, Mary");
            assert_eq!(rec["device_collections"], json!([]));
            assert_eq!(rec["pages"], json!(342));
            assert_eq!(rec["last_modified"], "2026-03-15T08:30:00+00:00");
            assert_eq!(rec["timestamp"], "2026-03-14T07:00:00+00:00");
            assert!(rec["user_metadata"].get("#shelf").is_some());

            // Remove custom column from library and update_mounted_metadata -> user_metadata cleared to {}
            bindery_catalogue::custom::delete(&lib, "shelf").unwrap();
            let updated = folder::update_mounted_metadata(&dev, &lib, &profile, &[id]).unwrap();
            assert_eq!(updated, 1);
            assert!(!dev.join(".bindery-device.lock").exists());
            let cache2: Vec<serde_json::Value> =
                serde_json::from_slice(&fs::read(dev.join(".metadata.calibre")).unwrap()).unwrap();
            assert_eq!(cache2[0]["user_metadata"], json!({}));
            assert_eq!(cache2[0]["pages"], json!(342));
            assert_eq!(cache2[0]["author_sort_map"]["Jane Austen"], "Austen, Jane");
            assert_eq!(cache2[0]["last_modified"], "2026-03-15T08:30:00+00:00");

            // mounted_books skips individual malformed cache entries instead of aborting
            let mut mixed = cache2;
            mixed.push(json!({"title": "Missing lpath"}));
            fs::write(
                dev.join(".metadata.calibre"),
                serde_json::to_vec(&mixed).unwrap(),
            )
            .unwrap();
            let listed = folder::mounted_books(&dev, &profile, folder::Storage::Main).unwrap();
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0].path, sent.path);

            // mounted_books falls back to empty cache on corrupt JSON
            fs::write(dev.join(".metadata.calibre"), b"{corrupt json!!!").unwrap();
            let listed_corrupt =
                folder::mounted_books(&dev, &profile, folder::Storage::Main).unwrap();
            assert_eq!(listed_corrupt.len(), 1);

            // BOOX uses hidden files for both caches.
            let boox_dev = dir.path().join("BooxDev");
            fs::create_dir_all(boox_dev.join("MyBooks")).unwrap();
            let boox_profile = DRIVERS
                .iter()
                .find(|d| d.profile.as_ref().is_some_and(|p| p.config == "BOOX"))
                .unwrap()
                .profile
                .clone()
                .unwrap();
            folder::send_mounted(&boox_dev, &lib, id, &boox_profile, folder::Storage::Main)
                .unwrap();
            assert!(!boox_dev.join("driveinfo.calibre").exists());
            assert!(boox_dev.join(".driveinfo.calibre").is_file());
            assert!(boox_dev.join(".metadata.calibre").is_file());
            assert!(!boox_dev.join(".bindery-device.lock").exists());
        },
    );
}

#[test]
fn kobo_calibre_compat_connect_mode_null_configs_extended_fallback_css_firmware_dates_and_templates()
 {
    run_in_isolated_config(
        "kobo_calibre_compat_connect_mode_null_configs_extended_fallback_css_firmware_dates_and_templates",
        "BINDERY_PARITY_KOBO_COMPAT_CHILD",
        |cfg| {
            let dir = tempfile::tempdir().unwrap();
            let lib = dir.path().join("Library");
            let dev = dir.path().join("Kobo");
            bindery_catalogue::create(&lib).unwrap();
            fs::create_dir_all(dev.join("Books")).unwrap();

            // Add an EPUB with custom font, SVG, MathML, footnote, and NCX TOC
            let epub_path = dir.path().join("rich.epub");
            {
                let file = File::create(&epub_path).unwrap();
                let mut zip = ZipWriter::new(file);
                let stored =
                    SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
                let deflated = SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated);
                zip.start_file("mimetype", stored).unwrap();
                zip.write_all(b"application/epub+zip").unwrap();
                zip.start_file("META-INF/container.xml", deflated).unwrap();
                zip.write_all(
                    br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
                )
                .unwrap();
                zip.start_file("OEBPS/content.opf", deflated).unwrap();
                zip.write_all(
                    br#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Rich Book</dc:title>
    <dc:creator>Ada</dc:creator>
    <dc:language>en</dc:language>
    <dc:identifier id="uid">urn:uuid:22222222-2222-2222-2222-222222222222</dc:identifier>
  </metadata>
  <manifest>
    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    <item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
    <item id="css" href="style.css" media-type="text/css"/>
    <item id="font1" href="fonts/custom.ttf" media-type="application/x-font-truetype"/>
  </manifest>
  <spine toc="ncx"><itemref idref="ch1"/></spine>
</package>"#,
                )
                .unwrap();
                zip.start_file("OEBPS/toc.ncx", deflated).unwrap();
                zip.write_all(b"<ncx><navMap><navPoint id=\"n1\"><navLabel><text>Ch 1</text></navLabel><content src=\"ch1.xhtml\"/></navPoint></navMap></ncx>").unwrap();
                zip.start_file("OEBPS/ch1.xhtml", deflated).unwrap();
                zip.write_all(
                    br#"<?xml version="1.0" encoding="utf-8"?><html xmlns="http://www.w3.org/1999/xhtml"><head><link rel="stylesheet" href="style.css"/></head><body><svg xmlns="http://www.w3.org/2000/svg"><circle r="5"/></svg><math xmlns="http://www.w3.org/1998/Math/MathML"><mi>x</mi></math><aside id="fn1">Footnote</aside></body></html>"#,
                )
                .unwrap();
                zip.start_file("OEBPS/style.css", deflated).unwrap();
                zip.write_all(b"p { color: black; }").unwrap();
                zip.start_file("OEBPS/fonts/custom.ttf", deflated).unwrap();
                zip.write_all(b"FAKE-TTF-FONT-BYTES-12345").unwrap();
                zip.finish().unwrap();
            }

            let id =
                bindery_catalogue::add(&lib, &epub_path, &bindery_catalogue::Import::default())
                    .unwrap();
            let mut fields = BTreeMap::new();
            fields.insert("title".into(), "Rich Book".into());
            fields.insert("authors".into(), "Ada".into());
            fields.insert("series".into(), "Deep Space".into());
            fields.insert("series_index".into(), "1".into());
            fields.insert("tags".into(), "Favorites".into());
            fields.insert("pubdate".into(), "1969-10-15T00:00:00+00:00".into());
            bindery_catalogue::edit(&lib, id, &fields, None).unwrap();

            // Register a stored template in metadata.db (Calibre's user_template_functions array format)
            {
                let conn = Connection::open(lib.join("metadata.db")).unwrap();
                conn.execute(
                    "INSERT OR REPLACE INTO preferences (key, val) VALUES ('user_template_functions', ?)",
                    [serde_json::to_string(&json!([[
                        "custom_shelf",
                        "test",
                        0,
                        "program: strcat('Stored-', field('series'))"
                    ]]))
                    .unwrap()],
                )
                .unwrap();
            }

            // Write ONLY device_drivers_KOBOTOUCHEXTENDED.py.json (no KOBOTOUCH file!)
            // with explicit nulls, modify_css: false, per_device_css set, kepubify: false,
            // and support_newer_firmware: true!
            fs::write(
                cfg.join("device_drivers_KOBOTOUCHEXTENDED.py.json"),
                serde_json::to_vec(&json!({
                    "kepubify": false,
                    "modify_css": false,
                    "per_device_css": "{\"pid=-1\": \"body { font-size: 1.2em; }\"}",
                    "override_kobo_replace_existing": null,
                    "template_for_kepubify": null,
                    "upload_covers": true,
                    "upload_grayscale": null,
                    "letterbox_fs_covers_color": null,
                    "png_covers": null,
                    "update_device_metadata": true,
                    "update_series": null,
                    "update_core_metadata": true,
                    "subtitle_template": null,
                    "manage_collections": true,
                    "use_collections_columns": false,
                    "use_collections_template": true,
                    "collections_template": "program: custom_shelf()",
                    "create_collections": true,
                    "support_newer_firmware": true
                }))
                .unwrap(),
            )
            .unwrap();

            // Verify null-tolerant deserialization & KOBOTOUCHEXTENDED fallback across all Kobo structs
            let send_s = bindery_devices::kobo_send::Settings::load().unwrap();
            assert!(!send_s.kepubify);
            assert!(!send_s.modify_css);
            let cover_p = bindery_devices::kobo_covers::Preferences::load(false).unwrap();
            assert!(cover_p.upload_covers);
            assert_eq!(cover_p.letterbox_fs_covers_color, "#000000");
            let meta_s = kobo_metadata::Settings::from_raw(
                folder::config_file("device_drivers_KOBOTOUCH.py.json").unwrap(),
            )
            .unwrap();
            assert!(meta_s.update_device_metadata);
            assert!(meta_s.update_series);
            assert!(meta_s.update_core_metadata);

            // Place kobo_extra.css on device; because modify_css is false, kobo_extra.css must NOT be injected,
            // the per-device overrides are disabled by the same switch.
            fs::write(dev.join("kobo_extra.css"), b"h1 { color: red; }").unwrap();
            let db_path = create_kobo_db(&dev, true);
            // Bump DB version to 230 (> 222) to test support_newer_firmware!
            {
                let conn = Connection::open(&db_path).unwrap();
                conn.execute("UPDATE dbversion SET version = 230", [])
                    .unwrap();
            }

            let profile = kobo_profile(0x4236);
            let sent =
                folder::send_mounted(&dev, &lib, id, &profile, folder::Storage::Main).unwrap();
            assert!(sent.path.ends_with(".epub") && !sent.path.ends_with(".kepub.epub"));

            // Both CSS sources stay disabled and the existing resources survive.
            let mut archive = ZipArchive::new(File::open(dev.join(&sent.path)).unwrap()).unwrap();
            let mut style = String::new();
            archive
                .by_name("OEBPS/style.css")
                .unwrap()
                .read_to_string(&mut style)
                .unwrap();
            assert!(!style.contains("font-size: 1.2em;"), "{style}");
            assert!(
                !style.contains("color: red;"),
                "kobo_extra.css must respect modify_css=false: {style}"
            );
            let mut font_bytes = Vec::new();
            archive
                .by_name("OEBPS/fonts/custom.ttf")
                .unwrap()
                .read_to_end(&mut font_bytes)
                .unwrap();
            assert_eq!(font_bytes, b"FAKE-TTF-FONT-BYTES-12345");
            let mut ch1 = String::new();
            archive
                .by_name("OEBPS/ch1.xhtml")
                .unwrap()
                .read_to_string(&mut ch1)
                .unwrap();
            assert!(ch1.contains("<svg"), "{ch1}");
            assert!(ch1.contains("<math"), "{ch1}");
            assert!(ch1.contains("Footnote"), "{ch1}");
            assert!(archive.by_name("OEBPS/toc.ncx").is_ok());

            // Register sent book in KoboReader.sqlite
            {
                let conn = Connection::open(&db_path).unwrap();
                let cid = format!("file:///mnt/onboard/{}", sent.path);
                conn.execute(
                    "INSERT INTO content (ContentID, BookID, Title, Attribution) VALUES (?, NULL, 'Old', 'Ada')",
                    [&cid],
                )
                .unwrap();
            }

            // 1. manage_device_metadata == "manual" (and "on_send"): open_mounted_for_library MUST NOT mutate KoboReader.sqlite
            for mode in ["manual", "on_send"] {
                fs::write(
                    cfg.join("global.py.json"),
                    serde_json::to_vec(&json!({ "manage_device_metadata": mode })).unwrap(),
                )
                .unwrap();
                folder::open_mounted_for_library(&dev, &profile, folder::Storage::Main, Some(&lib))
                    .unwrap();
                let conn = Connection::open(&db_path).unwrap();
                let title: String = conn
                    .query_row(
                        "SELECT Title FROM content WHERE ContentID = ?",
                        [format!("file:///mnt/onboard/{}", sent.path)],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    title, "Old",
                    "mode {mode} must not mutate KoboReader.sqlite on connect"
                );
            }

            // 2. manage_device_metadata == "on_connect": open_mounted_for_library syncs metadata (with UTC Z DateCreated!) AND shelves (with dbversion=230 via support_newer_firmware!)
            fs::write(
                cfg.join("global.py.json"),
                serde_json::to_vec(&json!({
                    "manage_device_metadata": "on_connect",
                    "library_path": lib.to_string_lossy()
                }))
                .unwrap(),
            )
            .unwrap();
            let opened =
                folder::open_mounted_for_library(&dev, &profile, folder::Storage::Main, Some(&lib))
                    .unwrap();
            assert_eq!(opened.len(), 1);
            let conn = Connection::open(&db_path).unwrap();
            let (title, date_created): (String, String) = conn
                .query_row(
                    "SELECT Title, DateCreated FROM content WHERE ContentID = ?",
                    [format!("file:///mnt/onboard/{}", sent.path)],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(title, "Rich Book");
            assert!(
                date_created.starts_with("1969-10-15T") && date_created.ends_with('Z'),
                "expected UTC Z format for DateCreated, got {date_created}"
            );
            let shelf_name: String = conn
                .query_row(
                    "SELECT ShelfName FROM ShelfContent WHERE ContentId = ? AND _IsDeleted = 'false'",
                    [format!("file:///mnt/onboard/{}", sent.path)],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(shelf_name, "Stored-Deep Space");

            // 3. kobo_shelves::edit Action::Configured works with stored templates AND uncached books (delete metadata.calibre!)
            conn.execute("DELETE FROM ShelfContent", []).unwrap();
            drop(conn);
            fs::remove_file(dev.join("metadata.calibre")).unwrap();
            let added = kobo_shelves::edit_for_library(
                &dev,
                &profile,
                folder::Storage::Main,
                &sent.path,
                "",
                kobo_shelves::Action::Configured,
                Some(&lib),
            )
            .unwrap();
            assert_eq!(added, 1);

            // 4. remove_mounted also honors support_newer_firmware at dbversion=230!
            let current = folder::mounted_books(&dev, &profile, folder::Storage::Main).unwrap();
            assert_eq!(current.len(), 1);
            let after_remove =
                folder::remove_mounted(&dev, Some(&profile), folder::Storage::Main, &current[0])
                    .unwrap();
            assert!(after_remove.is_empty());
        },
    );
}

#[test]
fn kindle_fresh_sdr_apnx_and_cover_restore_filters_non_thumbnails() {
    run_in_isolated_config(
        "kindle_fresh_sdr_apnx_and_cover_restore_filters_non_thumbnails",
        "BINDERY_PARITY_KINDLE_FRESH_CHILD",
        |_cfg| {
            let dir = tempfile::tempdir().unwrap();
            let lib = dir.path().join("Library");
            bindery_catalogue::create(&lib).unwrap();

            let mobi_src = dir.path().join("fresh.mobi");
            create_minimal_mobi(&mobi_src, 60_000, "B00FRESH01");
            let id = bindery_catalogue::add(&lib, &mobi_src, &bindery_catalogue::Import::default())
                .unwrap();

            // 1. A fresh Paperwhite uses flat APNX files until a .sdr directory is present.
            let fresh_pw = dir.path().join("FreshPW");
            fs::create_dir_all(fresh_pw.join("documents")).unwrap();
            let pw_profile = kindle_profile(0x000e);
            let sent =
                folder::send_mounted(&fresh_pw, &lib, id, &pw_profile, folder::Storage::Main)
                    .unwrap();
            let sent_path = Path::new(&sent.path);
            let stem = sent_path.file_stem().unwrap().to_str().unwrap();
            let sdr_apnx = fresh_pw
                .join(sent_path.parent().unwrap())
                .join(format!("{stem}.sdr"))
                .join(format!("{stem}.apnx"));
            assert!(!sdr_apnx.exists());
            assert!(fresh_pw.join(sent_path).with_extension("apnx").is_file());
            fs::create_dir_all(fresh_pw.join("documents/Another.sdr")).unwrap();
            folder::send_mounted(&fresh_pw, &lib, id, &pw_profile, folder::Storage::Main).unwrap();
            assert!(sdr_apnx.is_file());

            // 2. Legacy Kindle Keyboard (product 0x0003 <= 3) -> APNX beside book (not in .sdr/)
            let old_k3 = dir.path().join("Kindle3");
            fs::create_dir_all(old_k3.join("documents")).unwrap();
            let k3_profile = kindle_profile(0x0003);
            let sent3 = folder::send_mounted(&old_k3, &lib, id, &k3_profile, folder::Storage::Main)
                .unwrap();
            let sent3_path = Path::new(&sent3.path);
            let stem3 = sent3_path.file_stem().unwrap().to_str().unwrap();
            let flat_apnx = old_k3
                .join(sent3_path.parent().unwrap())
                .join(format!("{stem3}.apnx"));
            assert!(flat_apnx.is_file(), "Kindle 3 must place APNX beside book");

            // 3. Kindle cover restore copies ONLY thumbnail_*_portrait.jpg, skipping SHA1 index / junk files
            fs::create_dir_all(fresh_pw.join("amazon-cover-bug")).unwrap();
            fs::create_dir_all(fresh_pw.join("system/thumbnails")).unwrap();
            fs::write(
                fresh_pw.join("amazon-cover-bug/thumbnail_B00FRESH01_EBOK_portrait.jpg"),
                b"JPEG-DATA",
            )
            .unwrap();
            fs::write(
                fresh_pw.join("amazon-cover-bug/0123456789abcdef0123456789abcdef01234567"),
                b"thumbnail_B00FRESH01_EBOK_portrait.jpg",
            )
            .unwrap();
            folder::open_mounted_for_library(&fresh_pw, &pw_profile, folder::Storage::Main, None)
                .unwrap();
            assert!(
                fresh_pw
                    .join("system/thumbnails/thumbnail_B00FRESH01_EBOK_portrait.jpg")
                    .is_file()
            );
            assert!(
                !fresh_pw
                    .join("system/thumbnails/0123456789abcdef0123456789abcdef01234567")
                    .exists()
            );
        },
    );
}

fn create_prst1_db(dev: &Path) -> PathBuf {
    fs::create_dir_all(dev.join("Sony_Reader/database")).unwrap();
    let sony_db = dev.join("Sony_Reader/database/books.db");
    let conn = Connection::open(&sony_db).unwrap();
    conn.execute_batch(
        "CREATE TABLE books (
                    _id INTEGER PRIMARY KEY AUTOINCREMENT,
                    title TEXT, author TEXT, kana_title TEXT, kana_author TEXT,
                    title_key TEXT, author_key TEXT, source_id INTEGER, added_date INTEGER,
                    modified_date INTEGER, reading_time INTEGER, purchased_date INTEGER,
                    file_path TEXT, file_name TEXT, file_size INTEGER, thumbnail TEXT,
                    mime_type TEXT, corrupted INTEGER, expiration_date INTEGER,
                    prevent_delete INTEGER, sony_id TEXT, periodical_name TEXT,
                    kana_periodical_name TEXT, description TEXT, conforming_ps INTEGER
                 );
                 CREATE TABLE collection (
                    _id INTEGER PRIMARY KEY AUTOINCREMENT,
                    title TEXT, kana_title TEXT, source_id INTEGER, uuid TEXT
                 );
                 CREATE TABLE collections (
                    _id INTEGER PRIMARY KEY AUTOINCREMENT,
                    collection_id INTEGER, content_id INTEGER, added_order INTEGER
                 );",
    )
    .unwrap();
    drop(conn);
    sony_db
}

#[test]
fn sony_reconnect_normalizes_timestamps_and_empty_fields_without_device_lock() {
    run_in_isolated_config(
        "sony_reconnect_normalizes_timestamps_and_empty_fields_without_device_lock",
        "BINDERY_PARITY_SONY_NORM_CHILD",
        |cfg| {
            let dir = tempfile::tempdir().unwrap();
            let lib = dir.path().join("Library");
            let dev = dir.path().join("Sony");
            bindery_catalogue::create(&lib).unwrap();

            let src = dir.path().join("sony.txt");
            fs::write(&src, "Sony test body").unwrap();
            let id =
                bindery_catalogue::add(&lib, &src, &bindery_catalogue::Import::default()).unwrap();
            let mut fields = BTreeMap::new();
            fields.insert("title".into(), "Sony Title".into());
            fields.insert("authors".into(), "Author Sony".into());
            fields.insert("pubdate".into(), String::new());
            fields.insert("series".into(), String::new());
            fields.insert("publisher".into(), String::new());
            fields.insert("comments".into(), String::new());
            bindery_catalogue::edit(&lib, id, &fields, None).unwrap();

            // Set naive SQLite last_modified
            let lib_conn = Connection::open(lib.join("metadata.db")).unwrap();
            lib_conn
                .create_scalar_function(
                    "title_sort",
                    1,
                    rusqlite::functions::FunctionFlags::SQLITE_UTF8,
                    |ctx| ctx.get::<String>(0),
                )
                .unwrap();
            lib_conn
                .execute(
                    "UPDATE books SET last_modified = '2026-02-10 09:15:00' WHERE id = ?",
                    [id],
                )
                .unwrap();
            drop(lib_conn);

            let sony_db = create_prst1_db(&dev);

            fs::write(
                cfg.join("global.py.json"),
                serde_json::to_vec(&json!({ "manage_device_metadata": "on_connect" })).unwrap(),
            )
            .unwrap();

            let sony_prof = DRIVERS
                .iter()
                .find(|d| d.profile.as_ref().is_some_and(|p| p.config == "PRST1"))
                .unwrap()
                .profile
                .clone()
                .unwrap();
            Connection::open(lib.join("metadata.db"))
                .unwrap()
                .execute(
                    "INSERT OR REPLACE INTO preferences(key,val) VALUES('plugboards',?)",
                    [json!({"device_db": {"PRST1": [["Reader {title}", "title"]]}}).to_string()],
                )
                .unwrap();
            folder::send_mounted(&dev, &lib, id, &sony_prof, folder::Storage::Main).unwrap();
            let db_title = || {
                Connection::open(&sony_db)
                    .unwrap()
                    .query_row("SELECT title FROM books", [], |r| r.get::<_, String>(0))
                    .unwrap()
            };
            assert_eq!(db_title(), "Reader Sony Title");
            assert!(!dev.join(".bindery-device.lock").exists());

            let lib_meta = bindery_catalogue::metadata(&lib, id).unwrap();
            let cover = lib
                .join(lib_meta["path"].as_str().unwrap())
                .join("cover.jpg");
            image::RgbImage::new(30, 60).save(&cover).unwrap();
            fs::write(
                cfg.join("device_drivers_PRST1.py.json"),
                br#"{"extra_customization":["series, tags",false,true,false]}"#,
            )
            .unwrap();
            // Teach the driver the reader's one-hour clock offset before reconnect.
            Connection::open(&sony_db)
                .unwrap()
                .execute("UPDATE books SET modified_date=modified_date+3600000", [])
                .unwrap();
            // Corrupt metadata.calibre entry with stale series/pubdate so reconnect refreshes from library
            let mut cache: Vec<serde_json::Value> =
                serde_json::from_slice(&fs::read(dev.join("metadata.calibre")).unwrap()).unwrap();
            cache[0]["series"] = json!("Old Series");
            cache[0]["pubdate"] = json!("2000-01-01T00:00:00+00:00");
            fs::write(
                dev.join("metadata.calibre"),
                serde_json::to_vec(&cache).unwrap(),
            )
            .unwrap();

            let mounted = folder::open_mounted_for_library(
                &dev,
                &sony_prof,
                folder::Storage::Main,
                Some(&lib),
            )
            .unwrap();
            assert!(!dev.join(".bindery-device.lock").exists());

            assert_eq!(db_title(), "Reader Sony Title");
            let refreshed: Vec<serde_json::Value> =
                serde_json::from_slice(&fs::read(dev.join("metadata.calibre")).unwrap()).unwrap();
            assert_eq!(refreshed[0]["pubdate"], "None");
            assert_eq!(refreshed[0]["last_modified"], "2026-02-10T09:15:00+00:00");
            assert!(refreshed[0]["series"].is_null());
            assert!(refreshed[0]["series_index"].is_null());
            assert!(refreshed[0]["publisher"].is_null());
            assert!(refreshed[0]["comments"].is_null());

            let db = Connection::open(&sony_db).unwrap();
            let thumb: String = db
                .query_row("SELECT thumbnail FROM books", [], |r| r.get(0))
                .unwrap();
            assert_eq!(
                image::image_dimensions(dev.join(&thumb)).unwrap(),
                (108, 144)
            );
            let check_offset = || {
                let modified: i64 = db
                    .query_row("SELECT modified_date FROM books", [], |r| r.get(0))
                    .unwrap();
                let timestamp = dev
                    .join(&mounted[0].path)
                    .metadata()
                    .unwrap()
                    .modified()
                    .unwrap();
                assert_eq!(
                    modified - chrono::DateTime::<chrono::Utc>::from(timestamp).timestamp_millis(),
                    3_600_000
                );
            };
            check_offset();
            fs::write(
                cfg.join("global.py.json"),
                br#"{"manage_device_metadata":"manual"}"#,
            )
            .unwrap();
            fs::remove_file(dev.join(&thumb)).unwrap();
            folder::open_mounted_for_library(&dev, &sony_prof, folder::Storage::Main, Some(&lib))
                .unwrap();
            // Calibre only fetches library artwork on automatic sync or explicit send.
            assert!(!dev.join(&thumb).exists());
            fs::write(
                cfg.join("device_drivers_PRST1.py.json"),
                br#"{"extra_customization":["series, tags",true,false,false]}"#,
            )
            .unwrap();
            folder::send_mounted(&dev, &lib, id, &sony_prof, folder::Storage::Main).unwrap();
            assert!(dev.join(&thumb).is_file());
            check_offset();
            db.execute_batch(
                "CREATE TABLE dic_histories AS SELECT _id AS content_id FROM books;
                              CREATE TABLE deleted_markups AS SELECT _id AS content_id FROM books;",
            )
            .unwrap();
            folder::remove_mounted(&dev, Some(&sony_prof), folder::Storage::Main, &mounted[0])
                .unwrap();
            for (table, expected) in [("books", 0), ("dic_histories", 1), ("deleted_markups", 1)] {
                let rows: i64 = db
                    .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                    .unwrap();
                assert_eq!(rows, expected, "{table}");
            }
        },
    );
}
#[test]
fn kobo_sync_keeps_store_series_language_and_numeric_order_with_format_rules() {
    run_in_isolated_config(
        "kobo_sync_keeps_store_series_language_and_numeric_order_with_format_rules",
        "BINDERY_KOBO_SERIES_CHILD",
        |cfg| {
            let lib = cfg.join("Library");
            let dev = cfg.join("Kobo");
            bindery_catalogue::create(&lib).unwrap();
            let src = cfg.join("book.txt");
            fs::write(&src, "text").unwrap();
            let id = bindery_catalogue::add(
                &lib,
                &src,
                &bindery_catalogue::Import {
                    title: "Book".into(),
                    authors: vec!["Author".into()],
                    fields: [
                        ("series".into(), "Saga".into()),
                        ("series_index".into(), "2.12345".into()),
                        ("languages".into(), "eng".into()),
                    ]
                    .into(),
                    cover: None,
                },
            )
            .unwrap();
            let db = Connection::open(create_kobo_db(&dev, true)).unwrap();
            db.execute_batch("INSERT INTO content (ContentID,Series,SeriesID,Language) VALUES
                ('store-uuid','Saga','store-id','en'),
                ('file:///mnt/onboard/book.kepub.epub','Saga','stale-id','en-GB');
                INSERT INTO content (ContentID,BookID,Series,SeriesID) VALUES ('chapter','store-uuid','Saga','chapter-id');").unwrap();
            let books = [DeviceBook {
                title: "Book".into(),
                authors: vec!["Author".into()],
                path: "book.kepub.epub".into(),
                uuid: None,
                application_id: Some(id),
                kobo: None,
                collections: vec![],
            }];
            let config = cfg.join("device_drivers_KOBOTOUCH.py.json");
            fs::write(&config, json!({"update_core_metadata":true,"use_series_index_template":true,"series_index_template":"99"}).to_string()).unwrap();
            let save_rule = |format: &str| {
                let lib_db = Connection::open(lib.join("metadata.db")).unwrap();
                let mut all: serde_json::Value = lib_db
                    .query_row(
                        "SELECT val FROM preferences WHERE key='plugboards'",
                        [],
                        |r| r.get::<_, String>(0),
                    )
                    .ok()
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_else(|| json!({}));
                all[format]["KOBOTOUCH"] = json!([[format!("{format} {{title}}"), "title"]]);
                lib_db
                    .execute(
                        "INSERT OR REPLACE INTO preferences(key,val) VALUES('plugboards',?)",
                        [all.to_string()],
                    )
                    .unwrap();
            };
            let read = || {
                db.query_row("SELECT Title,SeriesNumber,SeriesNumberFloat,SeriesID,Language FROM content WHERE ContentID='file:///mnt/onboard/book.kepub.epub'",[],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,f64>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?))).unwrap()
            };
            save_rule("device_db");
            save_rule("epub");
            assert_eq!(
                kobo_metadata::sync_for_device(&dev, &lib, &books, "KOBOTOUCH", None)
                    .unwrap()
                    .updated,
                1
            );
            assert_eq!(
                read(),
                (
                    "epub Book".into(),
                    "99".into(),
                    2.12345,
                    "store-id".into(),
                    "en-GB".into()
                )
            );
            assert_eq!(
                kobo_metadata::sync_for_device(&dev, &lib, &books, "KOBOTOUCH", None)
                    .unwrap()
                    .updated,
                0
            );
            save_rule("kepub");
            fs::write(
                &config,
                json!({"update_core_metadata":true,"force_series_id":true}).to_string(),
            )
            .unwrap();
            assert_eq!(
                kobo_metadata::sync_for_device(&dev, &lib, &books, "KOBOTOUCH", None)
                    .unwrap()
                    .updated,
                1
            );
            assert_eq!(
                read(),
                (
                    "kepub Book".into(),
                    "2.12345".into(),
                    2.12345,
                    "Saga".into(),
                    "en-GB".into()
                )
            );
            assert_eq!(
                kobo_metadata::sync_for_device(&dev, &lib, &books, "KOBOTOUCH", None)
                    .unwrap()
                    .updated,
                0
            );
        },
    );
}

#[test]
fn kobo_writes_match_calibre_920() {
    run_in_isolated_config(
        "kobo_writes_match_calibre_920",
        "BINDERY_KOBO_920_CHILD",
        |cfg| {
            let lib = cfg.join("Library");
            let dev = cfg.join("Reader");
            bindery_catalogue::create(&lib).unwrap();
            let src = cfg.join("book.txt");
            fs::write(&src, "text").unwrap();
            let id =
                bindery_catalogue::add(&lib, &src, &bindery_catalogue::Import::default()).unwrap();
            let db = Connection::open(create_kobo_db(&dev, true)).unwrap();
            let book = DeviceBook {
                title: "Title".into(),
                authors: vec!["Writer".into()],
                path: "book.epub".into(),
                uuid: None,
                application_id: Some(id),
                kobo: None,
                collections: vec![],
            };
            // Recorded from calibre 9.20 KOBOTOUCH.set_core_metadata. Input is
            // index, template, store mode, previous language and library language.
            // Output is SeriesNumber, SeriesID and Language. The float keeps full precision.
            let cases = [
                (("2.5", "-", "-", "fr", "eng"), ("2.5", "Saga", "en")),
                (
                    ("2.12345", "-", "-", "de", "deu"),
                    ("2.12345", "Saga", "de"),
                ),
                (
                    ("1.23456789", "-", "-", "en", "eng"),
                    ("1.23457", "Saga", "en"),
                ),
                (
                    ("0.00001234", "-", "-", "pt", "por"),
                    ("1.234e-05", "Saga", "pt"),
                ),
                (
                    ("1234567", "-", "-", "en", "eng"),
                    ("1.23457e+06", "Saga", "en"),
                ),
                (("2.5", "99", "-", "en", "eng"), ("99", "Saga", "en")),
                (
                    ("2.5", "{series_index}", "store", "en", "eng"),
                    ("2.5", "store-id", "en"),
                ),
                (
                    ("2.5", "-", "force", "pt-BR", "por"),
                    ("2.5", "Saga", "pt-BR"),
                ),
                (
                    ("3", "-", "store", "fr-FR", "fra"),
                    ("3", "store-id", "fr-FR"),
                ),
                (("1.5", "-", "-", "en-GB", "eng"), ("1.5", "Saga", "en-GB")),
                (("3.5", "-", "-", "de-AT", "eng"), ("3.5", "Saga", "en")),
                (("2.5", "-", "-", "ja", "jpn"), ("2.5", "Saga", "ja")),
                (("0", "-", "-", "fr", "fra"), ("0", "Saga", "fr")),
                (
                    ("2.5", "Volume", "-", "it", "ita"),
                    ("Volume", "Saga", "it"),
                ),
                (
                    ("2.5", "42", "store", "en-GB", "eng"),
                    ("42", "store-id", "en-GB"),
                ),
            ];
            for ((index, template, store, old, lang), expected) in cases {
                let fields = [
                    ("series", "Saga"),
                    ("series_index", index),
                    ("languages", lang),
                ]
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .into();
                bindery_catalogue::edit(&lib, id, &fields, None).unwrap();
                db.execute("DELETE FROM content", []).unwrap();
                db.execute(
                    "INSERT INTO content(ContentID, Language) VALUES ('file:///mnt/onboard/book.epub', ?)",
                    [old],
                ).unwrap();
                if store != "-" {
                    db.execute(
                        "INSERT INTO content(ContentID, Series, SeriesID) VALUES ('store-uuid', 'Saga', 'store-id')",
                        [],
                    ).unwrap();
                }
                let settings = json!({
                    "update_core_metadata": true,
                    "force_series_id": store == "force",
                    "use_series_index_template": template != "-",
                    "series_index_template": template
                });
                fs::write(
                    cfg.join("device_drivers_KOBOTOUCH.py.json"),
                    settings.to_string(),
                )
                .unwrap();
                let report = kobo_metadata::sync_for_device(
                    &dev,
                    &lib,
                    std::slice::from_ref(&book),
                    "KOBOTOUCH",
                    None,
                )
                .unwrap();
                assert_eq!(report.updated, 1);
                let (display, sid, language, number): (String, String, String, f64) = db
                    .query_row(
                        "SELECT SeriesNumber, SeriesID, Language, SeriesNumberFloat
                         FROM content WHERE ContentID = 'file:///mnt/onboard/book.epub'",
                        [],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                    )
                    .unwrap();
                assert_eq!(
                    (display.as_str(), sid.as_str(), language.as_str()),
                    expected,
                    "index {index}, template {template}, store {store}"
                );
                assert_eq!(number, index.parse::<f64>().unwrap());
            }
        },
    );
}

#[test]
fn scan_includes_default_formats_even_when_sends_are_restricted() {
    run_in_isolated_config(
        "scan_includes_default_formats_even_when_sends_are_restricted",
        "BINDERY_TEST_SCAN_FORMATS",
        |cfg| {
            let root = tempfile::tempdir().unwrap();
            let profile = folder::Profile::folder();
            for ext in ["ppt", "pptx"] {
                assert!(profile.send_formats().unwrap().iter().any(|f| f == ext));
            }
            fs::write(
                cfg.join("device_drivers_FOLDER_DEVICE_FOR_CONFIG.py.json"),
                r#"{"format_map":["epub","custom"]}"#,
            )
            .unwrap();
            assert_eq!(profile.send_formats().unwrap(), ["epub", "custom"]);
            for file in [
                "Notes.txt",
                "Slides.ppt",
                "Deck.PPTX",
                "Sample.custom",
                "Other.invalid",
            ] {
                fs::write(root.path().join(file), b"test").unwrap();
            }
            let books =
                folder::mounted_books(root.path(), &profile, folder::Storage::Main).unwrap();
            let files: BTreeSet<_> = books.iter().map(|b| b.path.as_str()).collect();
            assert_eq!(
                files,
                BTreeSet::from(["Notes.txt", "Slides.ppt", "Deck.PPTX", "Sample.custom"])
            );
        },
    );
}

#[test]
fn jetbook_refreshes_changed_books_and_reads_hidden_folders() {
    let dev = tempfile::tempdir().unwrap();
    let profile = DRIVERS
        .iter()
        .filter_map(|d| d.profile.as_ref())
        .find(|p| p.config == "JETBOOK")
        .unwrap();
    let dir = dev.path().join("Books/.reading");
    fs::create_dir_all(&dir).unwrap();
    let path = "Books/.reading/Jane_Doe#My_Book.txt";
    fs::write(dev.path().join(path), b"new content").unwrap();
    fs::write(dir.join("._mirror.txt"), b"AppleDouble").unwrap();
    fs::write(
        dev.path().join(profile.mounted_cache()),
        json!([{"lpath":path,"title":"Old","size":3,"uuid":"stale"}]).to_string(),
    )
    .unwrap();
    let books = folder::mounted_books(dev.path(), profile, folder::Storage::Main).unwrap();
    assert_eq!(books.len(), 1);
    assert_eq!(books[0].title, "My Book");
    assert_eq!(books[0].authors, ["Jane Doe"]);
    assert_eq!(books[0].uuid, None);
    fs::write(
        dir.join("Not#Filename.epub"),
        include_bytes!("../../formats/tests/fixtures/harbour.epub"),
    )
    .unwrap();
    let books = folder::mounted_books(dev.path(), profile, folder::Storage::Main).unwrap();
    assert!(books.iter().any(|b| b.title == "Harbour Ledger"));
}

#[test]
fn sony_505_refreshes_only_managed_artwork_and_keeps_library_comments() {
    run_in_isolated_config(
        "sony_505_refreshes_only_managed_artwork_and_keeps_library_comments",
        "BINDERY_SONY_REFRESH",
        |cfg| {
            let device = cfg.join("reader");
            let library = cfg.join("library");
            bindery_catalogue::create(&library).unwrap();
            fs::create_dir_all(device.join("database/cache")).unwrap();
            fs::write(device.join("older.txt"), b"older").unwrap();
            fs::write(
                device.join("database/cache/media.xml"),
                r#"<cache xmlns="http://www.kinoma.com/FskCache/1" nextID="3"><records><text id="2" path="older.txt" tz="0"/></records></cache>"#,
            )
            .unwrap();
            let source = cfg.join("book.epub");
            fs::write(
                &source,
                include_bytes!("../../formats/tests/fixtures/harbour.epub"),
            )
            .unwrap();
            let id = bindery_catalogue::add(
                &library,
                &source,
                &bindery_catalogue::Import {
                    title: "History".into(),
                    authors: vec!["Reader".into()],
                    fields: [("comments".into(), "Original comments".into())].into(),
                    cover: None,
                },
            )
            .unwrap();
            let p = DRIVERS
                .iter()
                .filter_map(|d| d.profile.as_ref())
                .find(|p| p.config == "PRS505")
                .unwrap();
            fs::write(
                cfg.join("device_drivers_PRS505.py.json"),
                br#"{"extra_customization":["series",false,true,false,true]}"#,
            )
            .unwrap();
            let sent =
                folder::send_mounted(&device, &library, id, p, folder::Storage::Main).unwrap();
            let raw = fs::read_to_string(device.join("database/cache/media.xml")).unwrap();
            let doc = bindery_formats::xml::Document::parse(&raw).unwrap();
            let entry = doc
                .descendants()
                .find(|n| n.attribute("path") == Some(&sent.path))
                .unwrap();
            let stamp = chrono::DateTime::<chrono::Local>::from(
                device
                    .join(&sent.path)
                    .metadata()
                    .unwrap()
                    .modified()
                    .unwrap(),
            );
            assert_eq!(entry.attribute("tz"), Some("0"));
            assert_eq!(
                entry.attribute("date").unwrap(),
                stamp.format("%a, %d %b %Y %H:%M:%S GMT").to_string()
            );
            let meta = bindery_formats::read_metadata(&device.join(&sent.path)).unwrap();
            assert!(meta.comments.unwrap_or_default().contains("SONY reader"));
            let fields = bindery_catalogue::metadata(&library, id).unwrap();
            assert_eq!(fields["comments"], "Original comments");
            let thumb = device
                .join("database/thumbnail")
                .join(&sent.path)
                .join("main_thumbnail.jpg");
            let connect = |mode: &str| {
                fs::write(
                    cfg.join("global.py.json"),
                    json!({"manage_device_metadata":mode}).to_string(),
                )
                .unwrap();
                folder::open_mounted_for_library(&device, p, folder::Storage::Main, Some(&library))
                    .unwrap();
            };
            fs::write(&thumb, b"reader cover").unwrap();
            connect("manual");
            assert_eq!(fs::read(&thumb).unwrap(), b"reader cover");
            connect("on_connect");
            assert_eq!(image::image_dimensions(&thumb).unwrap(), (168, 217));
            let cover = library
                .join(fields["path"].as_str().unwrap())
                .join("cover.jpg");
            fs::write(&cover, b"not a JPEG").unwrap();
            let prior = fs::read(&thumb).unwrap();
            connect("on_connect");
            assert_eq!(fs::read(&thumb).unwrap(), prior);
            RgbImage::new(40, 40).save(&cover).unwrap();
            connect("on_connect");
            assert_ne!(fs::read(&thumb).unwrap(), prior);
            let xml = fs::read_to_string(device.join("database/cache/cacheExt.xml")).unwrap();
            assert_eq!(xml.matches("<thumbnail ").count(), 1);
            // A firmware rebuild can drop an entry while leaving the book intact.
            let index = device.join("database/cache/media.xml");
            let damaged = r#"<cache xmlns="http://www.kinoma.com/FskCache/1" nextID="42"><records><text id="30" sourceid="1" path="protected.pdf" page="17"/></records></cache>"#;
            fs::write(&index, damaged).unwrap();
            connect("manual");
            assert_eq!(fs::read_to_string(&index).unwrap(), damaged);
            let book = device.join(&sent.path);
            let original = fs::read(&book).unwrap();
            fs::write(&book, b"replacement").unwrap();
            connect("on_connect");
            assert_eq!(fs::read_to_string(&index).unwrap(), damaged);
            fs::write(&book, original).unwrap();
            for _ in 0..2 {
                connect("on_connect");
                let raw = fs::read_to_string(&index).unwrap();
                let doc = bindery_formats::xml::Document::parse(&raw).unwrap();
                let books: Vec<_> = doc
                    .descendants()
                    .filter(|n| n.has_tag_name("text"))
                    .collect();
                assert_eq!(books.len(), 2, "{raw}");
                assert_eq!(books[0].attribute("page"), Some("17"));
                assert_eq!(books[1].attribute("id"), Some("42"));
                assert_eq!(books[1].attribute("path"), Some(sent.path.as_str()));
                assert_eq!(books[1].attribute("mime"), Some("application/epub+zip"));
                assert_eq!(doc.root_element().attribute("nextID"), Some("43"));
            }
        },
    );
}

#[test]
fn converted_kepub_honors_hyphenation_and_stylesheet_switches() {
    run_in_isolated_config(
        "converted_kepub_honors_hyphenation_and_stylesheet_switches",
        "BINDERY_KEPUB_STYLE_TEST",
        |cfg| {
            let lib = cfg.join("library");
            let dev = cfg.join("reader");
            fs::create_dir_all(&dev).unwrap();
            bindery_catalogue::create(&lib).unwrap();
            let source = cfg.join("book.epub");
            fs::write(
                &source,
                include_bytes!("../../formats/tests/fixtures/harbour.epub"),
            )
            .unwrap();
            let (id, _) = bindery_catalogue::import_file(&lib, &source).unwrap();
            let p = kobo_profile(0x4232);
            let config = cfg.join("device_drivers_KOBOTOUCH.py.json");
            for modify in [false, true] {
                fs::write(&config,json!({"kepubify":true,"affect_hyphenation":true,"hyphenation_min_chars":8,"modify_css":modify,"per_device_css":{"pid=-1":"p { letter-spacing: 2.25px; }"}}).to_string()).unwrap();
                let sent = folder::send_mounted(&dev, &lib, id, &p, folder::Storage::Main).unwrap();
                let mut zip = ZipArchive::new(File::open(dev.join(&sent.path)).unwrap()).unwrap();
                let mut text = String::new();
                for i in 0..zip.len() {
                    let mut file = zip.by_index(i).unwrap();
                    if file.name().unwrap().ends_with(".xhtml") {
                        file.read_to_string(&mut text).unwrap();
                    }
                }
                assert!(text.contains("-webkit-hyphenate-limit-chars: 8 3 3;"));
                assert_eq!(text.contains("letter-spacing: 2.25px;"), modify);
            }
        },
    );
}

/// Real file operations on isolated volumes. MTP and SmartDevice have their
/// own virtual transport tests. Every mounted profile must round-trip a book.
#[test]
fn every_storage_profile_round_trips_a_book() {
    run_in_isolated_config(
        "every_storage_profile_round_trips_a_book",
        "BINDERY_ALL_PROFILES",
        |cfg| {
            let library = cfg.join("library");
            bindery_catalogue::create(&library).unwrap();
            let epub = cfg.join("source.epub");
            fs::write(
                &epub,
                include_bytes!("../../formats/tests/fixtures/harbour.epub"),
            )
            .unwrap();
            let mut samples = Vec::new();
            for format in ["epub", "txt", "pdf", "mobi", "fb2"] {
                let file = epub.with_extension(format);
                if format != "epub" {
                    bindery_formats::convert(&epub, &file).unwrap();
                }
                let id = bindery_catalogue::add(
                    &library,
                    &file,
                    &bindery_catalogue::Import {
                        title: format!("Harbour {format}"),
                        authors: vec!["Ada North".into()],
                        ..Default::default()
                    },
                )
                .unwrap();
                samples.push((format, id));
            }
            let local = folder::Profile::folder();
            let profiles = DRIVERS
                .iter()
                .filter_map(|d| d.profile.as_ref())
                .chain([&local]);
            let stock = std::env::var_os("CALIBRE_CURRENT_BIN");
            let mut cases = Vec::new();
            let mut count = 0;
            for base in profiles {
                for (slot, location) in [
                    (folder::Storage::Main, "main"),
                    (folder::Storage::CardA, "A"),
                    (folder::Storage::CardB, "B"),
                ] {
                    let mut profile = base.clone();
                    let main = tempfile::tempdir().unwrap();
                    let card = tempfile::tempdir().unwrap();
                    let root = if slot == folder::Storage::Main {
                        main.path()
                    } else {
                        profile.main_storage = Some(main.path().to_owned());
                        card.path()
                    };
                    let profile = &profile;
                    let model = format!("{} {location}", profile.config);
                    setup_reader(profile, main.path(), root);
                    let &(format, id) = samples
                        .iter()
                        .find(|(ext, _)| {
                            profile.formats.iter().any(|v| v.eq_ignore_ascii_case(ext))
                        })
                        .unwrap_or_else(|| panic!("missing fixture for {model}"));
                    let send = || {
                        folder::send_mounted(root, &library, id, profile, slot)
                            .unwrap_or_else(|e| panic!("{model} send failed {e}"))
                    };
                    let first = send();
                    let path = root.join(&first.path);
                    assert!(path.metadata().unwrap().len() > 0, "{model}");
                    assert!(first.uuid.is_some(), "{model}");
                    let reopen = || {
                        folder::open_mounted_for_library(root, profile, slot, Some(&library))
                            .unwrap_or_else(|e| panic!("{model} reconnect failed {e}"))
                    };
                    let matches = |b: &DeviceBook| b.path == first.path && b.uuid == first.uuid;
                    assert_eq!(reopen().iter().filter(|b| matches(b)).count(), 1, "{model}");
                    let drive = || -> serde_json::Value {
                        serde_json::from_slice(
                            &fs::read(root.join(profile.drive_info_names().0)).unwrap(),
                        )
                        .unwrap()
                    };
                    let identity = drive();
                    assert_eq!(identity["location_code"], location, "{model}");
                    assert!(identity["device_store_uuid"].is_string(), "{model}");
                    let second = send();
                    assert_eq!(
                        drive()["device_store_uuid"],
                        identity["device_store_uuid"],
                        "{model}"
                    );
                    assert!(matches(&second), "{model}");
                    let books = reopen();
                    assert_eq!(books.len(), 1, "{model}");
                    assert!(matches(&books[0]), "{model}");
                    let sent = stock.as_ref().map(|_| {
                        let base = cfg.join(count.to_string());
                        let main = base.join("main");
                        let target = base.join(location);
                        fs::create_dir_all(&main).unwrap();
                        fs::create_dir_all(&target).unwrap();
                        setup_reader(profile, &main, &target);
                        fs::copy(
                            epub.with_extension(format),
                            base.join(format!("source.{format}")),
                        )
                        .unwrap();
                        fs::copy(root.join(profile.mounted_cache()), base.join("cache")).unwrap();
                        reader_files(root)
                    });
                    folder::remove_mounted(root, Some(profile), slot, &books[0])
                        .unwrap_or_else(|e| panic!("{model} remove failed {e}"));
                    assert!(!path.exists() && reopen().is_empty(), "{model}");
                    if let Some(sent) = sent {
                        cases.push(json!([
                            profile.config,
                            location,
                            format,
                            id,
                            first.uuid,
                            first.path,
                            identity,
                            sent,
                            reader_files(root)
                        ]));
                    }
                    count += 1;
                }
            }
            assert_eq!(count, 104 * 3);
            if let Some(bin) = stock {
                assert_eq!(cases.len(), count);
                fs::write(cfg.join("cases.json"), serde_json::to_vec(&cases).unwrap()).unwrap();
                let output = Command::new(PathBuf::from(bin).join("calibre-debug"))
                    .env("CALIBRE_CONFIG_DIRECTORY", cfg.join("calibre"))
                    .env("CALIBRE_OVERRIDE_LANG", "en")
                    .args(["-c", "import sys; exec(sys.argv[1], {})", MOUNTED_REFERENCE])
                    .arg(cfg)
                    .output()
                    .unwrap();
                assert!(
                    output.status.success()
                        && String::from_utf8_lossy(&output.stdout)
                            .lines()
                            .any(|line| line == "matched 312 storage cases"),
                    "{}",
                    String::from_utf8_lossy(&output.stderr)
                );
            }
        },
    );
}

#[test]
fn reading_app_presets_preserve_overrides_and_restore_defaults() {
    use bindery_devices::presets::{
        ReadingApp::{GenericEpub, Kindle},
        Transport::{Android, Mtp},
        apply,
    };
    run_in_isolated_config(
        "reading_app_presets_preserve_overrides_and_restore_defaults",
        "BINDERY_READING_APP_PRESETS",
        |cfg| {
            let android = DRIVERS
                .iter()
                .filter_map(|d| d.profile.as_ref())
                .find(|p| p.config == "ANDROID")
                .unwrap();
            let formats = json!(["azw3", "mobi", "azw", "azw1", "azw4", "pdf"]);
            let usb = "device_drivers_ANDROID.py.json";
            fs::write(cfg.join(usb), r#"{"save_template":"{title}"}"#).unwrap();
            apply(Android, Kindle).unwrap();
            let prefs = folder::config_file(usb).unwrap();
            assert_eq!(
                prefs["extra_customization"],
                json!([
                    "kindle,eBooks/import,wordplayer/calibretransfer,Books,sdcard/ebooks",
                    ""
                ])
            );
            assert_eq!(json!(android.send_formats().unwrap()), formats);
            assert!(!android.driver_preferences().unwrap().use_subdirs);
            apply(Android, GenericEpub).unwrap();
            assert_eq!(
                folder::config_file(usb).unwrap(),
                json!({"save_template":"{title}","use_author_sort":false,"read_metadata":true,
                    "extra_customization":["eBooks/import, wordplayer/calibretransfer, Books, sdcard/ebooks",""],
                    "format_map":["epub","pdf"],"use_subdirs":true})
            );
            assert_eq!(android.send_formats().unwrap(), android.formats);

            let mtp = "mtp_devices.json";
            let mut original = json!({"device-123":{"format_map":["txt"]},"rules":[["pdf","School"]],"blacklist":["private"]});
            fs::write(cfg.join(mtp), original.to_string()).unwrap();
            apply(Mtp, Kindle).unwrap();
            let prefs = folder::config_file(mtp).unwrap();
            assert_eq!(prefs["send_to"][2], "Calibre_Companion");
            assert_eq!(prefs["format_map"], formats);
            assert_eq!(prefs["send_template"], "{title} - {authors}");
            let mut custom = original.clone();
            custom["send_to"] = json!([
                "Docs",
                "kindle",
                "Other",
                "Android/data/com.amazon.kindle/files"
            ]);
            fs::write(cfg.join(mtp), custom.to_string()).unwrap();
            for _ in 0..2 {
                apply(Mtp, Kindle).unwrap();
                assert_eq!(
                    folder::config_file(mtp).unwrap()["send_to"],
                    json!([
                        "Android/data/com.amazon.kindle/files",
                        "kindle",
                        "Docs",
                        "Other"
                    ])
                );
            }
            apply(Mtp, GenericEpub).unwrap();
            assert_eq!(folder::config_file(mtp).unwrap(), original);
            original["send_to"] = json!(42);
            fs::write(cfg.join(mtp), original.to_string()).unwrap();
            assert!(apply(Mtp, Kindle).is_err());
            assert_eq!(folder::config_file(mtp).unwrap(), original);
        },
    );
}

#[test]
fn kindle_card_uses_main_collection_index() {
    use sha1::{Digest, Sha1};
    run_in_isolated_config(
        "kindle_card_uses_main_collection_index",
        "BINDERY_KINDLE_CARD",
        |cfg| {
            let main = cfg.join("main");
            let card = cfg.join("card");
            let mut profile = kindle_profile(0x0003);
            profile.main_storage = Some(main.clone());
            fs::create_dir_all(card.join("documents")).unwrap();
            fs::write(card.join("documents/story.txt"), b"story").unwrap();
            let hash = format!("{:x}", Sha1::digest(b"/mnt/us/documents/story.txt"));
            for (root, name) in [(&main, "Stories@en-US"), (&card, "Wrong@en-US")] {
                fs::create_dir_all(root.join("system")).unwrap();
                fs::write(
                    root.join("system/collections.json"),
                    json!({(name): {"items":[format!("*{hash}")]}}).to_string(),
                )
                .unwrap();
            }
            let books =
                folder::open_mounted_for_library(&card, &profile, folder::Storage::CardA, None)
                    .unwrap();
            assert_eq!(books.len(), 1);
            assert_eq!(books[0].collections, ["Stories"]);
        },
    );
}

#[test]
fn kobotouch_migrates_three_legacy_layouts_without_rewriting_on_read() {
    run_in_isolated_config(
        "kobotouch_migrates_three_legacy_layouts_without_rewriting_on_read",
        "BINDERY_KOBO_OPTIONS",
        |cfg| {
            let name = "device_drivers_KOBOTOUCH.py.json";
            let path = cfg.join("device_drivers_KOBOTOUCHEXTENDED.py.json");
            for (tail, series, css) in [
                (json!([true, "trace"]), true, false),
                (json!([false, true, "trace"]), false, false),
                (json!([false, true, true, "trace"]), false, true),
            ] {
                let mut old = json!(["tags", true, false, true, false, true, true, false, true]);
                old.as_array_mut()
                    .unwrap()
                    .extend_from_slice(tail.as_array().unwrap());
                old.as_array_mut().unwrap().push(json!("extension setting"));
                let raw =
                    json!({"extra_customization":old,"save_template":"Books/{title}"}).to_string();
                fs::write(&path, &raw).unwrap();
                let opts = folder::config_file(name).unwrap();
                assert_eq!(opts["extra_customization"], json!(["extension setting"]));
                assert_eq!(opts["debugging_title"], "trace");
                assert_eq!(opts["support_newer_firmware"], true);
                assert_eq!(opts["collections_columns"], "tags");
                assert_eq!(opts["delete_empty_collections"], false);
                let prefs = kobo_metadata::Settings::from_raw(opts).unwrap();
                assert_eq!(prefs.update_device_metadata, series);
                assert_eq!(prefs.update_series, series);
                assert_eq!(
                    bindery_devices::kobo_send::Settings::load()
                        .unwrap()
                        .modify_css,
                    css
                );
                let cover = bindery_devices::kobo_covers::Preferences::load(false).unwrap();
                assert!(cover.upload_covers && cover.keep_cover_aspect && !cover.upload_grayscale);
                assert_eq!(fs::read_to_string(&path).unwrap(), raw);
                assert!(!cfg.join(name).exists());
            }
            bindery_devices::kobo_covers::Preferences::set_upload_covers(false, false).unwrap();
            let saved = folder::config_file(name).unwrap();
            assert_eq!(saved["upload_covers"], false);
            assert_eq!(saved["save_template"], "Books/{title}");
            assert_eq!(saved["extra_customization"], json!(["extension setting"]));
            let unrelated = json!({"extra_customization":["settings",true]});
            fs::write(cfg.join(name), unrelated.to_string()).unwrap();
            assert_eq!(folder::config_file(name).unwrap(), unrelated);
        },
    );
}

#[test]
fn every_mounted_format_is_discoverable_in_each_upload_directory() {
    run_in_isolated_config(
        "every_mounted_format_is_discoverable_in_each_upload_directory",
        "BINDERY_ALL_FORMATS",
        |cfg| {
            use folder::Storage::{CardA, CardB, Main};
            let local = folder::Profile::folder();
            let mut failures = Vec::new();
            let mut count = 0;
            for profile in DRIVERS
                .iter()
                .filter_map(|d| d.profile.as_ref())
                .chain([&local])
            {
                let name = &profile.config;
                // Narrowing send preferences must not hide built-in formats.
                fs::write(
                    cfg.join(format!("device_drivers_{name}.py.json")),
                    br#"{"format_map":["customext"],"read_metadata":false}"#,
                )
                .unwrap();
                for (slot, dirs) in [
                    (Main, &profile.main),
                    (CardA, &profile.card_a),
                    (CardB, &profile.card_b),
                ] {
                    let root = tempfile::tempdir().unwrap();
                    let main = tempfile::tempdir().unwrap();
                    let mut profile = profile.clone();
                    if slot != Main {
                        profile.main_storage = Some(main.path().to_owned());
                    }
                    setup_reader(
                        &profile,
                        profile.main_storage.as_deref().unwrap_or(root.path()),
                        root.path(),
                    );
                    let mut expected = std::collections::BTreeSet::new();
                    for (i, dir) in dirs.iter().enumerate() {
                        let target = root.path().join(dir);
                        fs::create_dir_all(&target).unwrap();
                        for (j, fmt) in profile
                            .formats
                            .iter()
                            .map(String::as_str)
                            .chain(["customext"])
                            .enumerate()
                        {
                            for (case, ext) in
                                [fmt.to_lowercase(), fmt.to_uppercase()].iter().enumerate()
                            {
                                let file = target.join(format!("Sample-{i}-{j}-{case}.{ext}"));
                                fs::write(&file, b"fixture").unwrap();
                                expected.insert(
                                    file.strip_prefix(root.path())
                                        .unwrap()
                                        .to_string_lossy()
                                        .replace('\\', "/"),
                                );
                            }
                        }
                    }
                    let books = folder::mounted_books(root.path(), &profile, slot)
                        .unwrap_or_else(|e| panic!("{name} {slot:?} {e}"));
                    count += expected.len();
                    for b in books {
                        assert!(
                            expected.remove(&b.path),
                            "{name} {slot:?} duplicate or unexpected {}",
                            b.path
                        );
                    }
                    if !expected.is_empty() {
                        failures.push(format!(
                            "{name} {slot:?} missing {} files including {:?}",
                            expected.len(),
                            expected.first()
                        ));
                    }
                }
            }
            eprintln!("Checked {count} file paths");
            assert!(failures.is_empty(), "{}", failures.join("\n"));
        },
    );
}

#[test]
fn kobo_pre_import_cover_cleanup_short_hex_composite_shelves_and_sony_manual_plugboard() {
    run_in_isolated_config(
        "kobo_pre_import_cover_cleanup_short_hex_composite_shelves_and_sony_manual_plugboard",
        "BINDERY_REGRESSION_AUDIT_CHILD",
        |cfg| {
            let dir = tempfile::tempdir().unwrap();
            let lib = dir.path().join("Library");
            bindery_catalogue::create(&lib).unwrap();
            bindery_catalogue::custom::create(
                &lib,
                "myshelves",
                "My Shelves",
                "composite",
                true,
                json!({"composite_template": "Alpha, Beta"}),
            )
            .unwrap();

            let src = dir.path().join("sample.epub");
            create_minimal_epub(&src, "p { color: black; }");
            let id = bindery_catalogue::add(
                &lib,
                &src,
                &bindery_catalogue::Import {
                    title: "Audit Novel".into(),
                    authors: vec!["Ada North".into()],
                    ..Default::default()
                },
            )
            .unwrap();
            // Wide blue cover so letterbox_fs_covers_color="#f00" fills top/bottom bars with pure red.
            let cover_img = RgbImage::from_pixel(400, 100, Rgb([20, 40, 220]));
            let mut cover_bytes = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(cover_img)
                .write_to(&mut cover_bytes, ImageFormat::Jpeg)
                .unwrap();
            bindery_catalogue::edit(
                &lib,
                id,
                &BTreeMap::new(),
                Some(Some(cover_bytes.get_ref())),
            )
            .unwrap();

            // 1. Kobo 3-digit hex letterbox color (#f00 -> red) + pre-import cover cleanup on remove_mounted.
            let kobo = dir.path().join("Kobo");
            let kobo_db = create_kobo_db(&kobo, true);
            fs::write(
                cfg.join("global.py.json"),
                serde_json::to_vec(&json!({"manage_device_metadata": "manual"})).unwrap(),
            )
            .unwrap();
            fs::write(
                cfg.join("device_drivers_KOBOTOUCH.py.json"),
                serde_json::to_vec(&json!({
                    "upload_covers": true,
                    "upload_grayscale": false,
                    "png_covers": true,
                    "keep_cover_aspect": true,
                    "letterbox_fs_covers": true,
                    "letterbox_fs_covers_color": "#f00",
                    "kepubify": false,
                    "manage_collections": true,
                    "use_collections_columns": true,
                    "collections_columns": "#myshelves",
                    "create_collections": true
                }))
                .unwrap(),
            )
            .unwrap();
            let kobo_prof = kobo_profile(0x4236);
            let sent_kobo =
                folder::send_mounted(&kobo, &lib, id, &kobo_prof, folder::Storage::Main).unwrap();
            let mut kobo_covers = Vec::new();
            let mut stack = vec![kobo.join(".kobo-images")];
            while let Some(d) = stack.pop() {
                if !d.is_dir() {
                    continue;
                }
                for entry in fs::read_dir(d).unwrap() {
                    let p = entry.unwrap().path();
                    if p.is_dir() {
                        stack.push(p);
                    } else {
                        kobo_covers.push(p);
                    }
                }
            }
            let full_cover = kobo_covers
                .iter()
                .find(|p| {
                    p.file_name()
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .ends_with("N3_FULL.parsed")
                })
                .expect("N3_FULL.parsed cover uploaded");
            let decoded = image::load_from_memory(&fs::read(full_cover).unwrap())
                .unwrap()
                .to_rgb8();
            let top_px = decoded.get_pixel(10, 10);
            assert!(
                top_px[0] > 230 && top_px[1] < 25 && top_px[2] < 25,
                "expected red letterbox from #f00, got {top_px:?}"
            );

            // Composite multi-value custom column splits into two distinct Kobo shelves
            // both on send_mounted (pre-import) and on sync_all (post-import).
            let read_shelves = |db_path: &Path| -> Vec<String> {
                let conn = Connection::open(db_path).unwrap();
                let mut stmt = conn
                    .prepare("SELECT ShelfName FROM ShelfContent WHERE _IsDeleted = 'false' ORDER BY ShelfName")
                    .unwrap();
                stmt.query_map([], |r| r.get(0))
                    .unwrap()
                    .collect::<Result<_, _>>()
                    .unwrap()
            };
            assert_eq!(read_shelves(&kobo_db), vec!["Alpha", "Beta"]);
            fs::write(
                cfg.join("global.py.json"),
                serde_json::to_vec(&json!({"manage_device_metadata": "on_connect"})).unwrap(),
            )
            .unwrap();
            {
                let conn = Connection::open(&kobo_db).unwrap();
                conn.execute("DELETE FROM ShelfContent", []).unwrap();
                let cid = format!("file:///mnt/onboard/{}", sent_kobo.path);
                conn.execute(
                    "INSERT INTO content (ContentID, BookID, Title, Attribution) VALUES (?, NULL, 'Audit Novel', 'Ada North')",
                    [&cid],
                )
                .unwrap();
            }
            let shelf_changes = kobo_shelves::sync_all_for_device(
                &kobo,
                0,
                &lib,
                std::slice::from_ref(&sent_kobo),
                "KOBOTOUCH",
                None,
            )
            .unwrap();
            assert!(shelf_changes >= 2);
            assert_eq!(read_shelves(&kobo_db), vec!["Alpha", "Beta"]);
            {
                let conn = Connection::open(&kobo_db).unwrap();
                // Remove row from KoboReader.sqlite to simulate pre-import state before removal.
                conn.execute("DELETE FROM content", []).unwrap();
            }
            folder::remove_mounted(&kobo, Some(&kobo_prof), folder::Storage::Main, &sent_kobo)
                .unwrap();
            assert!(
                kobo_covers.iter().all(|p| !p.exists()),
                "pre-import Kobo covers must be cleaned up on remove_mounted"
            );

            // 2. Sony PRST1 send_mounted in manual mode still applies device_db plugboard.
            let sony = dir.path().join("SonyManual");
            let sony_db = create_prst1_db(&sony);
            fs::write(
                cfg.join("global.py.json"),
                serde_json::to_vec(&json!({"manage_device_metadata": "manual"})).unwrap(),
            )
            .unwrap();
            Connection::open(lib.join("metadata.db"))
                .unwrap()
                .execute(
                    "INSERT OR REPLACE INTO preferences(key,val) VALUES('plugboards',?)",
                    [
                        json!({"device_db": {"PRST1": [["ManualPB: {title}", "title"]]}})
                            .to_string(),
                    ],
                )
                .unwrap();
            let sony_prof = DRIVERS
                .iter()
                .filter_map(|d| d.profile.as_ref())
                .find(|p| p.config == "PRST1")
                .unwrap();
            folder::send_mounted(&sony, &lib, id, sony_prof, folder::Storage::Main).unwrap();
            let title: String = Connection::open(&sony_db)
                .unwrap()
                .query_row("SELECT title FROM books", [], |r| r.get(0))
                .unwrap();
            assert_eq!(title, "ManualPB: Audit Novel");
        },
    );
}

fn setup_reader(profile: &folder::Profile, main: &Path, root: &Path) {
    match profile.config.as_str() {
        "KOBO" | "KOBOTOUCH" => {
            let db = create_kobo_db(main, true);
            Connection::open(&db)
                .unwrap()
                .execute_batch(
                    "
                ALTER TABLE content ADD COLUMN ReadStatus INTEGER;
                ALTER TABLE content ADD COLUMN FirstTimeReading TEXT;
                ALTER TABLE content ADD COLUMN FavouritesIndex INTEGER;
                CREATE TABLE volume_shortcovers (volumeid TEXT);
                CREATE TABLE content_keys (volumeid TEXT);
                CREATE TABLE Bookmark (VolumeID TEXT);
                CREATE TABLE content_settings (ContentID TEXT);
                CREATE TABLE ratings (ContentID TEXT);
            ",
                )
                .unwrap();
            if profile.config == "KOBO" {
                Connection::open(db)
                    .unwrap()
                    .execute("UPDATE dbversion SET version = 170", [])
                    .unwrap();
            }
        }
        "PRS505" => {
            fs::create_dir_all(main.join("database/cache")).unwrap();
            fs::write(
                main.join("database/cache/media.xml"),
                r#"<cache xmlns="http://www.kinoma.com/FskCache/1"><records></records></cache>"#,
            )
            .unwrap();
            if main != root {
                fs::create_dir_all(root.join("Sony Reader/database")).unwrap();
                fs::write(
                    root.join("Sony Reader/database/cache.xml"),
                    r#"<cache xmlns="http://www.kinoma.com/FskCache/1"></cache>"#,
                )
                .unwrap();
            }
        }
        "WEBOS" => {
            let covers = if main == root {
                ".palmkindle/coverCache"
            } else {
                "coverCache"
            };
            fs::create_dir_all(root.join(covers)).unwrap();
        }
        "PRST1" => {
            let db = Connection::open(create_prst1_db(root)).unwrap();
            for table in [
                "deleted_markups",
                "dic_histories",
                "annotation",
                "bookmark",
                "current_position",
                "freehand",
                "history",
                "layout_cache",
                "preference",
            ] {
                db.execute(&format!("CREATE TABLE {table} (content_id INTEGER)"), [])
                    .unwrap();
            }
        }
        _ => {}
    }
}

fn reader_files(root: &Path) -> Vec<String> {
    let mut dirs = vec![root.to_owned()];
    let mut files = Vec::new();
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                files.push(
                    path.strip_prefix(root)
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .replace('\\', "/"),
                );
            }
        }
    }
    files.sort();
    files
}

// Run the installed Calibre drivers in one process against separate, disposable readers.
// Calibre disables Python assertions in release builds, so raise on every mismatch.
const MOUNTED_REFERENCE: &str = r#"
from calibre.customize.builtins import plugins
from calibre.devices.usbms.driver import USBMS
from calibre.devices.folder_device.driver import FOLDER_DEVICE
from calibre.ebooks.metadata.book.base import Metadata
from calibre.devices.usbms.books import Book
from calibre.ebooks.metadata.book.json_codec import JsonCodec
from pathlib import Path
from types import SimpleNamespace
from io import BytesIO, StringIO
from contextlib import redirect_stderr
from PIL import Image
import json, sys, traceback


def equal(field, actual, expected):
    if actual != expected:
        raise AssertionError((field, actual, expected))

def check(cls, base, location, fmt, book_id, uuid, path, identity, sent, removed):
    root = base / location
    # Folder devices only have a main volume. Mount each test folder independently.
    folder = cls.__name__ == 'FOLDER_DEVICE_FOR_CONFIG'
    main = root if folder else base / 'main'
    device = FOLDER_DEVICE(str(main)) if folder else cls(None)
    device._main_prefix = str(main) + '/'
    device._card_a_prefix = str(base / 'A') + '/' if location == 'A' else None
    device._card_b_prefix = str(base / 'B') + '/' if location == 'B' else None
    device.report_progress = lambda *args: None
    device.current_library_uuid = identity['last_library_uuid']
    device.detected_device = SimpleNamespace(idProduct=0x4237)
    if cls.__name__ in ('KOBO', 'KOBOTOUCH', 'ANDROID', 'PRST1'):
        device.post_open_callback()
    if cls.__name__ == 'KOBOTOUCH':
        device.debugging_title = device.get_debugging_title()
    mi = Metadata('Harbour ' + fmt, ['Ada North'])
    mi.author_sort = 'North, Ada'
    mi.application_id = mi.id = book_id
    mi.uuid = uuid
    thumb = BytesIO()
    Image.new("RGB", (120, 160)).save(thumb, "JPEG")
    mi.thumbnail = (120, 160, thumb.getvalue())
    card = None if folder else {'main': None, 'A': 'carda', 'B': 'cardb'}[location]
    src = base / ('source.' + fmt)
    drive = device._update_driveinfo_file(str(root) + '/', location)
    books = []
    with (base / 'cache').open('rb') as stream:
        JsonCodec().decode_from_file(stream, books, Book, str(root) + '/')
    book, = books
    slot = [None, 'carda', 'cardb'].index(card)
    lists = [None, None, None]
    lists[slot] = device.booklist_class(card, str(root) + '/', device.settings())
    payload = src.read_bytes()
    for _ in range(2):
        src.write_bytes(payload)
        with redirect_stderr(StringIO()) as log:
            paths = device.upload_books([str(src)], [src.name], on_card=card, metadata=[mi])
        # USBMS swallows cover errors. PRS-T1 assumes every card is card A.
        diagnostic = log.getvalue()
        if cls.__name__ == 'PRST1' and location == 'B':
            equal('cover error', diagnostic.count('Traceback'), 1)
            equal('cover handler', 'prst1/driver.py' in diagnostic, True)
            equal('card prefix', diagnostic.splitlines()[-1], 'TypeError: must be str, not NoneType')
        else:
            equal('upload errors', diagnostic, '')
        dest = Path(paths[0][0])
        equal('payload', dest.read_bytes() == src.read_bytes(), True)
        equal('path', dest.relative_to(root).as_posix(), path)
        device.add_books_to_metadata(paths, [mi], lists)
        reference, = lists[slot]
        for key in ('title', 'authors', 'application_id', 'uuid', 'author_sort', 'lpath'):
            equal(key, getattr(book, key), getattr(reference, key))
        device.sync_booklists(lists)
    def files():
        return {p.relative_to(root).as_posix() for p in root.rglob('*') if p.is_file()}
    uploaded = files()
    device.delete_books([str(dest)])
    device.remove_books_from_metadata([str(dest)], [lists[slot]])
    device.sync_booklists(lists)
    # Stock Kobo accepts uploads to B but its deletion guard only recognizes
    # main and A. Bindery has already verified deletion on all three volumes.
    kobo_b = location == 'B' and cls.__name__ in ('KOBO', 'KOBOTOUCH')
    if kobo_b:
        equal('stock path guard', device.is_path_on_device(str(dest)), False)
    equal('file after deletion', dest.exists(), kobo_b)
    for key in ('device_name', 'location_code', 'calibre_version', 'last_library_uuid'):
        equal(key, drive[key], identity[key])
    remaining = files()
    if kobo_b:
        remaining.remove(path)
    if cls.__name__ == 'PRST1':
        # Stock leaves orphan thumbnails and uses ID 1 before repairing card IDs.
        # Bindery uses the card range immediately and cleans up on removal.
        thumb = 'Sony_Reader/database/cache/books/{}/thumbnail/main_thumbnail.jpg'
        if location != 'B':
            uploaded.remove(thumb.format(1))
            remaining.remove(thumb.format(1))
        sent.remove(thumb.format(1 if location == 'main' else 4294967297))
    equal('sent', uploaded, set(sent))
    equal('removed', remaining, set(removed))

fixtures = Path(sys.argv[2])
cases = json.loads((fixtures / 'cases.json').read_text())
classes = {c.__name__: c for c in plugins if issubclass(c, USBMS)}
errors = []
for index, (name, *case) in enumerate(cases):
    try:
        check(classes[name], fixtures / str(index), *case)
    except Exception:
        errors.append(f'{name} {case[0]}: {traceback.format_exc()}')
if errors:
    raise RuntimeError('\n'.join(errors))
print(f'matched {len(cases)} storage cases')
"#;
