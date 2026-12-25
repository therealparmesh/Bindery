use bindery_devices::{
    DRIVERS, TransferBook, folder, folder_books, send_to_folder,
    wireless::{self, Event, LibraryIdentity, Options, Wireless},
    xteink,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::Path,
    process::Command,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

fn add_txt_book(
    lib: &Path,
    dir: &Path,
    filename: &str,
    content: &str,
    fields: BTreeMap<String, String>,
) -> i64 {
    let src = dir.join(filename);
    fs::write(&src, content).unwrap();
    let id = bindery_catalogue::add(lib, &src, &bindery_catalogue::Import::default()).unwrap();
    if !fields.is_empty() {
        bindery_catalogue::edit(lib, id, &fields, None).unwrap();
    }
    id
}

#[test]
fn driveinfo_and_metadata_calibre_schema_and_device_book_ids() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    let dev = dir.path().join("Device");
    bindery_catalogue::create(&lib).unwrap();
    fs::create_dir_all(&dev).unwrap();

    let mut fields = BTreeMap::new();
    fields.insert("title".into(), "The Great Novel".into());
    fields.insert("authors".into(), "Ada & Grace".into());
    fields.insert("rating".into(), "4".into());
    fields.insert("pubdate".into(), String::new());
    let id = add_txt_book(&lib, dir.path(), "novel.txt", "Hello world", fields);

    let sent = send_to_folder(&dev, &lib, id).unwrap();
    assert!(sent.uuid.as_deref().is_some_and(|u| !u.is_empty()));
    assert_eq!(sent.application_id, Some(id));

    // Check driveinfo.calibre for FOLDER_DEVICE (runtime driver)
    let driveinfo: Value =
        serde_json::from_slice(&fs::read(dev.join(".driveinfo.calibre")).unwrap()).unwrap();
    let store_uuid = driveinfo["device_store_uuid"].as_str().unwrap().to_owned();
    assert!(!store_uuid.is_empty());
    assert_eq!(driveinfo["device_name"], "Folder Device");
    assert_eq!(driveinfo["location_code"], "main");
    assert_eq!(
        driveinfo["last_library_uuid"],
        folder::library_uuid(&lib).unwrap()
    );
    assert_eq!(driveinfo["calibre_version"], "9.20.0");
    assert!(driveinfo["date_last_connected"].as_str().is_some());
    let full = dev
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    assert_eq!(
        driveinfo["prefix"],
        format!("{}/", full.trim_start_matches("//?/"))
    );
    let mut custom = driveinfo.clone();
    custom["device_name"] = json!("Ada's Reader");
    custom["prefix"] = json!("/previous/mount/");
    fs::write(dev.join(".driveinfo.calibre"), custom.to_string()).unwrap();
    assert!(!dev.join(".bindery-device.lock").exists());

    // Reopening preserves device_store_uuid
    let listed = folder::open_mounted_for_library(
        &dev,
        &folder::Profile::folder(),
        folder::Storage::Main,
        Some(&lib),
    )
    .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].uuid, sent.uuid);
    assert_eq!(listed[0].application_id, Some(id));
    let driveinfo2: Value =
        serde_json::from_slice(&fs::read(dev.join(".driveinfo.calibre")).unwrap()).unwrap();
    assert_eq!(driveinfo2["device_store_uuid"], store_uuid);
    assert_eq!(driveinfo2["device_name"], "Ada's Reader");
    assert_eq!(driveinfo2["prefix"], driveinfo["prefix"]);

    folder::open_mounted(&dev, &folder::Profile::folder(), folder::Storage::Main).unwrap();
    let detached: Value =
        serde_json::from_slice(&fs::read(dev.join(".driveinfo.calibre")).unwrap()).unwrap();
    assert_eq!(detached["device_store_uuid"], store_uuid);
    assert_eq!(detached.get("last_library_uuid"), Some(&Value::Null));

    // Check metadata.calibre schema
    let cache: Vec<Value> =
        serde_json::from_slice(&fs::read(dev.join(".metadata.calibre")).unwrap()).unwrap();
    assert_eq!(cache.len(), 1);
    let rec = &cache[0];
    assert_eq!(rec["pubdate"], "None");
    assert_eq!(rec["rating"], json!(8.0));
    assert!(rec["rating"].as_f64().is_some());
    assert!(rec["author_sort_map"].is_object());
    assert!(rec.get("book_producer").is_some_and(Value::is_null));
    assert!(rec.get("publication_type").is_some_and(Value::is_null));
    assert!(rec.get("rights").is_some_and(Value::is_null));
    assert!(rec.get("pages").is_some_and(Value::is_null));
}

#[test]
fn title_sort_and_authors_ampersand_and_send_prefs_and_update_metadata() {
    let child = "BINDERY_TRANSFER_TEMPLATE_PREFS_CHILD";
    if std::env::var_os(child).is_none() {
        let cfg = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "title_sort_and_authors_ampersand_and_send_prefs_and_update_metadata",
                "--nocapture",
            ])
            .env(child, "1")
            .env("BINDERY_CONFIG_DIRECTORY", cfg.path())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let cfg = std::path::PathBuf::from(std::env::var_os("BINDERY_CONFIG_DIRECTORY").unwrap());
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    let dev = dir.path().join("Device");
    bindery_catalogue::create(&lib).unwrap();
    fs::create_dir_all(&dev).unwrap();

    // Configure save_to_disk.py.json send_template & send_timefmt
    fs::write(
        cfg.join("save_to_disk.py.json"),
        serde_json::to_vec(&json!({
            "send_template": "{authors}/{title} - {pubdate}",
            "send_timefmt": "%Y-%m"
        }))
        .unwrap(),
    )
    .unwrap();

    let mut fields = BTreeMap::new();
    fields.insert("title".into(), "The Odyssey".into());
    fields.insert("authors".into(), "Smith && Co".into());
    fields.insert("pubdate".into(), "2024-05-15T12:00:00+00:00".into());
    let id = add_txt_book(&lib, dir.path(), "odyssey.txt", "Sing, O Muse", fields);

    let profile = folder::Profile::folder();
    let book = TransferBook::from_library(&lib, id, &["txt".into()]).unwrap();

    // Default tweak is library_order => title_sort ("Odyssey, The") and escaped "Smith && Co"
    let rendered = profile.book_name(&book, &Value::Null).unwrap();
    assert_eq!(rendered, "Smith && Co/Odyssey, The - 2024-05.txt");

    // Switching tweak to strictly_alphabetic uses raw title ("The Odyssey")
    fs::write(
        cfg.join("tweaks.py"),
        "save_template_title_series_sorting = 'strictly_alphabetic'\n",
    )
    .unwrap();
    let rendered_alpha = profile.book_name(&book, &Value::Null).unwrap();
    assert_eq!(rendered_alpha, "Smith && Co/The Odyssey - 2024-05.txt");

    // Send book, then edit metadata in library, then run update_mounted_metadata
    let sent = send_to_folder(&dev, &lib, id).unwrap();
    let mut updated_fields = BTreeMap::new();
    updated_fields.insert("title".into(), "The Odyssey Revised".into());
    updated_fields.insert("publisher".into(), "Bindery Press".into());
    bindery_catalogue::edit(&lib, id, &updated_fields, None).unwrap();

    let count = folder::update_mounted_metadata(&dev, &lib, &profile, &[id]).unwrap();
    assert_eq!(count, 1);

    let books = folder_books(&dev).unwrap();
    assert_eq!(books.len(), 1);
    assert_eq!(books[0].title, "The Odyssey Revised");
    assert_eq!(books[0].path, sent.path);
    let cache: Vec<Value> =
        serde_json::from_slice(&fs::read(dev.join(".metadata.calibre")).unwrap()).unwrap();
    assert_eq!(cache[0]["publisher"], "Bindery Press");
    assert_eq!(cache[0]["lpath"], sent.path);
}

#[test]
fn remove_mounted_prunes_author_subdir_but_preserves_storage_root_folder() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    let dev = dir.path().join("Kindle");
    bindery_catalogue::create(&lib).unwrap();
    fs::create_dir_all(dev.join("documents")).unwrap();

    let mut fields = BTreeMap::new();
    fields.insert("title".into(), "Pruning Test".into());
    fields.insert("authors".into(), "Author One".into());
    let id = add_txt_book(&lib, dir.path(), "prune.txt", "Body", fields);

    let kindle = DRIVERS
        .iter()
        .find(|d| d.profile.as_ref().is_some_and(|p| p.config == "KINDLE2"))
        .unwrap()
        .profile
        .clone()
        .unwrap();

    let sent = folder::send_mounted(&dev, &lib, id, &kindle, folder::Storage::Main).unwrap();
    assert!(sent.path.starts_with("documents/"));
    assert!(dev.join("driveinfo.calibre").is_file());

    let remaining =
        folder::remove_mounted(&dev, Some(&kindle), folder::Storage::Main, &sent).unwrap();
    assert!(remaining.is_empty());
    // Author subdir inside documents/ is pruned, but documents/ itself MUST remain!
    assert!(dev.join("documents").is_dir());
    assert_eq!(fs::read_dir(dev.join("documents")).unwrap().count(), 0);
}

fn read_wireless_frame(reader: &mut BufReader<TcpStream>) -> (u8, Value) {
    let mut prefix = Vec::new();
    loop {
        let buf = reader.fill_buf().unwrap();
        assert!(!buf.is_empty(), "unexpected EOF reading wireless frame");
        let b = buf[0];
        if b == b'[' {
            break;
        }
        prefix.push(b);
        reader.consume(1);
    }
    let len: usize = std::str::from_utf8(&prefix).unwrap().parse().unwrap();
    let mut frame = vec![0u8; len];
    reader.read_exact(&mut frame).unwrap();
    serde_json::from_slice(&frame).unwrap()
}

fn write_wireless_frame(stream: &mut TcpStream, code: u8, body: Value) {
    let bytes = serde_json::to_vec(&(code, body)).unwrap();
    write!(stream, "{}", bytes.len()).unwrap();
    stream.write_all(&bytes).unwrap();
    stream.flush().unwrap();
}

#[test]
fn wireless_stops_accepting_handshakes_after_five_failures() {
    let server = Wireless::start(
        Options {
            bind: Ipv4Addr::LOCALHOST,
            port: 0,
            password: "test password".into(),
            library: LibraryIdentity::default(),
        },
        Arc::new(|| {}),
    )
    .unwrap();
    let connect = || {
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        BufReader::new(stream)
    };
    for attempt in 0..5 {
        let mut client = connect();
        assert_eq!(read_wireless_frame(&mut client).0, 9);
        let mut reply = json!({
            "versionOK":attempt < 2, "canStreamBooks":true, "canStreamMetadata":true,
            "canReceiveBookBinary":true, "canDeleteMultipleBooks":true,
            "maxBookContentPacketLen":4096, "acceptedExtensions":["epub"]
        });
        if attempt == 1 {
            reply["passwordHash"] = json!("wrong");
        }
        write_wireless_frame(client.get_mut(), 0, reply);
        if attempt == 1 {
            let (op, error) = read_wireless_frame(&mut client);
            assert_eq!(op, 17);
            assert_eq!(error["messageKind"], 1);
            write_wireless_frame(client.get_mut(), 0, json!({}));
        }
        assert!(matches!(
            server.events.recv_timeout(Duration::from_secs(20)),
            Ok(Event::Disconnected(_))
        ));
    }
    let mut client = connect();
    assert!(
        matches!(server.events.recv_timeout(Duration::from_secs(20)),
        Ok(Event::Disconnected(message)) if message.contains("Too many connection attempts"))
    );
    assert_eq!(client.read(&mut [0]).unwrap(), 0);
}

