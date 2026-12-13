use bindery_devices::{
    DRIVERS, DeviceBook, EXTENSIONS, drivers, folder, folder_books, kobo_catalogue, kobo_covers,
    kobo_send, kobo_shelves, preferred_format, send_to_folder, xteink,
};
use std::fs;

fn setup_library() -> (tempfile::TempDir, std::path::PathBuf, i64) {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let txt = dir.path().join("voyage.txt");
    fs::write(&txt, "Voyage prose for device transfer.").unwrap();
    let id = bindery_catalogue::add(
        &lib,
        &txt,
        &bindery_catalogue::Import {
            title: "Sea Voyage".into(),
            authors: vec!["Ana Garcia".into()],
            ..Default::default()
        },
    )
    .unwrap();
    (dir, lib, id)
}

fn driver_by_config(config: &str) -> &'static bindery_devices::Driver {
    DRIVERS
        .iter()
        .find(|d| d.profile.as_ref().is_some_and(|p| p.config == config))
        .unwrap_or_else(|| panic!("missing driver with profile.config == {config}"))
}

#[test]
fn driver_registry_contains_full_calibre_inventory_and_extensions() {
    assert!(DRIVERS.len() >= 105);
    assert!(EXTENSIONS.iter().any(|e| e == "epub"));
    assert!(EXTENSIONS.iter().any(|e| e == "azw3"));
    let active = drivers();
    assert!(active.len() >= 100);
    for suffix in [
        ".KOBOTOUCH",
        ".KINDLE2",
        ".PRS505",
        ".PRST1",
        ".SMART_DEVICE_APP",
        ".MTP_DEVICE",
    ] {
        assert!(
            active.iter().any(|d| d.class.ends_with(suffix)),
            "missing active driver ending with {suffix}"
        );
    }
}

#[test]
fn driver_profiles_exist_for_mass_storage_models() {
    let usbms: Vec<_> = DRIVERS.iter().filter(|d| d.profile.is_some()).collect();
    assert!(usbms.len() >= 100, "got {} profiles", usbms.len());
    for d in usbms {
        let p = d.profile.as_ref().unwrap();
        assert!(!p.formats.is_empty(), "{} has no formats", d.name);
    }
}

#[test]
fn driver_candidate_matches_kobo_and_rejects_unrelated_usb_ids() {
    let kobo = driver_by_config("KOBOTOUCH");
    assert!(kobo.candidate(0x2237, 0x4236, 0x0110));
    assert!(!kobo.candidate(0x0000, 0x0000, 0x0000));
}

#[test]
fn profile_apply_usb_revision_adjusts_tolino_and_nook_color_folders() {
    let mut tolino = driver_by_config("TOLINO").profile.clone().unwrap();
    tolino.apply_usb_revision(0x6052, 0x0100);
    assert_eq!(tolino.main, vec!["Books"]);

    tolino.apply_usb_revision(0x1688, 0x0226);
    assert_eq!(tolino.main, vec!["Books"]);
    tolino.apply_usb_revision(0x1688, 0x0225);
    assert_eq!(tolino.main, vec![""]);

    let mut nook = driver_by_config("NOOK_COLOR").profile.clone().unwrap();
    nook.apply_usb_revision(0x000e, 0x0100);
    assert_eq!(nook.main, vec!["NOOK/Books"]);
    nook.apply_usb_revision(0x000b, 0x0100);
    assert_eq!(nook.main, vec!["NOOK/My Files"]);
    nook.apply_usb_revision(0x0002, 0x0100);
    assert_eq!(nook.main, vec!["My Files"]);
    assert_eq!(nook.card_a, nook.main);
    assert_eq!(nook.scan_main, nook.main);
}

#[test]
fn preferred_format_selects_highest_priority_available_case_insensitively() {
    let pref = vec!["kepub".into(), "epub".into(), "txt".into()];
    assert_eq!(
        preferred_format(&pref, &["PDF".into(), "TXT".into(), "EPUB".into()]),
        Some("epub")
    );
    assert_eq!(
        preferred_format(&pref, &["PDF".into(), "MOBI".into()]),
        None
    );
}

#[test]
fn folder_send_list_reopen_and_remove_preserves_library_bytes() {
    let (dir, lib, id) = setup_library();
    let device = dir.path().join("Reader");
    fs::create_dir_all(&device).unwrap();

    let sent = send_to_folder(&device, &lib, id).unwrap();
    assert_eq!(sent.title, "Sea Voyage");
    assert_eq!(sent.authors, vec!["Ana Garcia"]);
    assert!(device.join(&sent.path).is_file());

    let listed = folder_books(&device).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].path, sent.path);

    // Metadata cache persists on the device volume without leaving lock files behind.
    assert!(device.join(".metadata.calibre").is_file());
    assert!(!device.join(".bindery-device.lock").exists());

    let remaining = folder::remove_mounted(&device, None, folder::Storage::Main, &sent).unwrap();
    assert!(remaining.is_empty());
    assert!(!device.join(&sent.path).exists());
    assert!(folder_books(&device).unwrap().is_empty());
}

#[test]
fn folder_send_rejects_library_root_as_device_target() {
    let (_dir, lib, id) = setup_library();
    assert!(send_to_folder(&lib, &lib, id).is_err());
}

#[test]
fn folder_library_uuid_reads_created_catalogue_uuid() {
    let (_dir, lib, _id) = setup_library();
    let uuid = folder::library_uuid(&lib).unwrap();
    assert!(!uuid.is_empty());
    assert_eq!(uuid.len(), 36);
}

#[test]
fn folder_default_name_formats_author_and_title() {
    let book = folder::TransferBook {
        file: std::path::PathBuf::from("lantern.epub"),
        format: "epub".into(),
        plugboards: serde_json::Value::Null,
        stored: Default::default(),
        template_fields: Default::default(),
        metadata: serde_json::json!({
            "title": "Lantern Light",
            "authors": ["Ada Lovelace"],
            "author_sort": "Lovelace, Ada",
            "title_sort": "Lantern Light"
        }),
    };
    let name = folder::default_name(&book).unwrap();
    assert!(name.contains("Lantern Light"), "{name}");
    assert!(name.contains("Ada Lovelace"), "{name}");
    assert!(name.ends_with(".epub"), "{name}");
}

