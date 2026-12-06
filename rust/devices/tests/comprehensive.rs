use bindery_devices::{
    DRIVERS, DeviceBook, EXTENSIONS, drivers, folder, folder_books, kobo_catalogue, kobo_covers,
    kobo_send, kobo_shelves, preferred_format, scanner, send_to_folder, xteink,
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

    let mut nook = driver_by_config("NOOK_COLOR").profile.clone().unwrap();
    nook.apply_usb_revision(0x000e, 0x0100);
    assert_eq!(nook.main, vec!["NOOK/Books"]);
    nook.apply_usb_revision(0x000b, 0x0100);
    assert_eq!(nook.main, vec!["NOOK/My Files"]);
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

    // Metadata cache persists on the device volume.
    assert!(device.join(".metadata.calibre").is_file());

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
fn scanner_parses_linux_sysfs_usb_tree_and_skips_hubs() {
    let dir = tempfile::tempdir().unwrap();
    let dev = dir.path().join("1-2");
    fs::create_dir_all(&dev).unwrap();
    fs::write(dev.join("bDeviceClass"), "00\n").unwrap();
    fs::write(dev.join("idVendor"), "2237\n").unwrap();
    fs::write(dev.join("idProduct"), "4236\n").unwrap();
    fs::write(dev.join("bcdDevice"), "0100\n").unwrap();
    fs::write(dev.join("manufacturer"), "Kobo\n").unwrap();
    fs::write(dev.join("product"), "eReader\n").unwrap();
    fs::write(dev.join("serial"), "N123456\n").unwrap();
    fs::write(dev.join("busnum"), "2\n").unwrap();
    fs::write(dev.join("devnum"), "7\n").unwrap();

    // USB hub (bDeviceClass 09) and non-device entry without bDeviceClass are skipped.
    let hub = dir.path().join("usb1");
    fs::create_dir_all(&hub).unwrap();
    fs::write(hub.join("bDeviceClass"), "09\n").unwrap();
    fs::write(hub.join("idVendor"), "1d6b\n").unwrap();
    fs::write(hub.join("idProduct"), "0002\n").unwrap();
    fs::write(hub.join("bcdDevice"), "0515\n").unwrap();

    let found = scanner::scan(dir.path()).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].vendor_id, 0x2237);
    assert_eq!(found[0].product_id, 0x4236);
    assert_eq!(found[0].bcd, 0x0100);
    assert_eq!(found[0].serial, "N123456");
    assert_eq!(found[0].busnum, 2);
    assert_eq!(found[0].devnum, 7);
}

#[test]
fn scanner_errors_for_missing_directory() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("does-not-exist");
    assert!(scanner::scan(&missing).is_err());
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
    // Place a directory where `.metadata.calibre` would be persisted so cache persist fails.
    let sent_first = send_to_folder(&device, &lib, id).unwrap();
    let original_bytes = b"ORIGINAL READER BYTES";
    fs::write(device.join(&sent_first.path), original_bytes).unwrap();
    fs::remove_file(device.join(".metadata.calibre")).unwrap();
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