#[test]
fn wireless_protocol_parity_prefs_new_book_batch_collections_and_eject() {
    let child = "BINDERY_TRANSFER_WIRELESS_CHILD";
    if std::env::var_os(child).is_none() {
        let cfg = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "wireless_protocol_parity_prefs_new_book_batch_collections_and_eject",
                "--nocapture",
            ])
            .env(child, "1")
            .env("BINDERY_CONFIG_DIRECTORY", cfg.path())
            .env("CALIBRE_CACHE_DIRECTORY", cache.path())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let cfg = std::path::PathBuf::from(std::env::var_os("BINDERY_CONFIG_DIRECTORY").unwrap());
    fs::write(cfg.join(wireless::preferences::FILE), "[]").unwrap();
    assert!(wireless::preferences::set_autostart(true).is_err());
    fs::write(
        cfg.join("tweaks.json"),
        br#"{"gui_pubdate_display_format":"yyyy","gui_timestamp_display_format":"yyyy-MM-dd"}"#,
    )
    .unwrap();
    // Configure SMART_DEVICE_APP preferences:
    // [8] OPT_COLLECTIONS = "tags"
    // [13] OPT_COMPRESSION_QUALITY = "82"
    // [14] OPT_USE_METADATA_CACHE = false
    // [16] OPT_EXTRA_EXTENSIONS = "cbx, .foo"
    // [17] OPT_IGNORE_FREE_SPACE = true
    fs::write(
        cfg.join(wireless::preferences::FILE),
        serde_json::to_vec(&json!({
            "extra_customization": [
                false, "", "", "", false, "9090", false, "",
                "tags, abt:All by title, aba:By Author, abs:title",
                "", false, "", true, "82", false, "",
                "cbx, .foo",
                true
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();

    let mut f1 = BTreeMap::new();
    f1.insert("title".into(), "Batch Book One".into());
    f1.insert("authors".into(), "Alice".into());
    f1.insert("tags".into(), "SciFi".into());
    let id1 = add_txt_book(&lib, dir.path(), "b1.txt", "content one", f1);

    let mut f2 = BTreeMap::new();
    f2.insert("title".into(), "Batch Book Two".into());
    f2.insert("authors".into(), "Bob".into());
    f2.insert("tags".into(), "SciFi, Classics".into());
    let id2 = add_txt_book(&lib, dir.path(), "b2.txt", "content two", f2);

    let server = Wireless::start(
        Options {
            bind: Ipv4Addr::LOCALHOST,
            port: 0,
            password: "réader".into(),
            library: LibraryIdentity {
                name: "TestLib".into(),
                uuid: folder::library_uuid(&lib).unwrap(),
                root: Some(lib.clone()),
                custom_fields: Default::default(),
            },
        },
        Arc::new(|| {}),
    )
    .unwrap();
    let port = server.port;

    let observed_opcodes: Arc<Mutex<Vec<(u8, Value)>>> = Arc::new(Mutex::new(Vec::new()));
    let observed_client = observed_opcodes.clone();

    let client_thread = thread::spawn(move || {
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut reader = BufReader::new(stream);
        loop {
            let (code, body) = read_wireless_frame(&mut reader);
            observed_client.lock().unwrap().push((code, body.clone()));
            match code {
                9 => {
                    // GET_INITIALIZATION_INFO
                    use sha1::{Digest, Sha1};
                    let challenge = body["passwordChallenge"].as_str().unwrap();
                    chrono::DateTime::parse_from_rfc3339(challenge).unwrap();
                    let hash = format!("{:x}", Sha1::digest(format!("réader{challenge}")));
                    assert_eq!(body["calibre_version"], json!([9, 20, 0]));
                    assert_eq!(body["pubdateFormat"], "yyyy");
                    assert_eq!(body["timestampFormat"], "yyyy-MM-dd");
                    assert_eq!(body["lastModifiedFormat"], "dd MMM yyyy");
                    let valid = body["validExtensions"].as_array().unwrap();
                    assert!(valid.iter().any(|v| v == "cbx"));
                    assert!(valid.iter().any(|v| v == "foo"));
                    write_wireless_frame(
                        reader.get_mut(),
                        0,
                        json!({
                            "versionOK": true,
                            "passwordHash": hash,
                            "canStreamBooks": true,
                            "canStreamMetadata": true,
                            "canReceiveBookBinary": true,
                            "canDeleteMultipleBooks": true,
                            "maxBookContentPacketLen": 65536,
                            "deviceName": "Mock X4 Pro",
                            "acceptedExtensions": ["txt", "epub"],
                            "canUseCachedMetadata": true,
                            "canSendOkToSendbook": true,
                            "canAcceptLibraryInfo": false
                        }),
                    );
                }
                3 => {
                    // GET_DEVICE_INFORMATION
                    write_wireless_frame(reader.get_mut(), 0, json!({"device_info": {}}));
                }
                1 => {
                    // SET_CALIBRE_DEVICE_INFO
                    write_wireless_frame(reader.get_mut(), 0, json!({}));
                }
                6 => {
                    // GET_BOOK_COUNT: OPT_USE_METADATA_CACHE=false => willUseCachedMetadata=false
                    assert_eq!(body["willUseCachedMetadata"], false);
                    write_wireless_frame(reader.get_mut(), 0, json!({"count": 2}));
                    // Book 1: sideloaded _new_book_ whose fetch succeeds
                    write_wireless_frame(
                        reader.get_mut(),
                        0,
                        json!({
                            "lpath": "sideloaded.txt",
                            "title": "Raw Filename",
                            "authors": ["Unknown"],
                            "_new_book_": true
                        }),
                    );
                    // Book 2: sideloaded _new_book_ whose fetch fails gracefully
                    write_wireless_frame(
                        reader.get_mut(),
                        0,
                        json!({
                            "lpath": "missing_on_reader.txt",
                            "title": "Kept Despite Fetch Error",
                            "device_collections":["Favorites"], "tags":["Unrelated"],
                            "authors": ["Unknown"],
                            "_new_book_": true
                        }),
                    );
                }
                4 => write_wireless_frame(
                    reader.get_mut(),
                    0,
                    json!({"total_space_on_device":8589934592u64}),
                ),
                5 => write_wireless_frame(
                    reader.get_mut(),
                    0,
                    json!({"free_space_on_device":2147483648u64}),
                ),
                14 => {
                    // GET_BOOK_FILE_SEGMENT
                    if body["lpath"] == "sideloaded.txt" {
                        let data = b"Hello sideloaded text";
                        write_wireless_frame(
                            reader.get_mut(),
                            0,
                            json!({"fileLength": data.len()}),
                        );
                        reader.get_mut().write_all(data).unwrap();
                        reader.get_mut().flush().unwrap();
                    } else {
                        write_wireless_frame(
                            reader.get_mut(),
                            1,
                            json!({"message": "File missing"}),
                        );
                    }
                }
                8 => {
                    // SEND_BOOK flags recorded from SMART_DEVICE_APP._put_file.
                    for key in [
                        "willStreamBooks",
                        "willStreamBinary",
                        "wantsSendOkToSendbook",
                        "canSupportLpathChanges",
                    ] {
                        assert_eq!(body[key], true, "{key}");
                    }
                    assert_eq!(body["length"], body["metadata"]["size"]);
                    assert_eq!(body["metadata"]["thumbnail"][1], 160);
                    let len = body["length"].as_u64().unwrap() as usize;
                    // The reader normalizes the path on the single-book resend.
                    let ack = if body["totalBooks"] == 1 {
                        json!({"lpath": body["lpath"].as_str().unwrap().to_ascii_uppercase()})
                    } else {
                        json!({})
                    };
                    write_wireless_frame(reader.get_mut(), 0, ack);
                    let mut payload = vec![0u8; len];
                    reader.read_exact(&mut payload).unwrap();
                }
                7 | 16 => {
                    // SEND_BOOKLISTS / SEND_BOOK_METADATA: no immediate reply (client waits for NOOP 12)
                }
                13 => {
                    // DELETE_BOOK: replies OK twice (ack + completion)
                    write_wireless_frame(reader.get_mut(), 0, json!({}));
                    write_wireless_frame(reader.get_mut(), 0, json!({}));
                }
                12 => {
                    // NOOP
                    if body["ejecting"] == true {
                        break;
                    }
                    write_wireless_frame(reader.get_mut(), 0, json!({}));
                }
                other => panic!("unexpected opcode {other}: {body}"),
            }
        }
    });

    // Wait for Connected event
    let connected = server
        .events
        .recv_timeout(Duration::from_secs(20))
        .expect("connected event");
    match connected {
        Event::Connected { name, books, .. } => {
            assert_eq!(name, "Mock X4 Pro");
            assert_eq!(books.len(), 2);
            assert!(books.iter().any(|b| b.path == "sideloaded.txt"));
            assert!(books.iter().any(|b| b.path == "missing_on_reader.txt"));
        }
        other => panic!("expected Connected, got {other:?}"),
    }

    assert_eq!(
        server.connection.storage().unwrap(),
        (8589934592, 2147483648)
    );
    // Batch upload 2 books
    let b1 = TransferBook::from_wireless_library(&lib, id1, &["txt".into()]).unwrap();
    let b2 = TransferBook::from_wireless_library(&lib, id2, &["txt".into()]).unwrap();
    let mut conflict = b1.clone();
    conflict.metadata["uuid"] = json!("different-edition");
    let mut unknown = b1.clone();
    unknown.metadata["uuid"] = Value::Null;
    let skipped = server
        .connection
        .send_batch(vec![b1.clone(), conflict.clone(), b2])
        .unwrap_err();
    assert_eq!(skipped.kind(), std::io::ErrorKind::AlreadyExists);
    assert!(skipped.to_string().contains("Skipped"));
    for book in [conflict, unknown] {
        let err = server.connection.send(book).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
    }
    let after_batch = server
        .events
        .recv_timeout(Duration::from_secs(20))
        .expect("books event after batch");
    let uploaded_path = match after_batch {
        Event::Books(books) => {
            assert_eq!(books.len(), 4);
            let first = books
                .iter()
                .find(|b| b.title == "Batch Book One")
                .expect("uploaded book 1");
            assert_eq!(first.application_id, Some(id1));
            assert!(first.uuid.is_some());
            // Default SMART_DEVICE_APP SAVE_TEMPLATE is "{title} - {authors} ({id})"
            assert!(
                first.path.contains(&format!("({id1})")),
                "expected default SAVE_TEMPLATE with id, got {}",
                first.path
            );
            first.path.clone()
        }
        other => panic!("expected Books, got {other:?}"),
    };

    // A later batch must retain the other book's derived collections.
    server.connection.send(b1).unwrap();
    let renamed = uploaded_path.to_ascii_uppercase();
    let Event::Books(books) = server.events.recv_timeout(Duration::from_secs(20)).unwrap() else {
        panic!("missing inventory after resend");
    };
    assert_eq!(books.len(), 4);
    assert!(books.iter().any(|book| book.path == renamed));
    assert!(!books.iter().any(|book| book.path == uploaded_path));

    // Delete 1 book (updates cache in-memory without GET_BOOK_COUNT)
    server.connection.delete(renamed.clone()).unwrap();
    let stale = server.connection.delete(renamed.clone()).unwrap_err();
    assert_eq!(stale.kind(), std::io::ErrorKind::NotFound);
    let after_delete = server
        .events
        .recv_timeout(Duration::from_secs(20))
        .expect("books event after delete");
    match after_delete {
        Event::Books(books) => assert_eq!(books.len(), 3),
        other => panic!("expected Books, got {other:?}"),
    }

    // A local save error before requesting bytes must leave the connection usable.
    let missing = dir.path().join("missing").join("book.txt");
    let err = server
        .connection
        .download("sideloaded.txt".into(), missing)
        .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    // A complete rejection must preserve the previous file and allow another transfer.
    let saved = dir.path().join("saved.txt");
    fs::write(&saved, "previous").unwrap();
    let err = server
        .connection
        .download("missing_on_reader.txt".into(), saved.clone())
        .unwrap_err();
    assert_eq!(err.to_string(), "File missing");
    assert_eq!(fs::read(&saved).unwrap(), b"previous");
    server
        .connection
        .download("sideloaded.txt".into(), saved.clone())
        .unwrap();
    assert_eq!(fs::read(&saved).unwrap(), b"Hello sideloaded text");

    // Eject sends NOOP {"ejecting": true}
    server.connection.eject().unwrap();
    client_thread.join().unwrap();

    // Reconnect without read columns or format updates. Calibre still sends
    // changed library metadata, preserving the reader's path and file size.
    let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(stream);
    let (op, init) = read_wireless_frame(&mut reader);
    assert_eq!(op, 9);
    use sha1::{Digest, Sha1};
    let challenge = init["passwordChallenge"].as_str().unwrap();
    let hash = format!("{:x}", Sha1::digest(format!("réader{challenge}")));
    write_wireless_frame(
        reader.get_mut(),
        0,
        json!({
            "versionOK":true, "passwordHash":hash, "canStreamBooks":true,
            "canStreamMetadata":true, "canReceiveBookBinary":true, "canDeleteMultipleBooks":true,
            "maxBookContentPacketLen":4096, "deviceName":"Tablet", "acceptedExtensions":["txt"],
            "appName":"CalibreCompanion", "ccVersionNumber":127, "coverWidth":90, "coverHeight":150
        }),
    );
    assert_eq!(
        read_wireless_frame(&mut reader),
        (17, json!({"messageKind":2,"lastestKnownAppVersion":128}))
    );
    write_wireless_frame(reader.get_mut(), 0, json!({}));
    assert_eq!(read_wireless_frame(&mut reader).0, 3);
    write_wireless_frame(reader.get_mut(), 0, json!({"device_info":{}}));
    let (op, drive) = read_wireless_frame(&mut reader);
    assert_eq!(op, 1);
    assert_eq!(drive["device_name"], "Wireless device: Tablet");
    write_wireless_frame(reader.get_mut(), 0, json!({}));
    assert_eq!(read_wireless_frame(&mut reader).0, 6);
    let local = TransferBook::from_wireless_library(&lib, id1, &["txt".into()]).unwrap();
    image::RgbImage::new(300, 300)
        .save(local.file.with_file_name("cover.jpg"))
        .unwrap();
    write_wireless_frame(reader.get_mut(), 0, json!({"count":2}));
    for (path, uuid) in [
        ("renamed.txt", local.metadata["uuid"].clone()),
        ("other.txt", json!("unknown")),
    ] {
        write_wireless_frame(
            reader.get_mut(),
            0,
            json!({
                "title":"Old title", "authors":["Alice"], "uuid":uuid, "application_id":id1,
                "lpath":path, "size":123, "last_modified":"2000-01-01T00:00:00Z"
            }),
        );
    }
    let (op, list) = read_wireless_frame(&mut reader);
    assert_eq!(op, 7);
    assert_eq!(list["count"], 1);
    assert_eq!(list["collections"]["SciFi"], json!(["renamed.txt"]));
    let (op, update) = read_wireless_frame(&mut reader);
    assert_eq!(op, 16);
    assert_eq!(update["data"]["title"], "Batch Book One");
    assert_eq!(update["data"]["lpath"], "renamed.txt");
    assert_eq!(update["data"]["size"], 123);
    assert_eq!(update["data"]["thumbnail"][0], 90);
    assert_eq!(update["data"]["thumbnail"][1], 150);
    assert_eq!(read_wireless_frame(&mut reader).0, 12);
    write_wireless_frame(reader.get_mut(), 0, json!({}));

    let ops = observed_opcodes.lock().unwrap();
    // GET_BOOK_COUNT (6) was called ONLY ONCE (at initial connect), never re-fetched on upload/delete!
    let book_count_calls = ops.iter().filter(|(c, _)| *c == 6).count();
    assert_eq!(book_count_calls, 1);
    assert_eq!(ops.iter().filter(|(op, _)| *op == 13).count(), 1);
    let downloads: Vec<_> = ops
        .iter()
        .filter(|(op, _)| *op == 14)
        .map(|(_, b)| json!([b["lpath"], b["thisBook"], b["totalBooks"]]))
        .collect();
    assert_eq!(
        downloads,
        [
            json!(["sideloaded.txt", 0, 2]),
            json!(["missing_on_reader.txt", 1, 2]),
            json!(["missing_on_reader.txt", 0, 1]),
            json!(["sideloaded.txt", 0, 1]),
        ]
    );

    // Verify batch SEND_BOOKLISTS (7) included computed collections from OPT_COLLECTIONS="tags"
    let batch_booklist = ops
        .iter()
        .find(|(c, b)| *c == 7 && b["count"] == 2)
        .expect("single batch SEND_BOOKLISTS for 2 books");
    assert_eq!(
        batch_booklist.1["collections"]["Favorites"],
        json!(["missing_on_reader.txt"])
    );
    assert!(batch_booklist.1["collections"].get("Unrelated").is_none());
    for name in ["All by title", "By Author", "title"] {
        assert_eq!(
            batch_booklist.1["collections"][name]
                .as_array()
                .unwrap()
                .len(),
            4,
            "{name}"
        );
    }
    let scifi = batch_booklist.1["collections"]["SciFi"]
        .as_array()
        .expect("SciFi collection");
    assert_eq!(scifi.len(), 2);
    let classics = batch_booklist.1["collections"]["Classics"]
        .as_array()
        .expect("Classics collection");
    assert_eq!(classics.len(), 1);
    let (_, resend) = ops
        .iter()
        .rev()
        .find(|(op, b)| *op == 7 && b["count"] == 1)
        .expect("resend SEND_BOOKLISTS with count == 1");
    let mut expected = batch_booklist.1["collections"].clone();
    for paths in expected.as_object_mut().unwrap().values_mut() {
        for path in paths.as_array_mut().unwrap() {
            if *path == uploaded_path {
                *path = json!(renamed);
            }
        }
    }
    assert_eq!(resend["collections"], expected);
    // Deleting a book also sends a zero-count SEND_BOOKLISTS to update client collections.
    let (_, after_delete) = ops.iter().rev().find(|(op, _)| *op == 7).unwrap();
    assert_eq!(after_delete["count"], 0);

    // Verify ejecting NOOP was sent
    assert!(ops.iter().any(|(c, b)| *c == 12 && b["ejecting"] == true));
}

#[test]
fn xteink_supports_txt_and_replaces_modified_file_cleanly() {
    let child = "BINDERY_TRANSFER_XTEINK_CHILD";
    if std::env::var_os(child).is_none() {
        let cfg = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "xteink_supports_txt_and_replaces_modified_file_cleanly",
                "--nocapture",
            ])
            .env(child, "1")
            .env("BINDERY_CONFIG_DIRECTORY", cfg.path())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    assert_eq!(xteink::filename_with_ext("My.Notes", "txt"), "My.Notes.txt");
    assert_eq!(
        xteink::filename_with_ext("Title: With/Slash", "epub"),
        "Title_ With_Slash.epub"
    );
    assert_eq!(
        xteink::filename_with_ext("CON .part", "epub"),
        "_CON .part.epub"
    );

    // Mock XTEINK X4 HTTP server
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let files: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::new(Mutex::new(BTreeMap::new()));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let server_files = files.clone();
    let server_stop = stop.clone();
    listener.set_nonblocking(true).unwrap();
    let handle = thread::spawn(move || {
        while !server_stop.load(std::sync::atomic::Ordering::Acquire) {
            let Ok((mut stream, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(5));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                continue;
            }
            let parts: Vec<&str> = request_line.split_whitespace().collect();
            if parts.len() < 2 {
                continue;
            }
            let method = parts[0];
            let target = parts[1];
            let mut content_len = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line == "\n" || line.is_empty() {
                    break;
                }
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; content_len];
            if content_len > 0 {
                reader.read_exact(&mut body).unwrap();
            }

            let respond = |s: &mut TcpStream, status: &str, payload: &[u8]| {
                let header = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = s.write_all(header.as_bytes());
                let _ = s.write_all(payload);
                let _ = s.flush();
            };

            if method == "GET" && target == "/status" {
                let body = br#"{"type":"x4","isOk":true,"id":"MOCK-X4-01"}"#;
                respond(&mut stream, "200 OK", body);
            } else if method == "GET" && target.starts_with("/list") {
                let list: Vec<Value> = server_files
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|(name, data)| {
                        json!({"name": name.trim_start_matches('/'), "type": "file", "size": data.len()})
                    })
                    .collect();
                let payload = serde_json::to_vec(&list).unwrap();
                respond(&mut stream, "200 OK", &payload);
            } else if method == "POST" && target == "/edit" {
                // Parse filename="..." and payload between \r\n\r\n and \r\n--
                let text = String::from_utf8_lossy(&body);
                let fname_start = text.find("filename=\"").unwrap() + 10;
                let fname_end = text[fname_start..].find('"').unwrap() + fname_start;
                let remote_path = text[fname_start..fname_end].to_owned();
                let data_start = text.find("\r\n\r\n").unwrap() + 4;
                let data_end = text.rfind("\r\n--").unwrap();
                server_files
                    .lock()
                    .unwrap()
                    .insert(remote_path, body[data_start..data_end].to_vec());
                respond(&mut stream, "200 OK", b"OK");
            } else if method == "DELETE" && target.starts_with("/edit?path=") {
                let raw = target.strip_prefix("/edit?path=").unwrap();
                let decoded = percent_encoding::percent_decode_str(raw)
                    .decode_utf8_lossy()
                    .into_owned();
                server_files.lock().unwrap().remove(&decoded);
                respond(&mut stream, "200 OK", b"OK");
            } else if method == "GET" {
                let decoded = percent_encoding::percent_decode_str(target)
                    .decode_utf8_lossy()
                    .into_owned();
                if let Some(data) = server_files.lock().unwrap().get(&decoded).cloned() {
                    respond(&mut stream, "200 OK", &data);
                } else {
                    respond(&mut stream, "404 Not Found", b"");
                }
            }
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();

    let mut f = BTreeMap::new();
    f.insert("title".into(), "Field Notes".into());
    f.insert("authors".into(), "Jane".into());
    let id = add_txt_book(&lib, dir.path(), "notes.txt", "Version 1", f);

    let session = xteink::Session::open(&format!("http://{addr}")).unwrap();
    let formats = xteink::send_formats();
    assert_eq!(formats, ["epub", "txt"]);
    let book1 = TransferBook::from_library(&lib, id, &formats).unwrap();
    let mut unsupported = book1.clone();
    unsupported.format = "pdf".into();
    assert!(session.send("/", &unsupported).is_err());
    let remote = session.send("/", &book1).unwrap();
    assert_eq!(remote, "/Field Notes - Jane.txt");
    assert_eq!(files.lock().unwrap().get(&remote).unwrap(), b"Version 1");

    // Modify the file content on disk and re-send: should cleanly replace instead of AlreadyExists
    fs::write(&book1.file, "Version 2 updated content").unwrap();
    for uuid in [Value::Null, json!("different-book")] {
        let mut conflict = book1.clone();
        conflict.metadata["uuid"] = uuid;
        assert_eq!(
            session.send("/", &conflict).unwrap_err().kind(),
            std::io::ErrorKind::AlreadyExists
        );
        assert_eq!(files.lock().unwrap().get(&remote).unwrap(), b"Version 1");
    }
    let remote2 = session.send("/", &book1).unwrap();
    assert_eq!(remote2, "/Field Notes - Jane.txt");
    assert_eq!(
        files.lock().unwrap().get(&remote2).unwrap(),
        b"Version 2 updated content"
    );

    // A file copied onto the card by another app can reuse both name and length.
    let replacement = vec![b'x'; b"Version 2 updated content".len()];
    files
        .lock()
        .unwrap()
        .insert(remote.clone(), replacement.clone());
    assert_eq!(
        session.send("/", &book1).unwrap_err().kind(),
        std::io::ErrorKind::AlreadyExists
    );
    assert_eq!(files.lock().unwrap()[&remote], replacement);

    // A damaged local catalogue must not cause a failed Remove to delete the book.
    let cfg = std::path::PathBuf::from(std::env::var_os("BINDERY_CONFIG_DIRECTORY").unwrap());
    let cache = fs::read_dir(cfg.join("plugins/xteink_wifi_books"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let saved = fs::read(&cache).unwrap();
    fs::write(&cache, b"{").unwrap();
    let entry = session.reader.files("/").unwrap().pop().unwrap();
    assert!(session.remove("/", &entry).is_err());
    assert_eq!(files.lock().unwrap()[&remote], replacement);
    fs::write(&cache, saved).unwrap();
    session.remove("/", &entry).unwrap();
    assert!(files.lock().unwrap().is_empty());
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&cache).unwrap()).unwrap(),
        json!({})
    );

    let settings = cfg.join("plugins/xteink_wifi.json");
    fs::write(&settings, br#"{"custom":true,"directory":"/Books/"}"#).unwrap();
    let prefs = xteink::Settings::load().unwrap().save().unwrap();
    assert_eq!(prefs.directory, "/Books");
    let stored: Value = serde_json::from_slice(&fs::read(&settings).unwrap()).unwrap();
    assert_eq!(stored["custom"], true);
    fs::write(&settings, "{").unwrap();
    assert!(prefs.save().is_err());
    assert_eq!(fs::read(&settings).unwrap(), b"{");

    stop.store(true, std::sync::atomic::Ordering::Release);
    handle.join().unwrap();
}

#[test]
fn wireless_upload_batch_mid_batch_refusal_finalizes_earlier_books() {
    let child = "BINDERY_TRANSFER_WIRELESS_REFUSAL_CHILD";
    if std::env::var_os(child).is_none() {
        let cfg = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "wireless_upload_batch_mid_batch_refusal_finalizes_earlier_books",
                "--nocapture",
            ])
            .env(child, "1")
            .env("BINDERY_CONFIG_DIRECTORY", cfg.path())
            .env("CALIBRE_CACHE_DIRECTORY", cache.path())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let cfg = std::path::PathBuf::from(std::env::var_os("BINDERY_CONFIG_DIRECTORY").unwrap());
    fs::write(
        cfg.join(wireless::preferences::FILE),
        serde_json::to_vec(&json!({
            "extra_customization": [
                false, "", "", "", false, "9090", false, "",
                "", "", false, "", true, "75", false, "", "", true
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();

    let mut f1 = BTreeMap::new();
    f1.insert("title".into(), "First Accepted".into());
    f1.insert("authors".into(), "Alice".into());
    let id1 = add_txt_book(&lib, dir.path(), "a.txt", "accepted body", f1);

    let mut f2 = BTreeMap::new();
    f2.insert("title".into(), "Second Refused".into());
    f2.insert("authors".into(), "Bob".into());
    let id2 = add_txt_book(&lib, dir.path(), "b.txt", "refused body", f2);

    let server = Wireless::start(
        Options {
            bind: Ipv4Addr::LOCALHOST,
            port: 0,
            password: String::new(),
            library: LibraryIdentity {
                name: "TestLib".into(),
                uuid: folder::library_uuid(&lib).unwrap(),
                root: Some(lib.clone()),
                custom_fields: Default::default(),
            },
        },
        Arc::new(|| {}),
    )
    .unwrap();
    let port = server.port;
    let observed_opcodes: Arc<Mutex<Vec<(u8, Value)>>> = Arc::new(Mutex::new(Vec::new()));
    let observed_client = observed_opcodes.clone();

    let client = thread::spawn(move || {
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut reader = BufReader::new(stream);
        let mut send_count = 0usize;
        let mut first_path = Value::Null;
        loop {
            let (code, body) = read_wireless_frame(&mut reader);
            observed_client.lock().unwrap().push((code, body.clone()));
            match code {
                9 => write_wireless_frame(
                    reader.get_mut(),
                    0,
                    json!({
                        "versionOK": true,
                        "canStreamBooks": true,
                        "canStreamMetadata": true,
                        "canReceiveBookBinary": true,
                        "canDeleteMultipleBooks": true,
                        "maxBookContentPacketLen": 65536,
                        "deviceName": "Refusing Reader",
                        "acceptedExtensions": ["txt"],
                        "canUseCachedMetadata": false,
                        "canSendOkToSendbook": true,
                        "canAcceptLibraryInfo": false
                    }),
                ),
                3 => write_wireless_frame(reader.get_mut(), 0, json!({"device_info": {}})),
                1 => write_wireless_frame(reader.get_mut(), 0, json!({})),
                6 => write_wireless_frame(reader.get_mut(), 0, json!({"count": 0})),
                8 => {
                    send_count += 1;
                    if send_count == 1 {
                        first_path = body["lpath"].clone();
                        let len = body["length"].as_u64().unwrap() as usize;
                        write_wireless_frame(reader.get_mut(), 0, json!({}));
                        let mut payload = vec![0u8; len];
                        reader.read_exact(&mut payload).unwrap();
                    } else if send_count == 2 {
                        write_wireless_frame(
                            reader.get_mut(),
                            20,
                            json!({"message": "Disk full on second book"}),
                        );
                    } else {
                        // Redirect the retry onto the first book after preflight.
                        write_wireless_frame(reader.get_mut(), 0, json!({"lpath":first_path}));
                        assert_eq!(
                            reader.read(&mut [0]).unwrap(),
                            0,
                            "received book bytes after a conflicting redirect"
                        );
                        break;
                    }
                }
                7 | 16 => {}
                12 => {
                    if body["ejecting"] == true {
                        break;
                    }
                    write_wireless_frame(reader.get_mut(), 0, json!({}));
                }
                other => panic!("unexpected opcode {other}: {body}"),
            }
        }
    });

    match server.events.recv_timeout(Duration::from_secs(20)).unwrap() {
        Event::Connected { .. } => {}
        other => panic!("expected Connected, got {other:?}"),
    }

    let b1 = TransferBook::from_wireless_library(&lib, id1, &["txt".into()]).unwrap();
    let b2 = TransferBook::from_wireless_library(&lib, id2, &["txt".into()]).unwrap();
    let err = server
        .connection
        .send_batch(vec![b1, b2.clone()])
        .unwrap_err();
    assert!(err.to_string().contains("Disk full"), "{err}");

    match server.events.recv_timeout(Duration::from_secs(20)).unwrap() {
        Event::Books(books) => {
            assert_eq!(books.len(), 1);
            assert_eq!(books[0].title, "First Accepted");
        }
        other => panic!("expected Event::Books for partial batch, got {other:?}"),
    }

    let error = server.connection.send(b2).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    client.join().unwrap();

    let ops = observed_opcodes.lock().unwrap();
    assert!(
        ops.iter().any(|(c, b)| *c == 7 && b["count"] == 1),
        "expected SEND_BOOKLISTS for the 1 uploaded book before refusal"
    );
}

#[test]
fn xteink_preserves_existing_file_on_upload_failure_skips_malformed_list_and_null_authors() {
    let child = "BINDERY_TRANSFER_XTEINK_SAFETY_CHILD";
    if std::env::var_os(child).is_none() {
        let cfg = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "xteink_preserves_existing_file_on_upload_failure_skips_malformed_list_and_null_authors",
                "--nocapture",
            ])
            .env(child, "1")
            .env("BINDERY_CONFIG_DIRECTORY", cfg.path())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let files: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::new(Mutex::new(BTreeMap::from([(
        "/Untitled Note.txt".to_owned(),
        b"ORIGINAL SAFE CONTENT".to_vec(),
    )])));
    let fail_post = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let server_files = files.clone();
    let server_fail = fail_post.clone();
    let server_stop = stop.clone();
    listener.set_nonblocking(true).unwrap();
    let handle = thread::spawn(move || {
        while !server_stop.load(std::sync::atomic::Ordering::Acquire) {
            let Ok((mut stream, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(5));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                continue;
            }
            let parts: Vec<&str> = request_line.split_whitespace().collect();
            if parts.len() < 2 {
                continue;
            }
            let method = parts[0];
            let target = parts[1];
            let mut content_len = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line == "\n" || line.is_empty() {
                    break;
                }
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; content_len];
            if content_len > 0 {
                reader.read_exact(&mut body).unwrap();
            }
            let respond = |s: &mut TcpStream, status: &str, payload: &[u8]| {
                let header = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = s.write_all(header.as_bytes());
                let _ = s.write_all(payload);
                let _ = s.flush();
            };
            if method == "GET" && target == "/status" {
                respond(
                    &mut stream,
                    "200 OK",
                    br#"{"type":"x4","isOk":true,"id":"MOCK-X4-SAFE"}"#,
                );
            } else if method == "GET" && target.starts_with("/list") {
                let mut list: Vec<Value> = vec![
                    json!({"name": "../escape", "type": "file", "size": 10}),
                    json!({"name": "weird", "type": "symlink", "size": 0}),
                    json!({"type": "file"}),
                ];
                for (name, data) in server_files.lock().unwrap().iter() {
                    list.push(json!({"name": name.trim_start_matches('/'), "type": "file", "size": data.len()}));
                }
                let payload = serde_json::to_vec(&list).unwrap();
                respond(&mut stream, "200 OK", &payload);
            } else if method == "POST" && target == "/edit" {
                if server_fail.load(std::sync::atomic::Ordering::Acquire) {
                    respond(&mut stream, "500 Internal Server Error", b"fail");
                    continue;
                }
                let text = String::from_utf8_lossy(&body);
                let fname_start = text.find("filename=\"").unwrap() + 10;
                let fname_end = text[fname_start..].find('"').unwrap() + fname_start;
                let remote_path = text[fname_start..fname_end].to_owned();
                let data_start = text.find("\r\n\r\n").unwrap() + 4;
                let data_end = text.rfind("\r\n--").unwrap();
                server_files
                    .lock()
                    .unwrap()
                    .insert(remote_path, body[data_start..data_end].to_vec());
                respond(&mut stream, "200 OK", b"OK");
            } else if method == "DELETE" && target.starts_with("/edit?path=") {
                let raw = target.strip_prefix("/edit?path=").unwrap();
                let decoded = percent_encoding::percent_decode_str(raw)
                    .decode_utf8_lossy()
                    .into_owned();
                server_files.lock().unwrap().remove(&decoded);
                respond(&mut stream, "200 OK", b"OK");
            } else if method == "GET" {
                let decoded = percent_encoding::percent_decode_str(target)
                    .decode_utf8_lossy()
                    .into_owned();
                if let Some(data) = server_files.lock().unwrap().get(&decoded).cloned() {
                    respond(&mut stream, "200 OK", &data);
                } else {
                    respond(&mut stream, "404 Not Found", b"");
                }
            }
        }
    });

    let session = xteink::Session::open(&format!("http://{addr}")).unwrap();
    let listed = session.books().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].path, "/Untitled Note.txt");

    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("updated.txt");
    fs::write(&src, "NEW REPLACEMENT CONTENT").unwrap();
    let book = TransferBook {
        file: src,
        metadata: json!({"title": "Untitled Note", "authors": null, "uuid": "u-1"}),
        format: "txt".into(),
        plugboards: Value::Null,
        stored: Default::default(),
        template_fields: Default::default(),
    };
    assert_eq!(
        session.send("/", &book).unwrap_err().kind(),
        std::io::ErrorKind::AlreadyExists
    );
    assert_eq!(
        files.lock().unwrap().get("/Untitled Note.txt").unwrap(),
        b"ORIGINAL SAFE CONTENT"
    );
    // Establish an identified original, then exercise the actual failed POST.
    files.lock().unwrap().clear();
    fail_post.store(false, std::sync::atomic::Ordering::Release);
    fs::write(&book.file, "ORIGINAL SAFE CONTENT").unwrap();
    session.send("/", &book).unwrap();
    fs::write(&book.file, "NEW REPLACEMENT CONTENT").unwrap();
    fail_post.store(true, std::sync::atomic::Ordering::Release);
    assert!(session.send("/", &book).is_err());
    assert_eq!(
        files.lock().unwrap().get("/Untitled Note.txt").unwrap(),
        b"ORIGINAL SAFE CONTENT",
        "existing book on reader must survive a failed re-upload"
    );

    fail_post.store(false, std::sync::atomic::Ordering::Release);
    let uploaded = session.send("/", &book).unwrap();
    assert_eq!(uploaded, "/Untitled Note.txt");
    assert_eq!(
        files.lock().unwrap().get("/Untitled Note.txt").unwrap(),
        b"NEW REPLACEMENT CONTENT"
    );

    stop.store(true, std::sync::atomic::Ordering::Release);
    handle.join().unwrap();
}

#[test]
fn xteink_case_differing_fat32_overwrite_preserves_uploaded_file() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    // Case 1: Case-insensitive FAT32 SD card where POST /edit for /dune.epub
    // overwrites the existing /Dune.epub entry in place (only "Dune.epub" appears in /list).
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let files: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::new(Mutex::new(BTreeMap::from([(
        "/Dune.epub".to_owned(),
        b"OLD FAT32 BYTES".to_vec(),
    )])));
    let delete_count = Arc::new(AtomicUsize::new(0));
    let case_insensitive = Arc::new(AtomicBool::new(true));
    let stop = Arc::new(AtomicBool::new(false));

    let server_files = files.clone();
    let server_deletes = delete_count.clone();
    let server_ci = case_insensitive.clone();
    let server_stop = stop.clone();
    listener.set_nonblocking(true).unwrap();
    let handle = thread::spawn(move || {
        while !server_stop.load(Ordering::Acquire) {
            let Ok((mut stream, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(5));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                continue;
            }
            let parts: Vec<&str> = request_line.split_whitespace().collect();
            if parts.len() < 2 {
                continue;
            }
            let method = parts[0];
            let target = parts[1];
            let mut content_len = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line == "\n" || line.is_empty() {
                    break;
                }
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; content_len];
            if content_len > 0 {
                reader.read_exact(&mut body).unwrap();
            }
            let respond = |s: &mut TcpStream, status: &str, payload: &[u8]| {
                let header = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = s.write_all(header.as_bytes());
                let _ = s.write_all(payload);
                let _ = s.flush();
            };
            if method == "GET" && target == "/status" {
                respond(
                    &mut stream,
                    "200 OK",
                    br#"{"type":"x4","isOk":true,"id":"MOCK-X4-FAT32"}"#,
                );
            } else if method == "GET" && target.starts_with("/list") {
                let list: Vec<Value> = server_files
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|(name, data)| {
                        json!({"name": name.trim_start_matches('/'), "type": "file", "size": data.len()})
                    })
                    .collect();
                respond(&mut stream, "200 OK", &serde_json::to_vec(&list).unwrap());
            } else if method == "POST" && target == "/edit" {
                let text = String::from_utf8_lossy(&body);
                let fname_start = text.find("filename=\"").unwrap() + 10;
                let fname_end = text[fname_start..].find('"').unwrap() + fname_start;
                let remote_path = text[fname_start..fname_end].to_owned();
                let data_start = text.find("\r\n\r\n").unwrap() + 4;
                let data_end = text.rfind("\r\n--").unwrap();
                let payload = body[data_start..data_end].to_vec();
                let mut map = server_files.lock().unwrap();
                if server_ci.load(Ordering::Acquire)
                    && let Some(existing_key) = map
                        .keys()
                        .find(|k| k.eq_ignore_ascii_case(&remote_path))
                        .cloned()
                {
                    map.insert(existing_key, payload);
                } else {
                    map.insert(remote_path, payload);
                }
                respond(&mut stream, "200 OK", b"OK");
            } else if method == "DELETE" && target.starts_with("/edit?path=") {
                server_deletes.fetch_add(1, Ordering::AcqRel);
                let raw = target.strip_prefix("/edit?path=").unwrap();
                let decoded = percent_encoding::percent_decode_str(raw)
                    .decode_utf8_lossy()
                    .into_owned();
                let mut map = server_files.lock().unwrap();
                if server_ci.load(Ordering::Acquire) {
                    if let Some(k) = map
                        .keys()
                        .find(|k| k.eq_ignore_ascii_case(&decoded))
                        .cloned()
                    {
                        map.remove(&k);
                    }
                } else {
                    map.remove(&decoded);
                }
                respond(&mut stream, "200 OK", b"OK");
            } else if method == "GET" {
                let decoded = percent_encoding::percent_decode_str(target)
                    .decode_utf8_lossy()
                    .into_owned();
                let map = server_files.lock().unwrap();
                let found = if server_ci.load(Ordering::Acquire) {
                    map.iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case(&decoded))
                        .map(|(_, v)| v.clone())
                } else {
                    map.get(&decoded).cloned()
                };
                if let Some(data) = found {
                    respond(&mut stream, "200 OK", &data);
                } else {
                    respond(&mut stream, "404 Not Found", b"");
                }
            }
        }
    });

    let reader = xteink::Reader::find(&format!("http://{addr}")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("dune.epub");
    fs::write(&src, b"NEW FAT32 CONTENT 123").unwrap();

    assert_eq!(
        reader.upload("/", "dune.epub", &src).unwrap_err().kind(),
        std::io::ErrorKind::AlreadyExists
    );
    let upload = |old: &[u8]| {
        reader
            .upload_book(
                "/",
                "dune.epub",
                &src,
                Some("dune"),
                Some(&json!({"uuid":"dune", "size":old.len()})),
            )
            .unwrap()
    };
    let (actual_name, size) = upload(b"OLD FAT32 BYTES");
    assert_eq!(actual_name, "Dune.epub");
    assert_eq!(size, b"NEW FAT32 CONTENT 123".len() as u64);
    assert_eq!(
        delete_count.load(Ordering::Acquire),
        0,
        "FAT32 case-differing overwrite must NOT delete the newly uploaded file"
    );
    assert_eq!(
        files.lock().unwrap().get("/Dune.epub").map(Vec::as_slice),
        Some(&b"NEW FAT32 CONTENT 123"[..])
    );

    // Case 2: Case-sensitive storage where both /Dune.epub and /dune.epub exist
    // after uploading /dune.epub -> stale /Dune.epub IS cleaned up.
    case_insensitive.store(false, Ordering::Release);
    {
        let mut map = files.lock().unwrap();
        map.clear();
        map.insert("/Dune.epub".into(), b"OLD CASE SENSITIVE".to_vec());
    }
    let (actual_name2, size2) = upload(b"OLD CASE SENSITIVE");
    assert_eq!(actual_name2, "dune.epub");
    assert_eq!(size2, b"NEW FAT32 CONTENT 123".len() as u64);
    assert_eq!(delete_count.load(Ordering::Acquire), 1);
    let final_files = files.lock().unwrap();
    assert!(!final_files.contains_key("/Dune.epub"));
    assert_eq!(
        final_files.get("/dune.epub").map(Vec::as_slice),
        Some(&b"NEW FAT32 CONTENT 123"[..])
    );
    drop(final_files);

    stop.store(true, Ordering::Release);
    handle.join().unwrap();
}

#[test]
fn xteink_verify_upload_retries_unflushed_same_size_and_falls_back_on_append_without_size() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let files: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::new(Mutex::new(BTreeMap::from([
        ("/Append.txt".to_owned(), b"OLD".to_vec()),
        ("/Retry.txt".to_owned(), b"OLD".to_vec()),
        ("/Occupied.txt".to_owned(), b"OLD".to_vec()),
        ("/Stale.txt".to_owned(), b"OLD".to_vec()),
        ("/Flush.txt".to_owned(), b"AAAA".to_vec()),
    ])));
    let flush_get_count = Arc::new(AtomicUsize::new(0));
    let flush_delete_count = Arc::new(AtomicUsize::new(0));
    let append_delete_count = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));

    let server_files = files.clone();
    let server_flush_gets = flush_get_count.clone();
    let server_flush_deletes = flush_delete_count.clone();
    let server_append_deletes = append_delete_count.clone();
    let server_stop = stop.clone();
    listener.set_nonblocking(true).unwrap();
    let handle = thread::spawn(move || {
        while !server_stop.load(Ordering::Acquire) {
            let Ok((mut stream, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(5));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                continue;
            }
            let parts: Vec<&str> = request_line.split_whitespace().collect();
            if parts.len() < 2 {
                continue;
            }
            let method = parts[0];
            let target = parts[1];
            let mut content_len = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line == "\n" || line.is_empty() {
                    break;
                }
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; content_len];
            if content_len > 0 {
                reader.read_exact(&mut body).unwrap();
            }
            let respond = |s: &mut TcpStream, status: &str, payload: &[u8]| {
                let header = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = s.write_all(header.as_bytes());
                let _ = s.write_all(payload);
                let _ = s.flush();
            };
            if method == "GET" && target == "/status" {
                respond(
                    &mut stream,
                    "200 OK",
                    br#"{"type":"x4","isOk":true,"id":"MOCK-X4-VERIFY"}"#,
                );
            } else if method == "GET" && target.starts_with("/list") {
                let list: Vec<Value> = server_files
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|(name, data)| {
                        let short = name.trim_start_matches('/');
                        if short == "Append.txt" {
                            // Firmware omits "size" on /list
                            json!({"name": short, "type": "file"})
                        } else {
                            json!({"name": short, "type": "file", "size": data.len()})
                        }
                    })
                    .collect();
                respond(&mut stream, "200 OK", &serde_json::to_vec(&list).unwrap());
            } else if method == "POST" && target == "/edit" {
                let text = String::from_utf8_lossy(&body);
                let fname_start = text.find("filename=\"").unwrap() + 10;
                let fname_end = text[fname_start..].find('"').unwrap() + fname_start;
                let remote_path = text[fname_start..fname_end].to_owned();
                let data_start = text.find("\r\n\r\n").unwrap() + 4;
                let data_end = text.rfind("\r\n--").unwrap();
                let payload = body[data_start..data_end].to_vec();
                let mut map = server_files.lock().unwrap();
                if remote_path == "/Stale.txt" {
                    // A successful HTTP response without a change on the card.
                } else if matches!(remote_path.as_str(), "/Retry.txt" | "/Occupied.txt")
                    && !map.contains_key(&remote_path)
                    && payload == b"NEW!"
                {
                    if remote_path == "/Occupied.txt" {
                        map.insert(remote_path, b"OTHER".to_vec());
                    }
                    respond(&mut stream, "500 Update failed", b"");
                    continue;
                } else if matches!(
                    remote_path.as_str(),
                    "/Append.txt" | "/Retry.txt" | "/Occupied.txt"
                ) {
                    // Simulate append-only firmware when the file already exists
                    map.entry(remote_path)
                        .or_default()
                        .extend_from_slice(&payload);
                } else {
                    map.insert(remote_path, payload);
                }
                respond(&mut stream, "200 OK", b"OK");
            } else if method == "DELETE" && target.starts_with("/edit?path=") {
                let raw = target.strip_prefix("/edit?path=").unwrap();
                let decoded = percent_encoding::percent_decode_str(raw)
                    .decode_utf8_lossy()
                    .into_owned();
                if decoded == "/Append.txt" {
                    server_append_deletes.fetch_add(1, Ordering::AcqRel);
                } else if decoded == "/Flush.txt" {
                    server_flush_deletes.fetch_add(1, Ordering::AcqRel);
                }
                server_files.lock().unwrap().remove(&decoded);
                respond(&mut stream, "200 OK", b"OK");
            } else if method == "GET" {
                let decoded = percent_encoding::percent_decode_str(target)
                    .decode_utf8_lossy()
                    .into_owned();
                if decoded == "/Flush.txt" {
                    let n = server_flush_gets.fetch_add(1, Ordering::AcqRel);
                    // Call 0 is the pre-upload identical-check (returns old "AAAA").
                    // Call 1 is write_and_verify delay==0 (still unflushed -> returns stale "AAAA"!).
                    // Call 2+ is write_and_verify delay==300 (flushed -> returns new "BBBB").
                    if n <= 1 {
                        respond(&mut stream, "200 OK", b"AAAA");
                        continue;
                    }
                }
                if let Some(data) = server_files.lock().unwrap().get(&decoded).cloned() {
                    respond(&mut stream, "200 OK", &data);
                } else {
                    respond(&mut stream, "404 Not Found", b"");
                }
            }
        }
    });

    let reader = xteink::Reader::find(&format!("http://{addr}")).unwrap();
    let dir = tempfile::tempdir().unwrap();

    // 1. Append-firmware when /list omits size: write_and_verify must NOT propagate
    //    Incomplete read error; it must return Ok(false) so delete-and-reupload runs.
    let append_src = dir.path().join("Append.txt");
    fs::write(&append_src, b"NEW!").unwrap();
    assert_eq!(
        reader
            .upload_book(
                "/",
                "Append.txt",
                &append_src,
                Some("append"),
                Some(&json!({"uuid":"append", "size":3}))
            )
            .unwrap(),
        ("Append.txt".to_owned(), 4)
    );
    assert_eq!(append_delete_count.load(Ordering::Acquire), 1);
    assert_eq!(
        files.lock().unwrap().get("/Append.txt").map(Vec::as_slice),
        Some(&b"NEW!"[..])
    );

    // Firmware appended first, then refused the replacement after deletion.
    let retry = |name| {
        reader
            .upload_book(
                "/",
                name,
                &append_src,
                Some("retry"),
                Some(&json!({"uuid":"retry", "size":3})),
            )
            .unwrap_err()
            .to_string()
    };
    assert!(retry("Retry.txt").contains("Restored the original"));
    assert_eq!(
        files.lock().unwrap().get("/Retry.txt").map(Vec::as_slice),
        Some(&b"OLD"[..])
    );

    // A file appeared while the retry was in flight. Keep both copies.
    let error = retry("Occupied.txt");
    let (_, backup) = error.rsplit_once("Original saved at ").unwrap();
    assert_eq!(fs::read(backup).unwrap(), b"OLD");
    fs::remove_file(backup).unwrap();
    assert_eq!(files.lock().unwrap()["/Occupied.txt"], b"OTHER");

    // 2. Same-size overwrite not flushed at delay==0: write_and_verify must retry at
    //    300ms and succeed without deleting/re-uploading.
    let flush_src = dir.path().join("Flush.txt");
    fs::write(&flush_src, b"BBBB").unwrap();
    assert_eq!(
        reader
            .upload_book(
                "/",
                "Flush.txt",
                &flush_src,
                Some("flush"),
                Some(&json!({"uuid":"flush", "size":4}))
            )
            .unwrap(),
        ("Flush.txt".to_owned(), 4)
    );
    assert_eq!(
        flush_delete_count.load(Ordering::Acquire),
        0,
        "unflushed same-size overwrite should succeed on retry without delete fallback"
    );
    assert!(
        flush_get_count.load(Ordering::Acquire) >= 3,
        "write_and_verify must retry after stale hash on delay==0"
    );

    assert!(
        reader
            .upload_book(
                "/",
                "Stale.txt",
                &append_src,
                Some("stale"),
                Some(&json!({"uuid":"stale","size":3}))
            )
            .is_err()
    );
    assert_eq!(files.lock().unwrap()["/Stale.txt"], b"OLD");

    stop.store(true, Ordering::Release);
    handle.join().unwrap();
}