#[test]
fn xteink_split_file_and_folder_path_validate_and_reject_traversal() {
    assert_eq!(
        xteink::split_file("/Books/novel.epub").unwrap(),
        ("/Books", "novel.epub")
    );
    assert_eq!(
        xteink::split_file("/novel.epub").unwrap(),
        ("/", "novel.epub")
    );
    assert!(xteink::split_file("../escape.epub").is_err());
    assert!(xteink::split_file("/Books/../escape.epub").is_err());
    assert!(xteink::split_file("").is_err());
    assert!(xteink::split_file("/dir/").is_err());

    assert_eq!(xteink::folder_path("/Books/").unwrap(), "/Books");
    assert_eq!(xteink::folder_path("/").unwrap(), "/");
    assert!(xteink::folder_path("/Books/../secret").is_err());

    let leaf = xteink::filename("Title: With/Slash");
    assert!(leaf.ends_with(".epub"), "{leaf}");
    assert!(!leaf.contains('/'), "{leaf}");
}

#[test]
fn xteink_address_validates_endpoints_and_rejects_bad_schemes() {
    assert!(xteink::address("http://192.168.1.50").is_ok());
    assert!(xteink::address("192.168.1.50:8080").is_ok());
    assert!(xteink::address("ftp://192.168.1.50").is_err());
}

#[test]
fn kobo_effective_product_detects_2024_shared_pid_models() {
    let dir = tempfile::tempdir().unwrap();
    let kobo = dir.path().join(".kobo");
    fs::create_dir_all(&kobo).unwrap();
    // Without version file, keeps original product id.
    assert_eq!(
        kobo_send::effective_product(0x4237, Some(dir.path())),
        0x4237
    );
    // Version file suffix distinguishes Clara BW (391 -> 0x4239) and Tolino Shine (691 -> 0x5239).
    fs::write(
        kobo.join("version"),
        "N428000000000,1,4.39.22861,1,1,00000000-0000-0000-0000-000000000391",
    )
    .unwrap();
    assert_eq!(
        kobo_send::effective_product(0x4237, Some(dir.path())),
        0x4239
    );
    fs::write(
        kobo.join("version"),
        "N428000000000,1,5.0.0,1,1,00000000-0000-0000-0000-000000000691",
    )
    .unwrap();
    assert_eq!(
        kobo_send::effective_product(0x4237, Some(dir.path())),
        0x5239
    );
}

#[test]
fn kobo_shelves_creates_adds_removes_and_protects_system_shelves_and_store_books() {
    let dir = tempfile::tempdir().unwrap();
    let kobo_dir = dir.path().join(".kobo");
    fs::create_dir_all(&kobo_dir).unwrap();
    fs::write(dir.path().join("Book.epub"), b"epub").unwrap();
    let db_path = kobo_dir.join("KoboReader.sqlite");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE dbversion (version INTEGER);
         INSERT INTO dbversion VALUES (170);
         CREATE TABLE content (
             ContentID TEXT PRIMARY KEY,
             ContentType TEXT,
             Title TEXT,
             Attribution TEXT,
             BookID TEXT,
             IsDownloaded TEXT,
             ___UserID TEXT
         );
         CREATE TABLE Shelf (
             CreationDate TEXT,
             Id TEXT PRIMARY KEY,
             InternalName TEXT,
             LastModified TEXT,
             Name TEXT,
             Type TEXT,
             _IsDeleted TEXT,
             _IsVisible TEXT,
             _IsSynced TEXT,
             _SyncTime TEXT,
             LastAccessed TEXT
         );
         CREATE TABLE ShelfContent (
             ShelfName TEXT,
             ContentId TEXT,
             DateModified TEXT,
             _IsDeleted TEXT,
             _IsSynced TEXT,
             PRIMARY KEY (ShelfName, ContentId)
         );
         INSERT INTO content VALUES ('file:///mnt/onboard/Book.epub', '6', 'Side Book', 'Author', NULL, 'true', '');
         INSERT INTO content VALUES ('store-uuid-1', '6', 'Store Book', 'Author', NULL, 'true', 'user-1');",
    )
    .unwrap();
    drop(conn);

    let profile = driver_by_config("KOBOTOUCH").profile.as_ref().unwrap();

    // Create shelf and add sideloaded book.
    let changed = kobo_shelves::edit(
        dir.path(),
        profile,
        folder::Storage::Main,
        "Book.epub",
        "Favorites",
        kobo_shelves::Action::CreateAndAdd,
    )
    .unwrap();
    assert!(changed >= 1);

    // Remove sideloaded book from shelf.
    kobo_shelves::edit(
        dir.path(),
        profile,
        folder::Storage::Main,
        "Book.epub",
        "Favorites",
        kobo_shelves::Action::Remove,
    )
    .unwrap();

    // Protected system shelf name is refused.
    assert!(
        kobo_shelves::edit(
            dir.path(),
            profile,
            folder::Storage::Main,
            "Book.epub",
            "Wishlist",
            kobo_shelves::Action::CreateAndAdd,
        )
        .is_err()
    );

    // Store book path under .kobo is refused.
    assert!(
        kobo_shelves::edit(
            dir.path(),
            profile,
            folder::Storage::Main,
            ".kobo/kepub/store-uuid-1",
            "Favorites",
            kobo_shelves::Action::Add,
        )
        .is_err()
    );
}

#[test]
fn kobo_cover_preferences_and_visibility_defaults_match_calibre() {
    let prefs = kobo_covers::Preferences::default();
    assert!(!prefs.upload_covers);
    assert_eq!(prefs.letterbox_fs_covers_color, "#000000");

    let vis = kobo_catalogue::Visibility::default();
    assert!(!vis.show_archived_books);
    assert!(!vis.show_previews);
    assert!(!vis.show_recommendations);
}

#[test]
fn kobo_send_settings_defaults_enable_kepub_conversion() {
    let s = kobo_send::Settings::default();
    assert!(s.kepubify);
    assert!(s.override_kobo_replace_existing);
    assert_eq!(s.per_device_css, "{}");
}

#[test]
fn open_mounted_lists_and_matches_existing_books() {
    let (dir, lib, id) = setup_library();
    let device = dir.path().join("Card");
    fs::create_dir_all(&device).unwrap();
    let sent = send_to_folder(&device, &lib, id).unwrap();
    let profile = folder::Profile::folder();
    let books = folder::open_mounted(&device, &profile, folder::Storage::Main).unwrap();
    assert_eq!(books.len(), 1);
    assert_eq!(books[0].path, sent.path);

    let matched =
        folder::open_mounted_for_library(&device, &profile, folder::Storage::Main, Some(&lib))
            .unwrap();
    assert_eq!(matched.len(), 1);
    assert_eq!(matched[0].path, sent.path);
}