#[test]
fn xteink_session_preserves_catalog_uuid_across_fat32_case_only_rename() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let child = "BINDERY_TRANSFER_XTEINK_FAT32_RENAME_CHILD";
    if std::env::var_os(child).is_none() {
        let cfg = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "xteink_session_preserves_catalog_uuid_across_fat32_case_only_rename",
                "--nocapture",
            ])
            .env(child, "1")
            .env("BINDERY_CONFIG_DIRECTORY", cfg.path())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let files: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::new(Mutex::new(BTreeMap::new()));
    let stop = Arc::new(AtomicBool::new(false));

    let server_files = files.clone();
    let server_stop = stop.clone();
    listener.set_nonblocking(true).unwrap();
    let handle = thread::spawn(move || {
        while !server_stop.load(Ordering::Acquire) {
            let Ok((mut stream, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(5));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                continue;
            }
            let parts: Vec<&str> = request_line.split_whitespace().collect();
            if parts.len() < 2 {
                continue;
            }
            let method = parts[0];
            let target = parts[1];
            let mut content_len = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line == "\n" || line.is_empty() {
                    break;
                }
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; content_len];
            if content_len > 0 {
                reader.read_exact(&mut body).unwrap();
            }
            let respond = |s: &mut TcpStream, status: &str, payload: &[u8]| {
                let header = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = s.write_all(header.as_bytes());
                let _ = s.write_all(payload);
                let _ = s.flush();
            };
            if method == "GET" && target == "/status" {
                respond(
                    &mut stream,
                    "200 OK",
                    br#"{"type":"x4","isOk":true,"id":"MOCK-X4-FAT32-RENAME"}"#,
                );
            } else if method == "GET" && target.starts_with("/list") {
                let list: Vec<Value> = server_files
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|(name, data)| {
                        json!({"name": name.trim_start_matches('/'), "type": "file", "size": data.len()})
                    })
                    .collect();
                respond(&mut stream, "200 OK", &serde_json::to_vec(&list).unwrap());
            } else if method == "POST" && target == "/edit" {
                let text = String::from_utf8_lossy(&body);
                let fname_start = text.find("filename=\"").unwrap() + 10;
                let fname_end = text[fname_start..].find('"').unwrap() + fname_start;
                let remote_path = text[fname_start..fname_end].to_owned();
                let data_start = text.find("\r\n\r\n").unwrap() + 4;
                let data_end = text.rfind("\r\n--").unwrap();
                let payload = body[data_start..data_end].to_vec();
                let mut map = server_files.lock().unwrap();
                if let Some(existing_key) = map
                    .keys()
                    .find(|k| k.eq_ignore_ascii_case(&remote_path))
                    .cloned()
                {
                    map.insert(existing_key, payload);
                } else {
                    map.insert(remote_path, payload);
                }
                respond(&mut stream, "200 OK", b"OK");
            } else if method == "GET" {
                let decoded = percent_encoding::percent_decode_str(target)
                    .decode_utf8_lossy()
                    .into_owned();
                let map = server_files.lock().unwrap();
                let found = map
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(&decoded))
                    .map(|(_, v)| v.clone());
                if let Some(data) = found {
                    respond(&mut stream, "200 OK", &data);
                } else {
                    respond(&mut stream, "404 Not Found", b"");
                }
            }
        }
    });

    let session = xteink::Session::open(&format!("http://{addr}")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("dune.txt");
    fs::write(&src, "FIRST EDITION").unwrap();

    let mut book = TransferBook {
        file: src.clone(),
        metadata: json!({
            "title": "Dune",
            "authors": ["Frank Herbert"],
            "uuid": "uuid-dune-fat32"
        }),
        format: "txt".into(),
        plugboards: Value::Null,
        stored: Default::default(),
        template_fields: Default::default(),
    };
    let first = session.send("/", &book).unwrap();
    assert_eq!(first, "/Dune - Frank Herbert.txt");

    // Case-only title rename on FAT32: reader preserves existing filename casing.
    fs::write(&src, "SECOND EDITION WITH MORE BYTES").unwrap();
    book.metadata["title"] = json!("DUNE");
    let second = session.send("/", &book).unwrap();
    assert_eq!(second, "/Dune - Frank Herbert.txt");

    // Listing must still match the catalog entry and preserve UUID.
    let listed = session.books().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].path, "/Dune - Frank Herbert.txt");
    assert_eq!(listed[0].title, "DUNE");
    assert_eq!(listed[0].uuid.as_deref(), Some("uuid-dune-fat32"));

    // Subsequent re-send must succeed rather than failing with AlreadyExists.
    fs::write(&src, "THIRD EDITION").unwrap();
    let third = session.send("/", &book).unwrap();
    assert_eq!(third, "/Dune - Frank Herbert.txt");
    assert_eq!(
        files
            .lock()
            .unwrap()
            .get("/Dune - Frank Herbert.txt")
            .map(Vec::as_slice),
        Some(&b"THIRD EDITION"[..])
    );

    // A firmware-side case change should neither drop the UUID nor reuse
    // it after an unrelated file of a different size is seen at this path.
    let renamed = first.to_uppercase();
    {
        let mut map = files.lock().unwrap();
        let data = map.remove(&first).unwrap();
        map.insert(renamed.clone(), data);
    }
    assert_eq!(
        session.books().unwrap()[0].uuid.as_deref(),
        Some("uuid-dune-fat32")
    );
    for data in [b"UNRELATED".as_slice(), b"THIRD EDITION"] {
        files.lock().unwrap().insert(renamed.clone(), data.to_vec());
        assert!(session.books().unwrap()[0].uuid.is_none());
    }

    stop.store(true, Ordering::Release);
    handle.join().unwrap();
}