#[test]
fn send_mounted_with_kindle_profile_places_book_in_documents_folder() {
    let (dir, lib, id) = setup_library();
    let device = dir.path().join("Kindle");
    fs::create_dir_all(device.join("documents")).unwrap();
    let kindle = driver_by_config("KINDLE2").profile.as_ref().unwrap();
    let sent = folder::send_mounted(&device, &lib, id, kindle, folder::Storage::Main).unwrap();
    assert!(
        sent.path.starts_with("documents/"),
        "expected documents/ prefix, got {}",
        sent.path
    );
    assert!(device.join(&sent.path).is_file());
}

#[test]
fn send_mounted_with_nook_profile_sanitizes_special_chars_and_places_book() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let txt = dir.path().join("book.txt");
    let epub = dir.path().join("book.epub");
    fs::write(&txt, "Nook book body.").unwrap();
    bindery_formats::convert(&txt, &epub).unwrap();
    let id = bindery_catalogue::add(
        &lib,
        &epub,
        &bindery_catalogue::Import {
            title: "Book #1 100%".into(),
            authors: vec!["Ada Lovelace".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let device = dir.path().join("Nook");
    fs::create_dir_all(&device).unwrap();
    let nook = driver_by_config("NOOK").profile.as_ref().unwrap();
    let sent = folder::send_mounted(&device, &lib, id, nook, folder::Storage::Main).unwrap();
    assert!(
        !sent.path.contains('#'),
        "expected # sanitized: {}",
        sent.path
    );
    assert!(
        !sent.path.contains('%'),
        "expected % sanitized: {}",
        sent.path
    );
    assert!(device.join(&sent.path).is_file());
}

#[test]
fn send_mounted_with_sony_prst1_requires_sony_database() {
    let (dir, lib, id) = setup_library();
    let device = dir.path().join("Sony");
    fs::create_dir_all(&device).unwrap();
    let sony = driver_by_config("PRST1").profile.as_ref().unwrap();
    assert!(folder::send_mounted(&device, &lib, id, sony, folder::Storage::Main).is_err());
}

#[test]
fn mounted_remove_rejects_path_traversal_outside_device_root() {
    let dir = tempfile::tempdir().unwrap();
    let device = dir.path().join("Device");
    fs::create_dir_all(&device).unwrap();
    let outside = dir.path().join("important.txt");
    fs::write(&outside, "do not delete").unwrap();
    let bogus = DeviceBook {
        title: "Escape".into(),
        authors: vec!["Bad".into()],
        path: "../important.txt".into(),
        uuid: None,
        application_id: None,
        kobo: None,
        collections: vec![],
    };
    assert!(folder::remove_mounted(&device, None, folder::Storage::Main, &bogus).is_err());
    assert!(outside.is_file());
}

#[test]
fn send_to_folder_sanitizes_windows_reserved_names_and_caps_total_path_at_250() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let txt = dir.path().join("r.txt");
    fs::write(&txt, "Reserved name test.").unwrap();

    // 1. Windows/FAT32 reserved device names ("CON" author, "AUX" title) are safely suffixed.
    let id1 = bindery_catalogue::add(
        &lib,
        &txt,
        &bindery_catalogue::Import {
            title: "AUX".into(),
            authors: vec!["CON".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let device = dir.path().join("FAT32");
    fs::create_dir_all(&device).unwrap();
    let sent1 = send_to_folder(&device, &lib, id1).unwrap();
    assert!(
        !sent1
            .path
            .split('/')
            .any(|seg| seg.eq_ignore_ascii_case("CON") || seg.eq_ignore_ascii_case("AUX")),
        "reserved name leaked into path: {}",
        sent1.path
    );
    assert!(device.join(&sent1.path).is_file());

    // 2. Overlong author + title exceeding 250 chars is shortened proportionally within 250 chars.
    let id2 = bindery_catalogue::add(
        &lib,
        &txt,
        &bindery_catalogue::Import {
            title: format!("Title {}", "B".repeat(180)),
            authors: vec![format!("Author {}", "A".repeat(160))],
            ..Default::default()
        },
    )
    .unwrap();
    let sent2 = send_to_folder(&device, &lib, id2).unwrap();
    assert!(
        sent2.path.chars().count() <= 250,
        "path exceeded 250 chars ({}): {}",
        sent2.path.chars().count(),
        sent2.path
    );
    assert!(sent2.path.ends_with(".txt"), "{}", sent2.path);
    assert!(device.join(&sent2.path).is_file());
}

#[test]
fn shorten_components_preserves_kepub_double_extension() {
    let parts = vec![
        format!("Author {}", "X".repeat(120)),
        format!("Title {}.kepub.epub", "Y".repeat(150)),
    ];
    let out = folder::shorten_components_to(140, &parts, true);
    let joined = out.join("/");
    assert!(joined.chars().count() <= 140, "{joined}");
    assert!(joined.ends_with(".kepub.epub"), "{joined}");
}

#[test]
fn send_mounted_rolls_back_file_when_metadata_cache_persist_fails() {
    let (dir, lib, id) = setup_library();
    let device = dir.path().join("Reader");
    fs::create_dir_all(&device).unwrap();
    // Place a directory where `metadata.calibre` would be persisted so cache persist fails.
    let sent_first = send_to_folder(&device, &lib, id).unwrap();
    let original_bytes = b"ORIGINAL READER BYTES";
    fs::write(device.join(&sent_first.path), original_bytes).unwrap();
    fs::rename(
        device.join(".metadata.calibre"),
        device.join("metadata.calibre"),
    )
    .unwrap();
    fs::create_dir(device.join(".metadata.calibre")).unwrap();

    // Re-sending must fail cleanly AND restore original bytes on disk.
    assert!(send_to_folder(&device, &lib, id).is_err());
    assert_eq!(
        fs::read(device.join(&sent_first.path)).unwrap(),
        original_bytes
    );
}

#[test]
fn kobo_shelves_retries_transient_sqlite_lock_instead_of_failing_busy() {
    let dir = tempfile::tempdir().unwrap();
    let kobo_dir = dir.path().join(".kobo");
    fs::create_dir_all(&kobo_dir).unwrap();
    fs::write(dir.path().join("Book.epub"), b"epub").unwrap();
    let db_path = kobo_dir.join("KoboReader.sqlite");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE dbversion (version INTEGER);
         INSERT INTO dbversion VALUES (170);
         CREATE TABLE content (
             ContentID TEXT PRIMARY KEY,
             ContentType TEXT,
             Title TEXT,
             Attribution TEXT,
             BookID TEXT,
             IsDownloaded TEXT,
             ___UserID TEXT
         );
         CREATE TABLE Shelf (
             CreationDate TEXT,
             Id TEXT PRIMARY KEY,
             InternalName TEXT,
             LastModified TEXT,
             Name TEXT,
             Type TEXT,
             _IsDeleted TEXT,
             _IsVisible TEXT,
             _IsSynced TEXT,
             _SyncTime TEXT,
             LastAccessed TEXT
         );
         CREATE TABLE ShelfContent (
             ShelfName TEXT,
             ContentId TEXT,
             DateModified TEXT,
             _IsDeleted TEXT,
             _IsSynced TEXT,
             PRIMARY KEY (ShelfName, ContentId)
         );
         INSERT INTO content VALUES ('file:///mnt/onboard/Book.epub', '6', 'Side Book', 'Author', NULL, 'true', '');",
    )
    .unwrap();
    // Acquire a brief write lock in a background thread for 150ms.
    conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    let holder = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(150));
        conn.execute_batch("COMMIT").unwrap();
    });

    let profile = driver_by_config("KOBOTOUCH").profile.as_ref().unwrap();
    let changed = kobo_shelves::edit(
        dir.path(),
        profile,
        folder::Storage::Main,
        "Book.epub",
        "LockRetryShelf",
        kobo_shelves::Action::CreateAndAdd,
    )
    .unwrap();
    assert_eq!(changed, 1);
    holder.join().unwrap();
}

#[test]
fn parity_plugboard_metadata_cache_shorten_and_kobo_db_visibility() {
    // 1. Plugboards propagate into `.metadata.calibre` on folder send
    let (dir, lib, id) = setup_library();
    bindery_catalogue::plugboard::save(
        &lib,
        "any format",
        "FOLDER_DEVICE",
        &serde_json::Value::Null,
        vec![("PB: {title}".into(), "title".into())],
    )
    .unwrap();
    let device = dir.path().join("Reader");
    fs::create_dir_all(&device).unwrap();
    let sent = send_to_folder(&device, &lib, id).unwrap();
    assert!(sent.title.starts_with("PB: "), "{}", sent.title);

    // 2. shorten_components_to keeps .kepub.epub intact and never emits empty segments
    let parts = vec![
        "A".repeat(120),
        "B".repeat(120),
        format!("{}.kepub.epub", "C".repeat(120)),
    ];
    let short = folder::shorten_components_to(120, &parts, true);
    assert!(short.iter().all(|p| !p.is_empty()), "{short:?}");
    assert!(short.last().unwrap().ends_with(".kepub.epub"), "{short:?}");
    assert_eq!(folder::sanitize_windows_reserved("CON"), "CON_");

    // 3. Kobo DB version 65 with NULL ___ExpirationStatus keeps sideloaded books visible
    let kobo = dir.path().join("Kobo65");
    fs::create_dir_all(kobo.join(".kobo")).unwrap();
    fs::write(kobo.join("Side.epub"), b"epub").unwrap();
    let conn = rusqlite::Connection::open(kobo.join(".kobo/KoboReader.sqlite")).unwrap();
    conn.execute_batch(
        "CREATE TABLE dbversion (version INTEGER);
         INSERT INTO dbversion VALUES (65);
         CREATE TABLE content (
             ContentID TEXT PRIMARY KEY,
             ContentType TEXT,
             Title TEXT,
             Attribution TEXT,
             BookID TEXT,
             IsDownloaded TEXT,
             Accessibility INTEGER,
             ___UserID TEXT,
             ___ExpirationStatus INTEGER
         );
         INSERT INTO content VALUES ('file:///mnt/onboard/Side.epub', '6', 'Side Title', 'Author', NULL, 'true', -1, '', NULL);",
    )
    .unwrap();
    drop(conn);
    let profile = driver_by_config("KOBOTOUCH").profile.as_ref().unwrap();
    let books = folder::mounted_books(&kobo, profile, folder::Storage::Main).unwrap();
    assert!(
        books.iter().any(|b| b.title == "Side Title"),
        "expected sideloaded book to be visible on DB 65: {books:?}"
    );
}