#[test]
fn send_mounted_rebases_parent_directory_casing_and_allows_resends() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    let dev = dir.path().join("Device");
    bindery_catalogue::create(&lib).unwrap();
    fs::create_dir_all(dev.join("herbert, frank")).unwrap();

    let mut fields = BTreeMap::new();
    fields.insert("title".into(), "Dune".into());
    fields.insert("authors".into(), "Frank Herbert".into());
    fields.insert("author_sort".into(), "Herbert, Frank".into());
    let id = add_txt_book(&lib, dir.path(), "dune.txt", "Desert planet", fields);

    let case_insensitive = dev.join("Herbert, Frank").exists();
    let sent = send_to_folder(&dev, &lib, id).unwrap();
    if case_insensitive {
        assert!(
            sent.path.starts_with("herbert, frank/"),
            "expected canonical parent casing, got {}",
            sent.path
        );
    } else {
        assert!(
            sent.path.starts_with("Herbert, Frank/"),
            "expected template parent casing on case-sensitive FS, got {}",
            sent.path
        );
    }

    let opened =
        folder::open_mounted(&dev, &folder::Profile::folder(), folder::Storage::Main).unwrap();
    assert_eq!(opened.len(), 1);
    assert_eq!(opened[0].path, sent.path);
    assert_eq!(opened[0].uuid, sent.uuid);

    let cache_path = dev.join(folder::Profile::folder().mounted_cache());
    let records: Vec<Value> = serde_json::from_slice(&fs::read(&cache_path).unwrap()).unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["lpath"].as_str(), Some(sent.path.as_str()));

    let resent = send_to_folder(&dev, &lib, id).unwrap();
    assert_eq!(resent.path, sent.path);
    assert_eq!(resent.uuid, sent.uuid);
}