#[test]
fn nook_color_path_and_unset_pubdate_not_embedded() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let txt = dir.path().join("voyage.txt");
    let epub = dir.path().join("voyage.epub");
    fs::write(&txt, "Voyage prose for NOOK device transfer.").unwrap();
    bindery_formats::convert(&txt, &epub).unwrap();
    let id = bindery_catalogue::add(
        &lib,
        &epub,
        &bindery_catalogue::Import {
            title: "Sea Voyage".into(),
            authors: vec!["Ana Garcia".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let mut nook = driver_by_config("NOOK_COLOR").profile.clone().unwrap();
    nook.apply_usb_revision(0x000e, 0x0100);
    let mut book = bindery_devices::TransferBook::from_library(&lib, id, &["epub".into()]).unwrap();
    let settings = serde_json::json!({"save_template":"News/{title}","use_subdirs":true});
    assert_eq!(
        nook.book_name(&book, &settings).unwrap(),
        "News/Sea Voyage.epub"
    );
    book.metadata["tags"] = serde_json::json!(["/x".repeat(150)]);
    assert!(nook.book_name(&book, &settings).is_err());
    let device = dir.path().join("Nook");
    fs::create_dir_all(device.join("NOOK/Books")).unwrap();

    let sent = folder::send_mounted(&device, &lib, id, &nook, folder::Storage::Main).unwrap();
    assert!(
        sent.path.starts_with("NOOK/Books/") && !sent.path.starts_with("NOOK/Books/Books/"),
        "unexpected doubled Books/ prefix: {}",
        sent.path
    );
    let meta = bindery_formats::read_metadata(&device.join(&sent.path)).unwrap();
    assert_ne!(
        meta.pubdate.as_deref(),
        Some("None"),
        "unset pubdate must not embed literal 'None'"
    );
    // NOOK_COLOR has a no-op upload_cover. Preserve a sibling JPEG.
    let jpeg = device.join(&sent.path).with_extension("jpg");
    assert!(!jpeg.exists());
    fs::write(&jpeg, b"reader photo").unwrap();
    folder::send_mounted(&device, &lib, id, &nook, folder::Storage::Main).unwrap();
    assert_eq!(fs::read(jpeg).unwrap(), b"reader photo");

    let fields = [("tags".into(), "News".into())].into();
    bindery_catalogue::edit(&lib, id, &fields, None).unwrap();
    for (product, prefix) in [
        (0x0b, "NOOK/My Files"),
        (0x0d, "NOOK/Books"),
        (0x0e, "NOOK/Books"),
    ] {
        nook.apply_usb_revision(product, 0x0100);
        let volume = tempfile::tempdir().unwrap();
        let issue =
            folder::send_mounted(volume.path(), &lib, id, &nook, folder::Storage::Main).unwrap();
        assert!(
            issue.path.starts_with(&format!("{prefix}/Magazines/")),
            "{}",
            issue.path
        );
        assert!(volume.path().join(issue.path).is_file());
    }
}

#[test]
fn reserved_names_kepub_scan_covers_truncated_mobi_and_kobo_nulls() {
    // 1. sanitize_windows_reserved appends '_' to stem before extension, trimming stem spaces
    assert_eq!(folder::sanitize_windows_reserved("CON"), "CON_");
    assert_eq!(folder::sanitize_windows_reserved("CON.epub"), "CON_.epub");
    assert_eq!(folder::sanitize_windows_reserved("AUX.1"), "AUX_.1");
    assert_eq!(folder::sanitize_windows_reserved("CON .epub"), "CON_.epub");
    assert_eq!(folder::sanitize_windows_reserved("COM9.txt"), "COM9_.txt");
    assert_eq!(
        folder::sanitize_windows_reserved("Normal.epub"),
        "Normal.epub"
    );

    // 2. shorten_components_to does not stall on .kepub.epub when base_len - delta < 2
    let parts = vec!["AuthorName".into(), "ShortTitle.kepub.epub".into()];
    let shortened = folder::shorten_components_to(22, &parts, true);
    let joined = shortened.join("/");
    assert!(
        joined.chars().count() <= 22,
        "stalled at len {}: {joined}",
        joined.chars().count()
    );
    assert!(joined.ends_with(".kepub.epub"), "{joined}");

    // 3. Kobo .kepub.epub is visible when format_map contains "kepub" without "epub"
    let dir = tempfile::tempdir().unwrap();
    let kobo_dev = dir.path().join("KoboKepubOnly");
    fs::create_dir_all(&kobo_dev).unwrap();
    fs::write(kobo_dev.join("Dune.kepub.epub"), b"kepub bytes").unwrap();
    let mut kobo_prof = driver_by_config("KOBOTOUCH").profile.clone().unwrap();
    kobo_prof.formats = vec!["kepub".into(), "pdf".into()];
    let listed = folder::mounted_books(&kobo_dev, &kobo_prof, folder::Storage::Main).unwrap();
    assert!(
        listed.iter().any(|b| b.path == "Dune.kepub.epub"),
        "expected .kepub.epub visible with kepub-only format_map: {listed:?}"
    );

    // 4. Kobo application/x-kobo-mp3z audiobook is listed and tagged Audiobook
    let kobo_audio = dir.path().join("KoboAudio");
    fs::create_dir_all(kobo_audio.join(".kobo/audiobook")).unwrap();
    fs::write(kobo_audio.join(".kobo/audiobook/ab-1"), b"mp3z").unwrap();
    let conn = rusqlite::Connection::open(kobo_audio.join(".kobo/KoboReader.sqlite")).unwrap();
    conn.execute_batch(
        "CREATE TABLE dbversion (version INTEGER);
         INSERT INTO dbversion VALUES (170);
         CREATE TABLE content (
             ContentID TEXT PRIMARY KEY,
             ContentType TEXT,
             MimeType TEXT,
             Title TEXT,
             Attribution TEXT,
             BookID TEXT,
             IsDownloaded TEXT,
             Accessibility INTEGER,
             ___UserID TEXT
         );
         INSERT INTO content VALUES ('ab-1', '6', 'application/x-kobo-mp3z', 'Audio Tale', 'Narrator', NULL, 'true', 1, 'user-1');",
    )
    .unwrap();
    drop(conn);
    let audio_books = folder::mounted_books(
        &kobo_audio,
        driver_by_config("KOBOTOUCH").profile.as_ref().unwrap(),
        folder::Storage::Main,
    )
    .unwrap();
    let ab = audio_books
        .iter()
        .find(|b| b.title == "Audio Tale")
        .expect("mp3z audiobook must be listed");
    assert_eq!(ab.path, ".kobo/audiobook/ab-1");
    assert!(ab.collections.iter().any(|c| c == "Audiobook"));

    // 5. Kobo shelves with NULL _IsDeleted / _IsSynced do not crash
    let kobo_null = dir.path().join("KoboNullShelves");
    fs::create_dir_all(kobo_null.join(".kobo")).unwrap();
    fs::write(kobo_null.join("Side.epub"), b"epub").unwrap();
    let conn = rusqlite::Connection::open(kobo_null.join(".kobo/KoboReader.sqlite")).unwrap();
    conn.execute_batch(
        "CREATE TABLE dbversion (version INTEGER);
         INSERT INTO dbversion VALUES (170);
         CREATE TABLE content (
             ContentID TEXT PRIMARY KEY,
             ContentType TEXT,
             Title TEXT,
             Attribution TEXT,
             BookID TEXT,
             IsDownloaded TEXT,
             Accessibility INTEGER
         );
         CREATE TABLE Shelf (
             CreationDate TEXT,
             Id TEXT PRIMARY KEY,
             InternalName TEXT,
             LastModified TEXT,
             Name TEXT,
             Type TEXT,
             _IsDeleted TEXT,
             _IsVisible TEXT,
             _IsSynced TEXT
         );
         CREATE TABLE ShelfContent (
             ShelfName TEXT,
             ContentId TEXT,
             DateModified TEXT,
             _IsDeleted TEXT,
             _IsSynced TEXT,
             PRIMARY KEY (ShelfName, ContentId)
         );
         INSERT INTO content VALUES ('file:///mnt/onboard/Side.epub', '6', 'Side', 'Auth', NULL, 'true', -1);
         INSERT INTO Shelf VALUES ('2025-01-01T00:00:00Z', 'NullShelf', 'NullShelf', '2025-01-01T00:00:00Z', 'NullShelf', 'UserTag', NULL, 'true', NULL);
         INSERT INTO Shelf VALUES ('2025-01-01T00:00:00Z', 'EmptyNull', 'EmptyNull', '2025-01-01T00:00:00Z', 'EmptyNull', 'UserTag', NULL, 'true', NULL);
         INSERT INTO ShelfContent VALUES ('NullShelf', 'file:///mnt/onboard/Side.epub', '2025-01-01T00:00:00Z', NULL, NULL);",
    )
    .unwrap();
    let removed = kobo_shelves::delete_empty_bookshelves(&conn, &Default::default()).unwrap();
    assert_eq!(removed, 1);
    drop(conn);
    let kobo_touch = driver_by_config("KOBOTOUCH").profile.as_ref().unwrap();
    kobo_shelves::edit(
        &kobo_null,
        kobo_touch,
        folder::Storage::Main,
        "Side.epub",
        "NullShelf",
        kobo_shelves::Action::Remove,
    )
    .unwrap();

    // 6. Truncated MOBI on KINDLE2 can still be deleted via remove_mounted
    let kindle_dev = dir.path().join("KindleTruncated");
    fs::create_dir_all(kindle_dev.join("documents")).unwrap();
    let mut bad_mobi = vec![0u8; 94];
    bad_mobi[60..68].copy_from_slice(b"BOOKMOBI");
    bad_mobi[76..78].copy_from_slice(&2u16.to_be_bytes());
    bad_mobi[78..82].copy_from_slice(&94u32.to_be_bytes());
    bad_mobi[86..90].copy_from_slice(&400u32.to_be_bytes()); // claims 306 bytes of rec0, but file ends at 94
    fs::write(kindle_dev.join("documents/corrupt.mobi"), bad_mobi).unwrap();
    let kindle_prof = driver_by_config("KINDLE2").profile.as_ref().unwrap();
    let kbooks = folder::mounted_books(&kindle_dev, kindle_prof, folder::Storage::Main).unwrap();
    let corrupt = kbooks
        .iter()
        .find(|b| b.path == "documents/corrupt.mobi")
        .expect("corrupt mobi listed")
        .clone();
    let bookmark = kindle_dev.join("documents/corrupt.mbp");
    fs::create_dir(&bookmark).unwrap();
    fs::write(bookmark.join("notes"), b"Keep this").unwrap();
    assert!(
        folder::remove_mounted(
            &kindle_dev,
            Some(kindle_prof),
            folder::Storage::Main,
            &corrupt
        )
        .is_err()
    );
    assert_eq!(fs::read(bookmark.join("notes")).unwrap(), b"Keep this");
    fs::rename(&bookmark, kindle_dev.join("documents/corrupt.sdr")).unwrap();
    let after = folder::remove_mounted(
        &kindle_dev,
        Some(kindle_prof),
        folder::Storage::Main,
        &corrupt,
    )
    .unwrap();
    assert!(after.is_empty());
    assert!(!kindle_dev.join("documents/corrupt.mobi").exists());
    assert!(!kindle_dev.join("documents/corrupt.sdr").exists());

    // 7. AZBOOKA disables the inherited ALEX thumbnail writer.
    let lib = dir.path().join("AzbookaLib");
    bindery_catalogue::create(&lib).unwrap();
    let txt = dir.path().join("az.txt");
    let epub = dir.path().join("az.epub");
    fs::write(&txt, "Azbooka body.").unwrap();
    bindery_formats::convert(&txt, &epub).unwrap();
    let az_id = bindery_catalogue::add(
        &lib,
        &epub,
        &bindery_catalogue::Import {
            title: "Azbooka Tale".into(),
            authors: vec!["Author".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let az_dev = dir.path().join("AzbookaDev");
    fs::create_dir_all(&az_dev).unwrap();
    let az_prof = driver_by_config("AZBOOKA").profile.as_ref().unwrap();
    let az_sent =
        folder::send_mounted(&az_dev, &lib, az_id, az_prof, folder::Storage::Main).unwrap();
    let az_rel = std::path::Path::new(&az_sent.path);
    let az_cover = az_dev
        .join(az_rel.parent().unwrap_or(std::path::Path::new("")))
        .join("covers")
        .join(format!(
            "{}.png",
            az_rel.file_stem().unwrap().to_str().unwrap()
        ));
    assert!(!az_cover.exists());
    fs::create_dir_all(az_cover.parent().unwrap()).unwrap();
    fs::write(&az_cover, b"personal image").unwrap();
    folder::remove_mounted(&az_dev, Some(az_prof), folder::Storage::Main, &az_sent).unwrap();
    assert_eq!(fs::read(az_cover).unwrap(), b"personal image");

    // 8. Sony PRST1 send_mounted failure rolls back BOTH book file and metadata cache
    let sony_dev = dir.path().join("SonyRollback");
    fs::create_dir_all(&sony_dev).unwrap();
    let sony_prof = driver_by_config("PRST1").profile.as_ref().unwrap();
    assert!(
        folder::send_mounted(&sony_dev, &lib, az_id, sony_prof, folder::Storage::Main).is_err()
    );
    assert!(
        !sony_dev.join(&sony_prof.cache).exists(),
        "failed Sony DB commit must roll back metadata cache"
    );

    // 9. KoboTouch plugboard selection falls back to epub when kepub plugboard is for another device
    bindery_catalogue::plugboard::save(
        &lib,
        "kepub",
        "OTHER_DEVICE",
        &serde_json::Value::Null,
        vec![("OTHER: {title}".into(), "title".into())],
    )
    .unwrap();
    bindery_catalogue::plugboard::save(
        &lib,
        "epub",
        "KOBOTOUCH",
        &serde_json::Value::Null,
        vec![("EPUB_PB: {title}".into(), "title".into())],
    )
    .unwrap();
    let kobo_pb_dev = dir.path().join("KoboPlugboard");
    fs::create_dir_all(&kobo_pb_dev).unwrap();
    let sent_kobo =
        folder::send_mounted(&kobo_pb_dev, &lib, az_id, kobo_touch, folder::Storage::Main).unwrap();
    assert!(
        sent_kobo.path.ends_with(".kepub.epub"),
        "{}",
        sent_kobo.path
    );
    assert_eq!(sent_kobo.title, "EPUB_PB: Azbooka Tale");
    let updated_count = folder::update_mounted_metadata(
        &kobo_pb_dev,
        &lib,
        kobo_touch,
        folder::Storage::Main,
        &[az_id],
    )
    .unwrap();
    assert_eq!(updated_count, 1);
    let refreshed = folder::mounted_books(&kobo_pb_dev, kobo_touch, folder::Storage::Main).unwrap();
    assert_eq!(refreshed[0].title, "EPUB_PB: Azbooka Tale");

    // 10. Folder Device plugboard exact-format FOLDER_DEVICE beats any-format FOLDER_DEVICE_FOR_CONFIG
    bindery_catalogue::plugboard::save(
        &lib,
        "any format",
        "FOLDER_DEVICE_FOR_CONFIG",
        &serde_json::Value::Null,
        vec![("ANY_CFG: {title}".into(), "title".into())],
    )
    .unwrap();
    bindery_catalogue::plugboard::save(
        &lib,
        "epub",
        "FOLDER_DEVICE",
        &serde_json::Value::Null,
        vec![("EXACT_FOLDER: {title}".into(), "title".into())],
    )
    .unwrap();
    let folder_pb_dev = dir.path().join("FolderPlugboard");
    fs::create_dir_all(&folder_pb_dev).unwrap();
    let sent_folder = folder::send_to_folder(&folder_pb_dev, &lib, az_id).unwrap();
    assert_eq!(sent_folder.title, "EXACT_FOLDER: Azbooka Tale");
}

#[test]
fn mounted_send_does_not_replace_a_different_edition_at_the_same_path() {
    let (dir, library, id) = setup_library();
    let device = dir.path().join("Reader");
    fs::create_dir(&device).unwrap();
    let original = send_to_folder(&device, &library, id).unwrap();
    // Two libraries can reuse the same numeric ID, author and title.
    let (_second, other, other_id) = setup_library();
    assert_eq!(other_id, id);
    assert_ne!(
        bindery_catalogue::metadata(&other, other_id).unwrap()["uuid"],
        original.uuid.as_deref().unwrap()
    );
    let target = device.join(&original.path);
    fs::write(&target, b"First edition").unwrap();
    let cache = device.join(".metadata.calibre");
    let before = fs::read(&cache).unwrap();
    let result = send_to_folder(&device, &other, other_id);
    assert_eq!(fs::read(&target).unwrap(), b"First edition");
    assert_eq!(fs::read(&cache).unwrap(), before);
    assert_eq!(
        result.unwrap_err().kind(),
        std::io::ErrorKind::AlreadyExists
    );
    // Re-sending the original is still an update, even if its bytes changed.
    send_to_folder(&device, &library, id).unwrap();
    assert_eq!(
        fs::read(target).unwrap(),
        b"Voyage prose for device transfer."
    );
    assert_eq!(folder_books(&device).unwrap().len(), 1);
}

#[test]
fn removing_a_book_preserves_a_directory_at_the_cache_path() {
    let (dir, library, id) = setup_library();
    let device = dir.path().join("Reader");
    fs::create_dir(&device).unwrap();
    let sent = send_to_folder(&device, &library, id).unwrap();
    let cache = device.join(".metadata.calibre");
    fs::remove_file(&cache).unwrap();
    fs::create_dir(&cache).unwrap();
    fs::write(cache.join("notes"), b"Keep this").unwrap();
    let books = folder_books(&device).unwrap();
    assert!(folder::remove_mounted(&device, None, folder::Storage::Main, &books[0]).is_err());
    assert!(device.join(sent.path).is_file());
    assert_eq!(fs::read(cache.join("notes")).unwrap(), b"Keep this");
}

#[test]
fn damaged_reader_cache_allows_browsing_but_survives_writes() {
    let (dir, library, id) = setup_library();
    let device = dir.path().join("Reader");
    fs::create_dir(&device).unwrap();
    let sent = send_to_folder(&device, &library, id).unwrap();
    let target = device.join(sent.path);
    let cache = device.join(".metadata.calibre");
    let damaged = br#"[{"title":"Existing","lpath":"existing.txt"},"#;
    fs::write(&cache, damaged).unwrap();
    fs::write(&target, b"Keep this").unwrap();
    let books = folder_books(&device).unwrap();
    assert_eq!(books.len(), 1);
    let result = send_to_folder(&device, &library, id);
    assert_eq!(fs::read(&cache).unwrap(), damaged);
    assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
    assert!(folder::remove_mounted(&device, None, folder::Storage::Main, &books[0]).is_err());
    assert_eq!(fs::read(&target).unwrap(), b"Keep this");
    assert_eq!(fs::read(cache).unwrap(), damaged);
}

#[test]
fn opening_reader_does_not_reset_unreadable_drive_identity() {
    let device = tempfile::tempdir().unwrap();
    let info = device.path().join("driveinfo.calibre");
    for damaged in [
        r#"{"device_store_uuid":"existing","#,
        r#"["unknown schema"]"#,
    ] {
        fs::write(&info, damaged).unwrap();
        folder::open_mounted(
            device.path(),
            &folder::Profile::folder(),
            folder::Storage::Main,
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&info).unwrap(), damaged);
    }
}

#[test]
fn mounted_resend_after_case_only_rename_keeps_one_record_per_file() {
    let (dir, library, id) = setup_library();
    let device = dir.path().join("Reader");
    fs::create_dir(&device).unwrap();
    let first = send_to_folder(&device, &library, id).unwrap();
    bindery_catalogue::edit(
        &library,
        id,
        &[("title".into(), "SEA VOYAGE".into())].into(),
        None,
    )
    .unwrap();
    let second = send_to_folder(&device, &library, id).unwrap();
    assert!(first.path.eq_ignore_ascii_case(&second.path));
    let records: Vec<serde_json::Value> =
        serde_json::from_slice(&fs::read(device.join(".metadata.calibre")).unwrap()).unwrap();
    let files = folder_books(&device).unwrap();
    assert_eq!(records.len(), files.len());
    assert!(files.iter().any(|book| book.title == "SEA VOYAGE"));
}

#[test]
fn mounted_resend_requires_an_identified_book_even_after_metadata_refresh() {
    let (dir, library, id) = setup_library();
    let device = dir.path().join("Reader");
    fs::create_dir(&device).unwrap();
    let sent = send_to_folder(&device, &library, id).unwrap();
    let path = device.join(&sent.path);
    fs::write(&path, b"Reader copy").unwrap();
    let cache = device.join(".metadata.calibre");
    let records: Vec<serde_json::Value> =
        serde_json::from_slice(&fs::read(&cache).unwrap()).unwrap();
    let refuse = || {
        let before = fs::read(&cache).ok();
        let error = send_to_folder(&device, &library, id).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert!(error.to_string().contains(&sent.path));
        assert_eq!(fs::read(&path).unwrap(), b"Reader copy");
        assert_eq!(fs::read(&cache).ok(), before);
    };
    fs::remove_file(&cache).unwrap();
    refuse();
    for uuid in [
        None,
        Some(serde_json::Value::Null),
        Some(serde_json::json!("  ")),
    ] {
        let mut row = records[0].clone();
        row.as_object_mut().unwrap().remove("uuid");
        if let Some(value) = uuid {
            row["uuid"] = value;
        }
        fs::write(&cache, serde_json::to_vec(&[row]).unwrap()).unwrap();
        refuse();
        assert_eq!(
            folder::update_mounted_metadata(
                &device,
                &library,
                &folder::Profile::folder(),
                folder::Storage::Main,
                &[id]
            )
            .unwrap(),
            1
        );
        refuse();
    }
}

#[test]
fn mounted_open_reconciles_external_files_without_trusting_replaced_ids() {
    let dev = tempfile::tempdir().unwrap();
    let profile = folder::Profile::folder();
    let cache = dev.path().join(profile.mounted_cache());
    let file = dev.path().join("reader.epub");
    let open = || folder::open_mounted(dev.path(), &profile, folder::Storage::Main).unwrap();
    let rows =
        || serde_json::from_slice::<Vec<serde_json::Value>>(&fs::read(&cache).unwrap()).unwrap();
    fs::write(
        &file,
        include_bytes!("../../formats/tests/fixtures/harbour.epub"),
    )
    .unwrap();
    assert_eq!(folder::folder_books(dev.path()).unwrap().len(), 1);
    assert!(!cache.exists());
    assert_eq!(open().len(), 1);
    let mut records = rows();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["title"], "Harbour Ledger");
    assert_eq!(records[0]["mime"], "application/epub+zip");
    assert_eq!(records[0]["size"], file.metadata().unwrap().len());
    records[0]["title"] = "Stale".into();
    records[0]["uuid"] = "old-library-id".into();
    records[0]["application_id"] = 42.into();
    records[0]["size"] = 1.into();
    records[0]["reader_setting"] = true.into();
    records.push(serde_json::json!({"lpath":"removed.epub","title":"Gone"}));
    fs::write(&cache, serde_json::to_vec(&records).unwrap()).unwrap();
    assert_eq!(open()[0].title, "Harbour Ledger");
    let refreshed = rows();
    assert_eq!(refreshed.len(), 1);
    assert!(refreshed[0]["uuid"].is_null());
    assert!(refreshed[0]["application_id"].is_null());
    assert_eq!(refreshed[0]["reader_setting"], true);
    fs::remove_file(&file).unwrap();
    assert!(open().is_empty());
    assert!(rows().is_empty());
    fs::write(&cache, b"[broken").unwrap();
    fs::write(&file, b"new").unwrap();
    assert_eq!(open().len(), 1);
    assert_eq!(fs::read(&cache).unwrap(), b"[broken");
}

#[test]
fn kindle_removal_keeps_shared_sidecars_until_the_last_format_is_removed() {
    let reader = tempfile::tempdir().unwrap();
    let root = reader.path();
    let docs = root.join("documents");
    fs::create_dir_all(docs.join("Book.sdr")).unwrap();
    for file in [
        "Book.mobi",
        "Book.azw3",
        "Book.mobi.apnx",
        "Book.sdr/notes",
        "Book.apnx",
    ] {
        fs::write(docs.join(file), b"saved data").unwrap();
    }
    let profile = driver_by_config("KINDLE2").profile.as_ref().unwrap();
    let slot = folder::Storage::Main;
    let books = folder::mounted_books(root, profile, slot).unwrap();
    let mobi = books
        .iter()
        .find(|b| b.path == "documents/Book.mobi")
        .unwrap();
    let remaining = folder::remove_mounted(root, Some(profile), slot, mobi).unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].path, "documents/Book.azw3");
    assert!(!docs.join("Book.mobi.apnx").exists());
    for file in ["Book.sdr/notes", "Book.apnx"] {
        assert_eq!(fs::read(docs.join(file)).unwrap(), b"saved data");
    }
    folder::remove_mounted(root, Some(profile), slot, &remaining[0]).unwrap();
    assert!(!docs.join("Book.sdr").exists());
    assert!(!docs.join("Book.apnx").exists());
}

#[cfg(unix)]
#[test]
fn mounted_listing_never_aliases_an_unrepresentable_path_to_another_book() {
    let reader = tempfile::tempdir().unwrap();
    let root = reader.path();
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::ffi::OsStrExt;
        fs::write(
            root.join(std::ffi::OsStr::from_bytes(b"unreadable-\xff.txt")),
            b"one",
        )
        .unwrap();
    }
    fs::write(root.join(r"nested\book.txt"), b"two").unwrap();
    fs::write(root.join("normal.txt"), b"three").unwrap();
    let books = folder_books(root).unwrap();
    assert_eq!(books.len(), 1);
    assert_eq!(books[0].path, "normal.txt");
}

#[cfg(unix)]
#[test]
fn configured_scan_dirs_obey_the_same_rules_as_nested_directories() {
    let reader = tempfile::tempdir().unwrap();
    let root = reader.path();
    fs::create_dir(root.join("private")).unwrap();
    fs::write(root.join("private/notes.txt"), b"private").unwrap();
    std::os::unix::fs::symlink("private", root.join("alias")).unwrap();
    let mut profile = driver_by_config("KINDLE2").profile.clone().unwrap();
    profile.scan_main = vec!["alias".into(), "private/../private".into()];
    let books = folder::mounted_books(root, &profile, folder::Storage::Main).unwrap();
    assert!(books.is_empty(), "{books:?}");
}

#[test]
fn kindle_companions_can_match_another_books_full_filename() {
    let reader = tempfile::tempdir().unwrap();
    let root = reader.path();
    let docs = root.join("documents");
    fs::create_dir_all(docs.join("Book.mobi.sdr")).unwrap();
    for name in [
        "Book.mobi",
        "Book.mobi.azw3",
        "Book.mobi.sdr/notes",
        "Book.mobi.apnx",
    ] {
        fs::write(docs.join(name), b"saved data").unwrap();
    }
    let profile = driver_by_config("KINDLE2").profile.as_ref().unwrap();
    let slot = folder::Storage::Main;
    for name in ["Book.mobi", "Book.mobi.azw3"] {
        let books = folder::mounted_books(root, profile, slot).unwrap();
        let selected = books
            .iter()
            .find(|book| book.path == format!("documents/{name}"))
            .unwrap();
        folder::remove_mounted(root, Some(profile), slot, selected).unwrap();
        assert!(docs.join("Book.mobi.sdr/notes").is_file());
        assert!(docs.join("Book.mobi.apnx").is_file());
        fs::write(docs.join(name), b"saved data").unwrap();
    }
}