#[test]
fn wireless_format_refresh_preserves_read_state_and_date_in_metadata() {
    let child = "BINDERY_TRANSFER_WIRELESS_REFRESH_READ_CHILD";
    if std::env::var_os(child).is_none() {
        let cfg = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "wireless_format_refresh_preserves_read_state_and_date_in_metadata",
                "--nocapture",
            ])
            .env(child, "1")
            .env("BINDERY_CONFIG_DIRECTORY", cfg.path())
            .env("CALIBRE_CACHE_DIRECTORY", cache.path())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let cfg = std::path::PathBuf::from(std::env::var_os("BINDERY_CONFIG_DIRECTORY").unwrap());
    fs::write(
        cfg.join(wireless::preferences::FILE),
        serde_json::to_vec(&json!({
            "extra_customization": [
                false, "", "", "", false, "9090", false, "",
                "tags", "", false, "", true, "75", false, "", "", true
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    bindery_catalogue::custom::create(&lib, "read", "Read", "bool", false, json!({})).unwrap();
    bindery_catalogue::custom::create(&lib, "readdate", "Read Date", "datetime", false, json!({}))
        .unwrap();

    let mut f1 = BTreeMap::new();
    f1.insert("title".into(), "Refreshed With Date".into());
    f1.insert("authors".into(), "Author One".into());
    f1.insert("#read".into(), "true".into());
    f1.insert("#readdate".into(), "2026-04-01 12:00:00+00:00".into());
    let id1 = add_txt_book(&lib, dir.path(), "b1.txt", "updated text 1", f1);

    let mut f2 = BTreeMap::new();
    f2.insert("title".into(), "Refreshed Without Date".into());
    f2.insert("authors".into(), "Author Two".into());
    f2.insert("#read".into(), "false".into());
    let id2 = add_txt_book(&lib, dir.path(), "b2.txt", "updated text 2", f2);

    let meta1 = bindery_catalogue::metadata(&lib, id1).unwrap();
    let meta2 = bindery_catalogue::metadata(&lib, id2).unwrap();
    let uuid1 = meta1["uuid"].as_str().unwrap().to_owned();
    let uuid2 = meta2["uuid"].as_str().unwrap().to_owned();

    let server = Wireless::start(
        Options {
            bind: Ipv4Addr::LOCALHOST,
            port: 0,
            password: String::new(),
            library: LibraryIdentity {
                name: "SyncLib".into(),
                uuid: folder::library_uuid(&lib).unwrap(),
                root: Some(lib.clone()),
                custom_fields: Default::default(),
            },
        },
        Arc::new(|| {}),
    )
    .unwrap();
    let port = server.port;
    let observed_opcodes: Arc<Mutex<Vec<(u8, Value)>>> = Arc::new(Mutex::new(Vec::new()));
    let observed_client = observed_opcodes.clone();
    let u1 = uuid1.clone();
    let u2 = uuid2.clone();

    let client = thread::spawn(move || {
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut reader = BufReader::new(stream);
        loop {
            let (code, body) = read_wireless_frame(&mut reader);
            observed_client.lock().unwrap().push((code, body.clone()));
            match code {
                9 => write_wireless_frame(
                    reader.get_mut(),
                    0,
                    json!({
                        "versionOK": true,
                        "canStreamBooks": true,
                        "canStreamMetadata": true,
                        "canReceiveBookBinary": true,
                        "canDeleteMultipleBooks": true,
                        "maxBookContentPacketLen": 65536,
                        "deviceName": "Sync Reader",
                        "acceptedExtensions": ["txt"],
                        "canUseCachedMetadata": false,
                        "canSendOkToSendbook": true,
                        "canAcceptLibraryInfo": false,
                        "isReadSyncCol": "#read",
                        "isReadDateSyncCol": "#readdate",
                        "willAskForUpdateBooks": true
                    }),
                ),
                3 => write_wireless_frame(reader.get_mut(), 0, json!({"device_info": {}})),
                1 => write_wireless_frame(reader.get_mut(), 0, json!({})),
                6 => {
                    write_wireless_frame(reader.get_mut(), 0, json!({"count": 2}));
                    // Both books have an ancient _format_mtime_ (triggers decision.format = Some)
                    // and _sync_type_ = 3 (force library read state -> reader).
                    write_wireless_frame(
                        reader.get_mut(),
                        0,
                        json!({
                            "title": "Refreshed With Date",
                            "authors": ["Author One"],
                            "lpath": "b1.txt",
                            "device_collections": ["Favorites"],
                            "uuid": u1,
                            "size": 10,
                            "last_modified": "2020-01-01T00:00:00+00:00",
                            "_format_mtime_": "2020-01-01T00:00:00+00:00",
                            "_sync_type_": 3,
                            "_is_read_": false,
                            "_last_read_date_": null
                        }),
                    );
                    write_wireless_frame(
                        reader.get_mut(),
                        0,
                        json!({
                            "title": "Refreshed Without Date",
                            "authors": ["Author Two"],
                            "lpath": "b2.txt",
                            "uuid": u2,
                            "size": 10,
                            "last_modified": "2020-01-01T00:00:00+00:00",
                            "_format_mtime_": "2020-01-01T00:00:00+00:00",
                            "_sync_type_": 3,
                            "_is_read_": true,
                            "_last_read_date_": "2025-01-01T00:00:00+00:00"
                        }),
                    );
                }
                8 => {
                    let len = body["length"].as_u64().unwrap() as usize;
                    write_wireless_frame(reader.get_mut(), 0, json!({}));
                    let mut payload = vec![0u8; len];
                    reader.read_exact(&mut payload).unwrap();
                }
                7 | 16 => {}
                12 => {
                    if body["ejecting"] == true {
                        break;
                    }
                    write_wireless_frame(reader.get_mut(), 0, json!({}));
                }
                other => panic!("unexpected opcode {other}: {body}"),
            }
        }
    });

    match server.events.recv_timeout(Duration::from_secs(20)).unwrap() {
        Event::Connected { .. } => {}
        other => panic!("expected Connected, got {other:?}"),
    }

    server.connection.eject().unwrap();
    client.join().unwrap();

    let ops = observed_opcodes.lock().unwrap();
    let meta_msgs: Vec<&Value> = ops
        .iter()
        .filter(|(c, _)| *c == 16)
        .map(|(_, b)| b)
        .collect();
    assert_eq!(meta_msgs.len(), 2, "expected 2 SEND_BOOK_METADATA frames");

    let msg1 = meta_msgs
        .iter()
        .find(|m| m["data"]["uuid"] == uuid1)
        .expect("book 1 SEND_BOOK_METADATA");
    assert_eq!(msg1["supportsSync"], true);
    assert_eq!(msg1["data"]["device_collections"], json!(["Favorites"]));
    let (_, batch) = ops.iter().find(|(op, _)| *op == 7).unwrap();
    assert_eq!(batch["collections"]["Favorites"], json!(["b1.txt"]));
    assert_eq!(msg1["data"]["_is_read_"], true);
    assert!(
        msg1["data"]["_last_read_date_"]
            .as_str()
            .is_some_and(|s| s.starts_with("2026-04-01")),
        "expected read date on refreshed book 1, got {:?}",
        msg1["data"]["_last_read_date_"]
    );

    let msg2 = meta_msgs
        .iter()
        .find(|m| m["data"]["uuid"] == uuid2)
        .expect("book 2 SEND_BOOK_METADATA");
    assert_eq!(msg2["supportsSync"], true);
    assert_eq!(msg2["data"]["_is_read_"], false);
    assert!(
        msg2["data"].get("_last_read_date_") == Some(&Value::Null),
        "expected Value::Null for unset read date on refreshed book 2, got {:?}",
        msg2["data"].get("_last_read_date_")
    );
}

#[test]
fn wireless_flexible_handshake_datetime_cache_match_and_large_miss_interleaved() {
    let child = "BINDERY_TRANSFER_WIRELESS_CACHE_HANDSHAKE_CHILD";
    if std::env::var_os(child).is_none() {
        let cfg = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "wireless_flexible_handshake_datetime_cache_match_and_large_miss_interleaved",
                "--nocapture",
            ])
            .env(child, "1")
            .env("BINDERY_CONFIG_DIRECTORY", cfg.path())
            .env("CALIBRE_CACHE_DIRECTORY", cache.path())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let lib_uuid = folder::library_uuid(&lib).unwrap();

    let server = Wireless::start(
        Options {
            bind: Ipv4Addr::LOCALHOST,
            port: 0,
            password: String::new(),
            library: LibraryIdentity {
                name: "CacheLib".into(),
                uuid: lib_uuid,
                root: Some(lib),
                custom_fields: Default::default(),
            },
        },
        Arc::new(|| {}),
    )
    .unwrap();
    let port = server.port;

    let run_session = |send_wrapped_z_dates: bool, defer: bool| -> usize {
        let prikey_requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let prikey_client = prikey_requests.clone();
        let client = thread::spawn(move || {
            let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut reader = BufReader::new(stream);
            let mut pending_prikeys: usize = 0;
            let mut replies = Vec::new();
            loop {
                let (code, body) = read_wireless_frame(&mut reader);
                match code {
                    9 => {
                        // Float maxBookContentPacketLen & omitted canDeleteMultipleBooks!
                        write_wireless_frame(
                            reader.get_mut(),
                            0,
                            json!({
                                "versionOK": true,
                                "canStreamBooks": true,
                                "canStreamMetadata": true,
                                "canReceiveBookBinary": true,
                                "maxBookContentPacketLen": 65536.0,
                                "deviceName": " ", "deviceKind": "KOReader Mock",
                                "acceptedExtensions": ["epub"],
                                "canUseCachedMetadata": true,
                                "canSendOkToSendbook": true,
                                "canAcceptLibraryInfo": false
                            }),
                        );
                    }
                    3 => write_wireless_frame(
                        reader.get_mut(),
                        0,
                        json!({"device_info": {"device_store_uuid": if defer {"koreader-uuid-2"} else {"koreader-uuid-1"}}}),
                    ),
                    1 => write_wireless_frame(reader.get_mut(), 0, json!({})),
                    6 => {
                        assert_eq!(body["willUseCachedMetadata"], true);
                        write_wireless_frame(reader.get_mut(), 0, json!({"count": 40.0}));
                        for i in 0..40 {
                            let lm = if send_wrapped_z_dates {
                                json!({
                                    "__class__": "datetime.datetime",
                                    "__value__": "2026-04-01T12:00:00Z"
                                })
                            } else {
                                json!("2026-04-01T12:00:00+00:00")
                            };
                            write_wireless_frame(
                                reader.get_mut(),
                                0,
                                json!({
                                    "lpath": format!("book_{i}.epub"),
                                    "uuid": format!("uuid-{i}"),
                                    "last_modified": lm,
                                    "priKey": i
                                }),
                            );
                        }
                    }
                    7 => {
                        assert_eq!(body["count"], 0);
                        assert_eq!(body["willStreamMetadata"], true);
                    }
                    4 => write_wireless_frame(
                        reader.get_mut(),
                        20,
                        json!({"message":"Capacity unavailable"}),
                    ),
                    12 => {
                        if body["ejecting"] == true {
                            break;
                        }
                        if let Some(count) = body["count"].as_u64() {
                            pending_prikeys = count as usize;
                        } else if let Some(key) = body["priKey"].as_u64() {
                            assert!(pending_prikeys > 0);
                            pending_prikeys -= 1;
                            prikey_client.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                            replies.push(key);
                            if defer && pending_prikeys > 0 {
                                continue;
                            }
                            for key in replies.drain(..) {
                                write_wireless_frame(
                                    reader.get_mut(),
                                    0,
                                    json!({
                                        "lpath": format!("book_{key}.epub"),
                                        "uuid": format!("uuid-{key}"),
                                        "title": format!("Book {key}"),
                                        "authors": ["Author"],
                                        "last_modified": "2026-04-01T12:00:00+00:00"
                                    }),
                                );
                            }
                        } else {
                            write_wireless_frame(reader.get_mut(), 0, json!({}));
                        }
                    }
                    other => panic!("unexpected opcode {other}: {body}"),
                }
            }
        });
        match server.events.recv_timeout(Duration::from_secs(20)).unwrap() {
            Event::Connected { name, books, .. } => {
                assert_eq!(name, "KOReader Mock");
                assert_eq!(books.len(), 40);
                assert_eq!(
                    server.connection.storage().unwrap_err().kind(),
                    std::io::ErrorKind::Unsupported
                );
                // A local refusal must leave the cache and connection usable for eject.
                let err = server.connection.delete(books[0].path.clone()).unwrap_err();
                assert_eq!(err.kind(), std::io::ErrorKind::Unsupported);
            }
            other => panic!("expected Connected, got {other:?}"),
        }
        server.connection.eject().unwrap();
        client.join().unwrap();
        // Wait for Disconnected event before starting next session
        match server.events.recv_timeout(Duration::from_secs(20)).unwrap() {
            Event::Disconnected { .. } => {}
            other => panic!("expected Disconnected, got {other:?}"),
        }
        prikey_requests.load(std::sync::atomic::Ordering::Acquire)
    };

    // Session 1: cold cache -> all 40 fetched via interleaved priKey requests
    assert_eq!(run_session(false, false), 40);
    // Session 2: warm cache with wrapped {"__class__":"datetime.datetime","__value__":"...Z"} -> 0 misses!
    assert_eq!(run_session(true, false), 0);
    assert_eq!(run_session(false, true), 40);
}

#[test]
fn wireless_on_send_updates_device_collections_across_sync_refresh_and_update_metadata() {
    let child = "BINDERY_TRANSFER_WIRELESS_COLLECTIONS_ON_SEND_CHILD";
    if std::env::var_os(child).is_none() {
        let cfg = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "wireless_on_send_updates_device_collections_across_sync_refresh_and_update_metadata",
                "--nocapture",
            ])
            .env(child, "1")
            .env("BINDERY_CONFIG_DIRECTORY", cfg.path())
            .env("CALIBRE_CACHE_DIRECTORY", cache.path())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let cfg = std::path::PathBuf::from(std::env::var_os("BINDERY_CONFIG_DIRECTORY").unwrap());
    fs::write(
        cfg.join("global.py.json"),
        serde_json::to_vec(&json!({"manage_device_metadata": "on_send"})).unwrap(),
    )
    .unwrap();
    fs::write(
        cfg.join(wireless::preferences::FILE),
        serde_json::to_vec(&json!({
            "extra_customization": [
                false, "", "", "", false, "9090", false, "",
                "tags", "", false, "", true, "75", false, "", "", true
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();

    let id_a = add_txt_book(
        &lib,
        dir.path(),
        "a.txt",
        "book a",
        BTreeMap::from([
            ("title".into(), "Book A".into()),
            ("authors".into(), "Author A".into()),
            ("tags".into(), "NewA".into()),
        ]),
    );
    let id_b = add_txt_book(
        &lib,
        dir.path(),
        "b.txt",
        "book b",
        BTreeMap::from([
            ("title".into(), "Book B".into()),
            ("authors".into(), "Author B".into()),
            ("tags".into(), "NewB".into()),
        ]),
    );
    let id_c = add_txt_book(
        &lib,
        dir.path(),
        "c.txt",
        "book c",
        BTreeMap::from([
            ("title".into(), "Book C".into()),
            ("authors".into(), "Author C".into()),
            ("tags".into(), "OldC".into()),
        ]),
    );
    let id_d = add_txt_book(
        &lib,
        dir.path(),
        "d.txt",
        "book d",
        BTreeMap::from([
            ("title".into(), "Book D".into()),
            ("authors".into(), "Author D".into()),
            ("tags".into(), "NewD".into()),
        ]),
    );

    let meta_a = bindery_catalogue::metadata(&lib, id_a).unwrap();
    let meta_b = bindery_catalogue::metadata(&lib, id_b).unwrap();
    let meta_c = bindery_catalogue::metadata(&lib, id_c).unwrap();
    let uuid_a = meta_a["uuid"].as_str().unwrap().to_owned();
    let uuid_b = meta_b["uuid"].as_str().unwrap().to_owned();
    let uuid_c = meta_c["uuid"].as_str().unwrap().to_owned();
    let lm_c = meta_c["last_modified"].as_str().unwrap().replace(' ', "T");

    let server = Wireless::start(
        Options {
            bind: Ipv4Addr::LOCALHOST,
            port: 0,
            password: String::new(),
            library: LibraryIdentity {
                name: "CollectionsLib".into(),
                uuid: folder::library_uuid(&lib).unwrap(),
                root: Some(lib.clone()),
                custom_fields: Default::default(),
            },
        },
        Arc::new(|| {}),
    )
    .unwrap();
    let port = server.port;
    let booklists: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let booklists_client = booklists.clone();

    let client = thread::spawn(move || {
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut reader = BufReader::new(stream);
        loop {
            let (code, body) = read_wireless_frame(&mut reader);
            match code {
                9 => write_wireless_frame(
                    reader.get_mut(),
                    0,
                    json!({
                        "versionOK": true,
                        "canStreamBooks": true,
                        "canStreamMetadata": true,
                        "canReceiveBookBinary": true,
                        "canDeleteMultipleBooks": true,
                        "maxBookContentPacketLen": 65536,
                        "deviceName": "Collections Reader",
                        "acceptedExtensions": ["txt"],
                        "canUseCachedMetadata": false,
                        "canSendOkToSendbook": true,
                        "canAcceptLibraryInfo": false,
                        "willAskForUpdateBooks": true
                    }),
                ),
                3 => write_wireless_frame(reader.get_mut(), 0, json!({"device_info": {}})),
                1 => write_wireless_frame(reader.get_mut(), 0, json!({})),
                6 => {
                    write_wireless_frame(reader.get_mut(), 0, json!({"count": 3}));
                    // Book A: metadata-only sync update (old last_modified, no _format_mtime_)
                    write_wireless_frame(
                        reader.get_mut(),
                        0,
                        json!({
                            "title": "Book A",
                            "authors": ["Author A"],
                            "lpath": "a.txt",
                            "device_collections": ["OldA"],
                            "uuid": uuid_a,
                            "size": 6,
                            "last_modified": "2020-01-01T00:00:00+00:00"
                        }),
                    );
                    // Book B: format refresh update (old _format_mtime_)
                    write_wireless_frame(
                        reader.get_mut(),
                        0,
                        json!({
                            "title": "Book B",
                            "authors": ["Author B"],
                            "lpath": "b.txt",
                            "device_collections": ["OldB"],
                            "uuid": uuid_b,
                            "size": 6,
                            "last_modified": "2020-01-01T00:00:00+00:00",
                            "_format_mtime_": "2020-01-01T00:00:00+00:00"
                        }),
                    );
                    // Book C: current on connect; updated later via update_metadata
                    write_wireless_frame(
                        reader.get_mut(),
                        0,
                        json!({
                            "title": "Book C",
                            "authors": ["Author C"],
                            "lpath": "c.txt",
                            "device_collections": ["OldC"],
                            "uuid": uuid_c,
                            "size": 6,
                            "last_modified": lm_c
                        }),
                    );
                }
                7 => booklists_client.lock().unwrap().push(body),
                16 => {}
                8 => {
                    let len = body["length"].as_u64().unwrap() as usize;
                    write_wireless_frame(reader.get_mut(), 0, json!({}));
                    let mut payload = vec![0u8; len];
                    reader.read_exact(&mut payload).unwrap();
                }
                12 => {
                    if body["ejecting"] == true {
                        break;
                    }
                    write_wireless_frame(reader.get_mut(), 0, json!({}));
                }
                other => panic!("unexpected opcode {other}: {body}"),
            }
        }
    });

    match server.events.recv_timeout(Duration::from_secs(20)).unwrap() {
        Event::Connected { books, .. } => {
            let by_path: BTreeMap<_, _> =
                books.into_iter().map(|b| (b.path, b.collections)).collect();
            assert_eq!(by_path["a.txt"], vec!["NewA"]);
            assert_eq!(by_path["b.txt"], vec!["NewB"]);
            assert_eq!(by_path["c.txt"], vec!["OldC"]);
        }
        other => panic!("expected Connected, got {other:?}"),
    }

    // Now edit Book C's tags and call update_metadata
    bindery_catalogue::edit(
        &lib,
        id_c,
        &BTreeMap::from([("tags".into(), "NewC".into())]),
        None,
    )
    .unwrap();
    let updated_c = TransferBook::from_library(&lib, id_c, &["txt".into()]).unwrap();
    server.connection.update_metadata(updated_c).unwrap();
    match server.events.recv_timeout(Duration::from_secs(20)).unwrap() {
        Event::Books(books) => {
            let by_path: BTreeMap<_, _> =
                books.into_iter().map(|b| (b.path, b.collections)).collect();
            assert_eq!(by_path["a.txt"], vec!["NewA"]);
            assert_eq!(by_path["b.txt"], vec!["NewB"]);
            assert_eq!(by_path["c.txt"], vec!["NewC"]);
        }
        other => panic!("expected Books after update_metadata, got {other:?}"),
    }

    // Upload Book D to trigger one more SEND_BOOKLISTS; A, B, and C must not revert!
    let book_d = TransferBook::from_library(&lib, id_d, &["txt".into()]).unwrap();
    server.connection.send(book_d).unwrap();
    match server.events.recv_timeout(Duration::from_secs(20)).unwrap() {
        Event::Books(_) => {}
        other => panic!("expected Books after send, got {other:?}"),
    }

    server.connection.eject().unwrap();
    client.join().unwrap();

    let sent = booklists.lock().unwrap();
    // 1: synchronize (A), 2: refresh_formats (B), 3: update_metadata (C), 4: upload (D)
    assert_eq!(sent.len(), 4, "expected 4 SEND_BOOKLISTS frames: {sent:?}");
    // In refresh_formats's SEND_BOOKLISTS, Book A must already be in NewA (not OldA)
    assert_eq!(sent[1]["collections"]["NewA"], json!(["a.txt"]));
    assert!(sent[1]["collections"].get("OldA").is_none());
    assert_eq!(sent[1]["collections"]["NewB"], json!(["b.txt"]));
    assert!(sent[1]["collections"].get("OldB").is_none());
    // In the final SEND_BOOKLISTS (after uploading D), A, B, and C must all keep their new shelves
    let final_cols = &sent[3]["collections"];
    assert_eq!(final_cols["NewA"], json!(["a.txt"]));
    assert_eq!(final_cols["NewB"], json!(["b.txt"]));
    assert_eq!(final_cols["NewC"], json!(["c.txt"]));
    assert!(final_cols.get("OldA").is_none());
    assert!(final_cols.get("OldB").is_none());
    assert!(final_cols.get("OldC").is_none());
}

#[test]
fn wireless_update_metadata_failure_does_not_mutate_cached_inventory() {
    let child = "BINDERY_TRANSFER_WIRELESS_STAGE_UPDATE_CHILD";
    if std::env::var_os(child).is_none() {
        let cfg = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "wireless_update_metadata_failure_does_not_mutate_cached_inventory",
                "--nocapture",
            ])
            .env(child, "1")
            .env("BINDERY_CONFIG_DIRECTORY", cfg.path())
            .env("CALIBRE_CACHE_DIRECTORY", cache.path())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let id = add_txt_book(
        &lib,
        dir.path(),
        "book.txt",
        "hello",
        BTreeMap::from([
            ("title".into(), "Original Title".into()),
            ("authors".into(), "Ada".into()),
        ]),
    );
    let meta = bindery_catalogue::metadata(&lib, id).unwrap();
    let uuid = meta["uuid"].as_str().unwrap().to_owned();
    let last_modified = meta["last_modified"].as_str().unwrap().replace(' ', "T");

    let server = Wireless::start(
        Options {
            bind: Ipv4Addr::LOCALHOST,
            port: 0,
            password: String::new(),
            library: LibraryIdentity {
                name: "StageLib".into(),
                uuid: folder::library_uuid(&lib).unwrap(),
                root: Some(lib.clone()),
                custom_fields: Default::default(),
            },
        },
        Arc::new(|| {}),
    )
    .unwrap();
    let port = server.port;

    let run_client = |fail_update_keepalive: bool, expect_cache_hit: bool| {
        let uuid = uuid.clone();
        let last_modified = last_modified.clone();
        thread::spawn(move || {
            let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut reader = BufReader::new(stream);
            let mut saw_update_booklist = false;
            let mut pending_prikeys = 0usize;
            loop {
                let (code, body) = read_wireless_frame(&mut reader);
                match code {
                    9 => write_wireless_frame(
                        reader.get_mut(),
                        0,
                        json!({
                            "versionOK": true,
                            "canStreamBooks": true,
                            "canStreamMetadata": true,
                            "canReceiveBookBinary": true,
                            "canDeleteMultipleBooks": true,
                            "maxBookContentPacketLen": 65536,
                            "deviceName": "Cache Reader",
                            "acceptedExtensions": ["txt"],
                            "canUseCachedMetadata": true,
                            "canSendOkToSendbook": true,
                            "canAcceptLibraryInfo": false
                        }),
                    ),
                    3 => write_wireless_frame(
                        reader.get_mut(),
                        0,
                        json!({"device_info": {"device_store_uuid": "stage-reader-uuid"}}),
                    ),
                    1 => write_wireless_frame(reader.get_mut(), 0, json!({})),
                    6 => {
                        write_wireless_frame(reader.get_mut(), 0, json!({"count": 1}));
                        write_wireless_frame(
                            reader.get_mut(),
                            0,
                            json!({
                                "lpath": "book.txt",
                                "uuid": uuid,
                                "last_modified": last_modified,
                                "priKey": 1
                            }),
                        );
                    }
                    7 => {
                        if body["count"].as_u64() == Some(1) {
                            saw_update_booklist = true;
                        }
                    }
                    16 => {}
                    12 => {
                        if body["ejecting"] == true {
                            break;
                        }
                        if let Some(count) = body["count"].as_u64() {
                            if expect_cache_hit {
                                assert_eq!(count, 0, "expected warm cache hit on reconnect");
                            }
                            pending_prikeys = count as usize;
                        } else if body.get("priKey").is_some() {
                            pending_prikeys = pending_prikeys.saturating_sub(1);
                            write_wireless_frame(
                                reader.get_mut(),
                                0,
                                json!({
                                    "lpath": "book.txt",
                                    "uuid": uuid,
                                    "title": "Original Title",
                                    "authors": ["Ada"],
                                    "size": 5,
                                    "last_modified": last_modified
                                }),
                            );
                        } else if fail_update_keepalive && saw_update_booklist {
                            write_wireless_frame(
                                reader.get_mut(),
                                1,
                                json!({"message": "Simulated write failure"}),
                            );
                            break;
                        } else {
                            write_wireless_frame(reader.get_mut(), 0, json!({}));
                        }
                    }
                    other => panic!("unexpected opcode {other}: {body}"),
                }
            }
        })
    };

    // Session 1: populate cache, then fail update_metadata during send_metadata keepalive
    let client1 = run_client(true, false);
    match server.events.recv_timeout(Duration::from_secs(20)).unwrap() {
        Event::Connected { books, .. } => {
            assert_eq!(books.len(), 1);
            assert_eq!(books[0].title, "Original Title");
        }
        other => panic!("expected Connected, got {other:?}"),
    }

    let mut unsent = TransferBook::from_library(&lib, id, &["txt".into()]).unwrap();
    unsent.metadata["title"] = json!("Unsent Title");
    assert!(server.connection.update_metadata(unsent).is_err());
    client1.join().unwrap();
    match server.events.recv_timeout(Duration::from_secs(20)).unwrap() {
        Event::Disconnected(_) => {}
        other => panic!("expected Disconnected, got {other:?}"),
    }

    // Session 2: reconnect with warm cache; cached entry must still have "Original Title"
    let client2 = run_client(false, true);
    match server.events.recv_timeout(Duration::from_secs(20)).unwrap() {
        Event::Connected { books, .. } => {
            assert_eq!(books.len(), 1);
            assert_eq!(books[0].title, "Original Title");
        }
        other => panic!("expected Connected on reconnect, got {other:?}"),
    }
    server.connection.eject().unwrap();
    client2.join().unwrap();
}

#[test]
fn wireless_cover_changed_skips_unchanged_small_and_unreadable_covers() {
    let child = "BINDERY_TRANSFER_WIRELESS_COVER_LOOP_CHILD";
    if std::env::var_os(child).is_none() {
        let cfg = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "wireless_cover_changed_skips_unchanged_small_and_unreadable_covers",
                "--nocapture",
            ])
            .env(child, "1")
            .env("BINDERY_CONFIG_DIRECTORY", cfg.path())
            .env("CALIBRE_CACHE_DIRECTORY", cache.path())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();

    // Book 1: has a small 60x80 cover (< coverHeight 160)
    let id_small = add_txt_book(
        &lib,
        dir.path(),
        "small.txt",
        "small cover book",
        BTreeMap::from([
            ("title".into(), "Small Cover".into()),
            ("authors".into(), "Author One".into()),
        ]),
    );
    let meta_small = bindery_catalogue::metadata(&lib, id_small).unwrap();
    let small_dir = lib.join(meta_small["path"].as_str().unwrap());
    let small_img =
        image::ImageBuffer::<image::Rgb<u8>, _>::from_pixel(60, 80, image::Rgb([12, 34, 56]));
    small_img.save(small_dir.join("cover.jpg")).unwrap();

    // Book 2: no local format (hits Err(_) fallback) and an unreadable cover.jpg
    let id_corrupt = add_txt_book(
        &lib,
        dir.path(),
        "corrupt.txt",
        "no format book",
        BTreeMap::from([
            ("title".into(), "Corrupt Cover".into()),
            ("authors".into(), "Author Two".into()),
        ]),
    );
    let meta_corrupt = bindery_catalogue::metadata(&lib, id_corrupt).unwrap();
    let corrupt_dir = lib.join(meta_corrupt["path"].as_str().unwrap());
    for entry in fs::read_dir(&corrupt_dir).unwrap() {
        let p = entry.unwrap().path();
        if p.extension().and_then(|s| s.to_str()) == Some("txt") {
            fs::remove_file(p).unwrap();
        }
    }
    fs::write(corrupt_dir.join("cover.jpg"), b"not a valid jpeg").unwrap();

    let server = Wireless::start(
        Options {
            bind: Ipv4Addr::LOCALHOST,
            port: 0,
            password: String::new(),
            library: LibraryIdentity {
                name: "CoverLib".into(),
                uuid: folder::library_uuid(&lib).unwrap(),
                root: Some(lib.clone()),
                custom_fields: Default::default(),
            },
        },
        Arc::new(|| {}),
    )
    .unwrap();
    let port = server.port;

    // Shared reader inventory updated from opcode 16 frames between sessions
    let reader_books = Arc::new(Mutex::new(vec![
        json!({
            "lpath": "small.txt",
            "uuid": meta_small["uuid"],
            "title": "Small Cover",
            "authors": ["Author One"],
            "size": 16,
            "last_modified": meta_small["last_modified"].as_str().unwrap().replace(' ', "T"),
            "thumbnail": [10, 10, "stale"]
        }),
        json!({
            "lpath": "corrupt.txt",
            "uuid": meta_corrupt["uuid"],
            "title": "Corrupt Cover",
            "authors": ["Author Two"],
            "size": 14,
            "last_modified": meta_corrupt["last_modified"].as_str().unwrap().replace(' ', "T"),
            "thumbnail": [60, 80, "stale"]
        }),
    ]));

    let run_session = || -> (u64, Vec<Value>) {
        let inventory = reader_books.clone();
        let sent_meta = Arc::new(Mutex::new(Vec::new()));
        let sent_meta_c = sent_meta.clone();
        let booklist_count = Arc::new(Mutex::new(None));
        let booklist_count_c = booklist_count.clone();

        let client = thread::spawn(move || {
            let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut reader = BufReader::new(stream);
            loop {
                let (code, body) = read_wireless_frame(&mut reader);
                match code {
                    9 => write_wireless_frame(
                        reader.get_mut(),
                        0,
                        json!({
                            "versionOK": true,
                            "canStreamBooks": true,
                            "canStreamMetadata": true,
                            "canReceiveBookBinary": true,
                            "canDeleteMultipleBooks": true,
                            "maxBookContentPacketLen": 65536,
                            "deviceName": "Cover Reader",
                            "acceptedExtensions": ["txt"],
                            "canUseCachedMetadata": false,
                            "canSendOkToSendbook": true,
                            "canAcceptLibraryInfo": false,
                            "coverHeight": 160
                        }),
                    ),
                    3 => write_wireless_frame(reader.get_mut(), 0, json!({"device_info": {}})),
                    1 => write_wireless_frame(reader.get_mut(), 0, json!({})),
                    6 => {
                        let books = inventory.lock().unwrap().clone();
                        write_wireless_frame(reader.get_mut(), 0, json!({"count": books.len()}));
                        for book in books {
                            write_wireless_frame(reader.get_mut(), 0, book);
                        }
                    }
                    7 => {
                        *booklist_count_c.lock().unwrap() = body["count"].as_u64();
                    }
                    16 => {
                        let data = body["data"].clone();
                        if let Some(lpath) = data["lpath"].as_str() {
                            let mut books = inventory.lock().unwrap();
                            if let Some(slot) = books.iter_mut().find(|b| b["lpath"] == lpath) {
                                *slot = data.clone();
                            }
                        }
                        sent_meta_c.lock().unwrap().push(data);
                    }
                    12 => {
                        if body["ejecting"] == true {
                            break;
                        }
                        write_wireless_frame(reader.get_mut(), 0, json!({}));
                    }
                    other => panic!("unexpected opcode {other}: {body}"),
                }
            }
        });

        match server.events.recv_timeout(Duration::from_secs(20)).unwrap() {
            Event::Connected { .. } => {}
            other => panic!("expected Connected, got {other:?}"),
        }
        server.connection.eject().unwrap();
        client.join().unwrap();
        match server.events.recv_timeout(Duration::from_secs(20)).unwrap() {
            Event::Disconnected(_) => {}
            other => panic!("expected Disconnected, got {other:?}"),
        }
        let count = booklist_count.lock().unwrap().unwrap();
        let meta = sent_meta.lock().unwrap().clone();
        (count, meta)
    };

    // Session 1: both stale thumbnails are updated once (small -> [60, 80, ...], corrupt -> null)
    let (count1, sent1) = run_session();
    assert_eq!(count1, 2);
    assert_eq!(sent1.len(), 2);
    let small_sent = sent1.iter().find(|m| m["lpath"] == "small.txt").unwrap();
    assert_eq!(small_sent["thumbnail"][0], 60);
    assert_eq!(small_sent["thumbnail"][1], 80);
    let corrupt_sent = sent1.iter().find(|m| m["lpath"] == "corrupt.txt").unwrap();
    assert_eq!(corrupt_sent.get("thumbnail"), Some(&Value::Null));

    // Session 2: reconnect with those exact records -> neither book should re-send!
    let (count2, sent2) = run_session();
    assert_eq!(count2, 0, "expected 0 updates on reconnect, got {sent2:?}");
    assert!(sent2.is_empty());
}

#[test]
fn wireless_on_connect_zero_count_and_resolve_new_books_update_device_collections() {
    let child = "BINDERY_TRANSFER_WIRELESS_ON_CONNECT_COLLECTIONS_CHILD";
    if std::env::var_os(child).is_none() {
        let cfg = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "wireless_on_connect_zero_count_and_resolve_new_books_update_device_collections",
                "--nocapture",
            ])
            .env(child, "1")
            .env("BINDERY_CONFIG_DIRECTORY", cfg.path())
            .env("CALIBRE_CACHE_DIRECTORY", cache.path())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let cfg = std::path::PathBuf::from(std::env::var_os("BINDERY_CONFIG_DIRECTORY").unwrap());
    fs::write(
        cfg.join("global.py.json"),
        serde_json::to_vec(&json!({"manage_device_metadata": "on_connect"})).unwrap(),
    )
    .unwrap();
    fs::write(
        cfg.join(wireless::preferences::FILE),
        serde_json::to_vec(&json!({
            "extra_customization": [
                false, "", "", "", false, "9090", false, "",
                "tags, aba:AllBooks", "", false, "", true, "75", false, "", "", true
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    let id_a = add_txt_book(
        &lib,
        dir.path(),
        "a.txt",
        "book a",
        BTreeMap::from([
            ("title".into(), "Book A".into()),
            ("authors".into(), "Author A".into()),
            ("tags".into(), "FreshTag".into()),
        ]),
    );
    let meta_a = bindery_catalogue::metadata(&lib, id_a).unwrap();
    let uuid_a = meta_a["uuid"].as_str().unwrap().to_owned();
    let lm_a = meta_a["last_modified"].as_str().unwrap().replace(' ', "T");
    let sideload_bytes: &'static [u8] = include_bytes!("../../formats/tests/fixtures/harbour.epub");

    let server = Wireless::start(
        Options {
            bind: Ipv4Addr::LOCALHOST,
            port: 0,
            password: String::new(),
            library: LibraryIdentity {
                name: "OnConnectLib".into(),
                uuid: folder::library_uuid(&lib).unwrap(),
                root: Some(lib.clone()),
                custom_fields: Default::default(),
            },
        },
        Arc::new(|| {}),
    )
    .unwrap();
    let port = server.port;

    let run_session = |include_sideload: bool| -> (BTreeMap<String, Vec<String>>, Vec<Value>) {
        let uuid_a = uuid_a.clone();
        let lm_a = lm_a.clone();
        let booklists: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let booklists_client = booklists.clone();

        let client = thread::spawn(move || {
            let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut reader = BufReader::new(stream);
            loop {
                let (code, body) = read_wireless_frame(&mut reader);
                match code {
                    9 => write_wireless_frame(
                        reader.get_mut(),
                        0,
                        json!({
                            "versionOK": true,
                            "canStreamBooks": true,
                            "canStreamMetadata": true,
                            "canReceiveBookBinary": true,
                            "canDeleteMultipleBooks": true,
                            "maxBookContentPacketLen": 65536,
                            "deviceName": "OnConnect Reader",
                            "acceptedExtensions": ["txt", "epub"],
                            "canUseCachedMetadata": false,
                            "canSendOkToSendbook": true,
                            "canAcceptLibraryInfo": false
                        }),
                    ),
                    3 => write_wireless_frame(reader.get_mut(), 0, json!({"device_info": {}})),
                    1 => write_wireless_frame(reader.get_mut(), 0, json!({})),
                    6 => {
                        let count = if include_sideload { 2 } else { 1 };
                        write_wireless_frame(reader.get_mut(), 0, json!({"count": count}));
                        // Current book (matching last_modified => zero metadata updates)
                        // with stale device_collections that on_connect must rebuild.
                        write_wireless_frame(
                            reader.get_mut(),
                            0,
                            json!({
                                "title": "Book A",
                                "authors": ["Author A"],
                                "tags": ["FreshTag"],
                                "lpath": "a.txt",
                                "device_collections": ["StaleTag"],
                                "uuid": uuid_a,
                                "size": 6,
                                "last_modified": lm_a
                            }),
                        );
                        if include_sideload {
                            write_wireless_frame(
                                reader.get_mut(),
                                0,
                                json!({
                                    "title": "Unknown",
                                    "authors": ["Unknown"],
                                    "tags": ["SideTag"],
                                    "lpath": "sideload.epub",
                                    "device_collections": ["StaleSide"],
                                    "size": sideload_bytes.len(),
                                    "_new_book_": true
                                }),
                            );
                        }
                    }
                    14 => {
                        assert_eq!(body["lpath"], "sideload.epub");
                        write_wireless_frame(
                            reader.get_mut(),
                            0,
                            json!({"fileLength": sideload_bytes.len()}),
                        );
                        reader.get_mut().write_all(sideload_bytes).unwrap();
                    }
                    7 => booklists_client.lock().unwrap().push(body),
                    16 => {}
                    12 => {
                        if body["ejecting"] == true {
                            break;
                        }
                        write_wireless_frame(reader.get_mut(), 0, json!({}));
                    }
                    other => panic!("unexpected opcode {other}: {body}"),
                }
            }
        });

        let by_path = match server.events.recv_timeout(Duration::from_secs(20)).unwrap() {
            Event::Connected { books, .. } => books
                .into_iter()
                .map(|b| (b.path, b.collections))
                .collect::<BTreeMap<_, _>>(),
            other => panic!("expected Connected, got {other:?}"),
        };
        server.connection.eject().unwrap();
        client.join().unwrap();
        match server.events.recv_timeout(Duration::from_secs(20)).unwrap() {
            Event::Disconnected(_) => {}
            other => panic!("expected Disconnected, got {other:?}"),
        }
        let sent = booklists.lock().unwrap().clone();
        (by_path, sent)
    };

    // Session 1: zero-count SEND_BOOKLISTS in on_connect mode rebuilds device_collections
    // for all non-empty-lpath books (including aba:AllBooks).
    let (books1, sent1) = run_session(false);
    assert_eq!(sent1.len(), 1);
    assert_eq!(sent1[0]["count"], 0);
    assert_eq!(books1["a.txt"], vec!["AllBooks", "FreshTag"]);

    // Session 2: resolve_new_books sends SEND_BOOKLISTS with sent_sideloads=true and
    // synchronize has zero updates, so resolve_new_books itself must rebuild
    // device_collections across the entire inventory.
    let (books2, sent2) = run_session(true);
    assert_eq!(sent2.len(), 1);
    assert_eq!(sent2[0]["count"], 1);
    assert_eq!(books2["a.txt"], vec!["AllBooks", "FreshTag"]);
    assert!(books2["sideload.epub"].contains(&"AllBooks".to_string()));
    assert!(!books2["sideload.epub"].contains(&"StaleSide".to_string()));
}

#[test]
fn wireless_metadata_only_bind_pref_and_xteink_nested_dir_casing() {
    let child = "BINDERY_TRANSFER_REGRESSION_AUDIT_CHILD";
    if std::env::var_os(child).is_none() {
        let cfg = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "wireless_metadata_only_bind_pref_and_xteink_nested_dir_casing",
                "--nocapture",
            ])
            .env(child, "1")
            .env("BINDERY_CONFIG_DIRECTORY", cfg.path())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let cfg = std::path::PathBuf::from(std::env::var_os("BINDERY_CONFIG_DIRECTORY").unwrap());
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    bindery_catalogue::create(&lib).unwrap();
    bindery_catalogue::custom::create(&lib, "shelf", "Shelf", "text", false, json!({})).unwrap();

    // 1. TransferBook::from_wireless_metadata works when no local format is present on disk.
    let id = add_txt_book(
        &lib,
        dir.path(),
        "book.txt",
        "body",
        BTreeMap::from([
            ("title".into(), "Metadata Only".into()),
            ("authors".into(), "Ada".into()),
            ("#shelf".into(), "Reading".into()),
        ]),
    );
    let meta = bindery_catalogue::metadata(&lib, id).unwrap();
    let book_dir = lib.join(meta["path"].as_str().unwrap());
    for entry in fs::read_dir(&book_dir).unwrap() {
        let p = entry.unwrap().path();
        if p.extension().and_then(|s| s.to_str()) == Some("txt") {
            fs::remove_file(p).unwrap();
        }
    }
    assert!(TransferBook::from_wireless_library(&lib, id, &["epub".into()]).is_err());
    let meta_only = TransferBook::from_wireless_metadata(&lib, id).unwrap();
    assert_eq!(meta_only.metadata["title"], "Metadata Only");
    assert_eq!(meta_only.metadata["uuid"], meta["uuid"]);
    assert_eq!(
        meta_only.metadata["user_metadata"]["#shelf"]["#value#"],
        "Reading"
    );
    assert!(meta_only.format.is_empty());

    // 1b. Wireless reconnect synchronize applies format-specific SMART_DEVICE_APP plugboards
    // even when the book's local format was removed from the library.
    let lib_db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
    lib_db
        .execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES ('plugboards', ?)",
            [json!({
                "epub": {"SMART_DEVICE_APP": [["SYNC: {title}", "title"]]}
            })
            .to_string()],
        )
        .unwrap();
    drop(lib_db);
    let server = Wireless::start(
        Options {
            bind: Ipv4Addr::LOCALHOST,
            port: 0,
            password: String::new(),
            library: LibraryIdentity {
                name: "SyncLib".into(),
                uuid: folder::library_uuid(&lib).unwrap(),
                root: Some(lib.clone()),
                custom_fields: serde_json::Map::new(),
            },
        },
        Arc::new(|| {}),
    )
    .unwrap();
    let sync_port = server.port;
    let book_uuid = meta["uuid"].as_str().unwrap().to_owned();
    let pushed_titles = Arc::new(Mutex::new(Vec::<String>::new()));
    let pushed_client = pushed_titles.clone();
    let sync_client = thread::spawn(move || {
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, sync_port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut reader = BufReader::new(stream);
        loop {
            let (op, body) = read_wireless_frame(&mut reader);
            match op {
                9 => write_wireless_frame(
                    reader.get_mut(),
                    0,
                    json!({
                        "versionOK": true,
                        "canStreamBooks": true,
                        "canStreamMetadata": true,
                        "canReceiveBookBinary": true,
                        "canDeleteMultipleBooks": true,
                        "maxBookContentPacketLen": 65536,
                        "deviceName": "Sync Reader",
                        "acceptedExtensions": ["epub"],
                        "canUseCachedMetadata": false,
                        "canSendOkToSendbook": true,
                        "canAcceptLibraryInfo": false
                    }),
                ),
                3 => write_wireless_frame(reader.get_mut(), 0, json!({"device_info": {}})),
                1 => write_wireless_frame(reader.get_mut(), 0, json!({})),
                6 => {
                    write_wireless_frame(reader.get_mut(), 0, json!({"count": 1}));
                    write_wireless_frame(
                        reader.get_mut(),
                        0,
                        json!({
                            "title": "Stale Title",
                            "authors": ["Ada"],
                            "lpath": "Metadata Only.epub",
                            "uuid": book_uuid,
                            "size": 4,
                            "last_modified": "2020-01-01T00:00:00+00:00"
                        }),
                    );
                }
                7 => {}
                16 => {
                    if let Some(title) = body["data"]["title"].as_str() {
                        pushed_client.lock().unwrap().push(title.to_owned());
                    }
                }
                12 => {
                    if body["ejecting"] == true {
                        break;
                    }
                    write_wireless_frame(reader.get_mut(), 0, json!({}));
                }
                other => panic!("unexpected opcode {other}: {body}"),
            }
        }
    });
    match server.events.recv_timeout(Duration::from_secs(20)).unwrap() {
        Event::Connected { books, .. } => {
            assert_eq!(books.len(), 1);
            assert_eq!(books[0].title, "SYNC: Metadata Only");
        }
        other => panic!("expected Connected, got {other:?}"),
    }
    server.connection.eject().unwrap();
    sync_client.join().unwrap();
    assert_eq!(*pushed_titles.lock().unwrap(), vec!["SYNC: Metadata Only"]);

    // 2. wireless::preferences::save_connection normalizes "0.0.0.0" to "" on disk.
    wireless::preferences::save_connection("secret", "9090", "0.0.0.0", false).unwrap();
    let saved: Value =
        serde_json::from_slice(&fs::read(cfg.join(wireless::preferences::FILE)).unwrap()).unwrap();
    assert_eq!(saved["extra_customization"][11], "");

    // 3. XTEINK nested directory check resolves FAT32 casing and rejects missing nested dirs.
    use std::sync::atomic::{AtomicBool, Ordering};
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let files: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::new(Mutex::new(BTreeMap::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let server_files = files.clone();
    let server_stop = stop.clone();
    listener.set_nonblocking(true).unwrap();
    let handle = thread::spawn(move || {
        while !server_stop.load(Ordering::Acquire) {
            let Ok((mut stream, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(5));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                continue;
            }
            let parts: Vec<&str> = request_line.split_whitespace().collect();
            if parts.len() < 2 {
                continue;
            }
            let method = parts[0];
            let target = parts[1];
            let mut content_len = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line == "\n" || line.is_empty() {
                    break;
                }
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; content_len];
            if content_len > 0 {
                reader.read_exact(&mut body).unwrap();
            }
            let respond = |s: &mut TcpStream, status: &str, payload: &[u8]| {
                let header = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = s.write_all(header.as_bytes());
                let _ = s.write_all(payload);
                let _ = s.flush();
            };
            if method == "GET" && target == "/status" {
                respond(
                    &mut stream,
                    "200 OK",
                    br#"{"type":"x4","isOk":true,"id":"MOCK-X4-NESTED"}"#,
                );
            } else if method == "GET" && target.starts_with("/list") {
                let dir_param = target
                    .split_once("dir=")
                    .map(|(_, d)| {
                        percent_encoding::percent_decode_str(d)
                            .decode_utf8_lossy()
                            .into_owned()
                    })
                    .unwrap_or_else(|| "/".into());
                let dir_norm = dir_param.trim_end_matches('/');
                let list = if dir_norm.is_empty() {
                    vec![json!({"name": "Books", "type": "dir"})]
                } else if dir_norm.eq_ignore_ascii_case("/Books") {
                    vec![json!({"name": "SciFi", "type": "dir"})]
                } else if dir_norm.eq_ignore_ascii_case("/Books/SciFi") {
                    server_files
                        .lock()
                        .unwrap()
                        .iter()
                        .filter_map(|(k, v)| {
                            k.strip_prefix("/Books/SciFi/")
                                .map(|name| json!({"name": name, "type": "file", "size": v.len()}))
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                respond(&mut stream, "200 OK", &serde_json::to_vec(&list).unwrap());
            } else if method == "POST" && target == "/edit" {
                let text = String::from_utf8_lossy(&body);
                let fname_start = text.find("filename=\"").unwrap() + 10;
                let fname_end = text[fname_start..].find('"').unwrap() + fname_start;
                let remote_path = text[fname_start..fname_end].to_owned();
                let data_start = text.find("\r\n\r\n").unwrap() + 4;
                let data_end = text.rfind("\r\n--").unwrap();
                server_files
                    .lock()
                    .unwrap()
                    .insert(remote_path, body[data_start..data_end].to_vec());
                respond(&mut stream, "200 OK", b"OK");
            } else if method == "GET" {
                let decoded = percent_encoding::percent_decode_str(target)
                    .decode_utf8_lossy()
                    .into_owned();
                if let Some(data) = server_files.lock().unwrap().get(&decoded).cloned() {
                    respond(&mut stream, "200 OK", &data);
                } else {
                    respond(&mut stream, "404 Not Found", b"");
                }
            }
        }
    });

    let session = xteink::Session::open(&format!("http://{addr}")).unwrap();
    let src = dir.path().join("dune.txt");
    fs::write(&src, "Nested X4 prose").unwrap();
    let book = TransferBook {
        file: src,
        metadata: json!({"title": "Dune", "authors": ["Frank"], "uuid": "uuid-nested"}),
        format: "txt".into(),
        plugboards: Value::Null,
        stored: Default::default(),
        template_fields: Default::default(),
    };
    assert!(session.send("/Books/Missing", &book).is_err());
    let uploaded = session.send("/books/scifi", &book).unwrap();
    assert_eq!(uploaded, "/Books/SciFi/Dune - Frank.txt");
    assert_eq!(
        files
            .lock()
            .unwrap()
            .get("/Books/SciFi/Dune - Frank.txt")
            .map(Vec::as_slice),
        Some(&b"Nested X4 prose"[..])
    );

    // Case-differing remote filename resolved via lookup must download the entry's real casing.
    let downloaded = dir.path().join("downloaded.txt");
    session
        .download("/Books/SciFi/dune - frank.txt", &downloaded)
        .unwrap();
    assert_eq!(fs::read_to_string(&downloaded).unwrap(), "Nested X4 prose");

    stop.store(true, Ordering::Release);
    handle.join().unwrap();
}
