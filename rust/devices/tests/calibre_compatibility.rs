//! Release-only integration tests. All writes target disposable libraries.
//! See rust/parity/README.md for the two stock calibre installations.
use bindery_catalogue as catalogue;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

struct Calibre {
    bin: PathBuf,
    config: PathBuf,
}

impl Calibre {
    fn new(variable: &str, config: PathBuf) -> Self {
        let bin = env::var_os(variable)
            .unwrap_or_else(|| panic!("Set {variable} to the directory containing calibredb"));
        fs::create_dir(&config).unwrap();
        Self {
            bin: bin.into(),
            config,
        }
    }

    fn run(&self, tool: &str, args: &[&str]) -> String {
        let command = self.bin.join(tool);
        let output = Command::new(&command)
            .env("CALIBRE_CONFIG_DIRECTORY", &self.config)
            .env("CALIBRE_OVERRIDE_LANG", "en")
            .args(args)
            .output()
            .unwrap_or_else(|e| panic!("{}: {e}", command.display()));
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "{} {args:?} failed: {stdout}\n{}",
            command.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        stdout.into_owned()
    }

    fn db(&self, library: &Path, args: &[&str]) -> String {
        let mut command = args.to_vec();
        command.extend(["--with-library", library.to_str().unwrap()]);
        self.run("calibredb", &command)
    }

    fn record(&self, library: &Path) -> Value {
        let data = self.db(
            library,
            &[
                "list",
                "--for-machine",
                "--fields",
                "title,authors,series,series_index,languages,tags,identifiers,uuid,formats,*shelf",
            ],
        );
        let mut books: Vec<Value> = serde_json::from_str(&data).unwrap();
        assert_eq!(books.len(), 1, "{data}");
        let mut book = books.pop().unwrap();
        // Paths change on title edits and rebuilds. Check the files themselves.
        let mut formats = Vec::new();
        for path in book["formats"].as_array().unwrap() {
            let file = Path::new(path.as_str().unwrap());
            assert!(file.starts_with(library));
            assert!(
                fs::read(file).unwrap() == contents(file),
                "Changed book file {}",
                file.display()
            );
            formats.push(file.extension().unwrap().to_str().unwrap());
        }
        formats.sort_unstable();
        assert_eq!(formats, ["epub", "txt"]);
        book.as_object_mut().unwrap().remove("formats");
        book["tags"]
            .as_array_mut()
            .unwrap()
            .sort_by_key(Value::to_string);
        book
    }
}

fn contents(file: &Path) -> &'static [u8] {
    match file.extension().and_then(|s| s.to_str()) {
        Some("txt") => b"Original text\n",
        Some("epub") => include_bytes!("../../formats/tests/fixtures/harbour.epub"),
        other => panic!("Unexpected format {other:?}"),
    }
}

fn database(library: &Path) -> Connection {
    Connection::open_with_flags(
        library.join("metadata.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap()
}

fn pragma(library: &Path, name: &str) -> i64 {
    database(library)
        .pragma_query_value(None, name, |row| row.get(0))
        .unwrap()
}

fn definitions(library: &Path) -> BTreeMap<String, String> {
    let db = database(library);
    let mut query = db
        .prepare(
            "SELECT type || ' ' || name, sql FROM sqlite_schema WHERE sql IS NOT NULL
             AND name NOT GLOB 'sqlite_*'
             AND name NOT IN (SELECT name FROM pragma_table_list WHERE type='shadow')",
        )
        .unwrap();
    query
        .query_map([], |row| {
            let sql: String = row.get(1)?;
            Ok((
                row.get(0)?,
                sql.split_whitespace().collect::<Vec<_>>().join(" "),
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

fn seed(source: &Calibre, root: &Path, library: &Path) -> Value {
    let txt = root.join("sample.txt");
    let epub = root.join("sample.epub");
    for file in [&txt, &epub] {
        fs::write(file, contents(file)).unwrap();
    }
    source.db(
        library,
        &[
            "add",
            "-t",
            "First title",
            "-a",
            "Ada North & 李 明",
            "-i",
            "9780306406157",
            "-s",
            "Saga",
            "-S",
            "2.125",
            "-l",
            "spa",
            "-T",
            "Solar,Light",
            txt.to_str().unwrap(),
        ],
    );
    source.db(library, &["add_format", "1", epub.to_str().unwrap()]);
    source.db(library, &["add_custom_column", "shelf", "Shelf", "text"]);
    source.db(library, &["set_custom", "shelf", "1", "Libro"]);
    let original = source.record(library);
    assert_eq!(original["*shelf"], "Libro");
    assert_eq!(original["series_index"], 2.125);
    assert!(uuid::Uuid::parse_str(original["uuid"].as_str().unwrap()).is_ok());
    original
}

// Only copy OPF and format files. calibre must reconstruct the custom column
// without access to the source database, preferences or its own backup writer.
fn recovery_copy(library: &Path, restored: &Path) {
    let books = catalogue::library::Library::open(library).unwrap().books;
    let book = &books[0];
    let dest = restored.join(&book.directory);
    fs::create_dir_all(&dest).unwrap();
    fs::copy(
        library.join(&book.directory).join("metadata.opf"),
        dest.join("metadata.opf"),
    )
    .unwrap();
    for format in &book.formats {
        let src = book.file(library, format).unwrap();
        fs::copy(&src, dest.join(src.file_name().unwrap())).unwrap();
    }
}

fn check_device(stock: &Calibre, library: &Path, device: &Path, uuid: &Value) {
    fs::create_dir(device).unwrap();
    let sent = bindery_devices::send_to_folder(device, library, 1).unwrap();
    // The device codec has no calibredb subcommand. Ask stock calibre to
    // decode and rewrite the actual cache, then reopen it through Bindery.
    let result = stock.run(
        "calibre-debug",
        &[
            "-c",
            r#"
import json, os, sys
from calibre.devices.usbms.books import Book
from calibre.ebooks.metadata.book.json_codec import JsonCodec
from calibre.devices.folder_device.driver import FOLDER_DEVICE
cache = os.path.join(sys.argv[1], FOLDER_DEVICE.METADATA_CACHE)
if not os.path.isfile(os.path.join(sys.argv[1], FOLDER_DEVICE.DRIVEINFO)):
    raise AssertionError("Missing drive info")
codec, books = JsonCodec(), []
with open(cache, 'rb') as f:
    codec.decode_from_file(f, books, Book, sys.argv[1] + os.sep)
book, = books
print(json.dumps([book.title, book.authors, book.languages, book.series, book.series_index,
                  sorted(book.tags), book.isbn, book.uuid, book.application_id, book.lpath]))
with open(cache, 'wb') as f:
    codec.encode_to_file(f, books)
"#,
            device.to_str().unwrap(),
        ],
    );
    assert_eq!(
        serde_json::from_str::<Value>(&result).unwrap(),
        json!([
            "El año de la luz",
            ["Ada North", "李 明"],
            ["spa"],
            "Saga",
            2.125,
            ["Light", "Solar"],
            "9780306406157",
            uuid,
            1,
            sent.path
        ])
    );
    assert!(device.join(&sent.path).is_file());
    let books = bindery_devices::folder_books(device).unwrap();
    assert_eq!(books.len(), 1);
    assert_eq!(books[0].uuid.as_deref(), uuid.as_str());
    assert_eq!(books[0].application_id, Some(1));
    assert_eq!(books[0].authors, ["Ada North", "李 明"]);
    assert_eq!(books[0].title, "El año de la luz");
}

// Restore from the note backup alone so a successful read of the live
// database cannot hide a stale backup or a lost resource link.
fn check_note_recovery(stock: &Calibre, library: &Path) {
    let run = |action: &str| {
        stock.run(
            "calibre-debug",
            &[
                "-c",
                r#"
import sys
from calibre.db.legacy import LibraryDatabase
db = LibraryDatabase(sys.argv[1]).new_api
author = db.get_item_id('authors', 'Ada North')
if sys.argv[2] == 'seed':
    resource = db.add_notes_resource(b'test data', 'note.txt')
    db.set_notes_for('authors', author, '<p>Old text</p>', 'Old text', (resource,))
elif sys.argv[2] == 'restore':
    errors = db.backend.restore_notes(lambda *args: None)
    if errors:
        raise AssertionError(errors)
else:
    note = db.notes_data_for('authors', author)
    if not note or len(note['resource_hashes']) != 1 or len(db.search_notes('revised')) != 1:
        raise AssertionError(note)
    resource = db.get_notes_resource(next(iter(note['resource_hashes'])))
    if resource['data'] != b'test data':
        raise AssertionError('Changed note attachment')
    print(note['doc'])
"#,
                library.to_str().unwrap(),
                action,
            ],
        )
    };
    run("seed");
    let doc = "<p>Revised café</p>";
    assert!(catalogue::notes::set(library, "authors", "Ada North", doc, None).unwrap());
    assert_eq!(run("read").trim(), doc);
    fs::rename(
        library.join(".calnotes/notes.db"),
        library.join("original-notes.db"),
    )
    .unwrap();
    run("restore");
    assert_eq!(run("read").trim(), doc);
}

fn round_trip(source_bin: &str, version: i64) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let library = root.join("Source library");
    let restored = root.join("Recovered library");
    let source = Calibre::new(source_bin, root.join("writer"));
    if version == 28 {
        // Compare the fresh databases before either application adds custom columns.
        source.db(&library, &["list", "--for-machine"]);
        let fresh = root.join("Bindery library");
        catalogue::create(&fresh).unwrap();
        assert_eq!(pragma(&fresh, "user_version"), version);
        assert_eq!(
            pragma(&fresh, "application_id"),
            pragma(&library, "application_id")
        );
        let mut actual = definitions(&fresh);
        for (name, expected) in definitions(&library) {
            assert_eq!(actual.remove(&name), Some(expected), "Schema object {name}");
        }
        assert!(
            actual.is_empty(),
            "Unexpected schema objects: {:?}",
            actual.keys()
        );
    }
    let mut expected = seed(&source, root, &library);
    assert_eq!(pragma(&library, "user_version"), version);
    let stock = Calibre::new("CALIBRE_CURRENT_BIN", root.join("reader"));
    let before = catalogue::metadata(&library, 1).unwrap();
    assert_eq!(pragma(&library, "user_version"), 28);
    assert_eq!(before["uuid"], expected["uuid"]);
    assert_eq!(before["title"], "First title");
    expected["title"] = json!("El año de la luz");
    let fields = [("title".to_owned(), "El año de la luz".to_owned())].into();
    catalogue::edit(&library, 1, &fields, None).unwrap();
    assert_eq!(catalogue::backup_metadata(&library, true).unwrap().len(), 1);
    recovery_copy(&library, &restored);
    assert_eq!(stock.record(&library), expected);
    stock.db(&restored, &["restore_database", "--really-do-it"]);
    assert_eq!(stock.record(&restored), expected);
    if version == 26 {
        // The release that created this library must still be able to read it.
        assert_eq!(source.record(&library), expected);
        assert_eq!(pragma(&library, "user_version"), 28);
    }
    check_device(&stock, &library, &root.join("Device"), &expected["uuid"]);
    source.db(
        &library,
        &["set_metadata", "1", "--field", "publisher:Back in calibre"],
    );
    assert_eq!(
        catalogue::metadata(&library, 1).unwrap()["publisher"],
        "Back in calibre"
    );
    assert_eq!(stock.record(&library), expected);
    check_note_recovery(&stock, &library);
}

#[test]
#[ignore = "requires stock calibre 8.16.2 and 9.21"]
fn legacy_library() {
    round_trip("CALIBRE_LEGACY_BIN", 26);
}

#[test]
#[ignore = "requires stock calibre 9.21"]
fn current_library() {
    round_trip("CALIBRE_CURRENT_BIN", 28);
}

#[test]
#[ignore = "requires stock calibre 9.21"]
fn template_results_and_errors() {
    let dir = tempfile::tempdir().unwrap();
    let stock = Calibre::new("CALIBRE_CURRENT_BIN", dir.path().join("templates"));
    let templates = include_str!("fixtures/calibre-templates.txt");
    let results = stock.run(
        "calibre-debug",
        &[
            "-c",
            r#"
import json, sys
from calibre.utils.formatter import EvalFormatter
fmt = EvalFormatter()
print(json.dumps([fmt.safe_format(t, {}, 'ERROR', None) for t in sys.argv[1].splitlines()]))
"#,
            templates,
        ],
    );
    let expected: Vec<String> = serde_json::from_str(&results).unwrap();
    assert_eq!(expected.len(), templates.lines().count());
    let ctx = catalogue::template::Context {
        metadata: &Value::Null,
        field: &|_| Ok(String::new()),
        stored: None,
    };
    for (template, reference) in templates.lines().zip(expected) {
        let actual = ctx.render(template);
        if reference.starts_with("ERROR") {
            assert!(
                actual.is_err(),
                "{template}: expected rejection, got {actual:?}"
            );
        } else {
            assert_eq!(actual.unwrap(), reference, "{template}");
        }
    }
}

/// Compare every built-in driver with a clean stock installation. The USB
/// cases use synthetic descriptors and strings. Sony's Linux node probe
/// requires real hardware and is deliberately kept out of the string tests.
#[test]
#[ignore = "requires stock calibre 9.21"]
fn built_in_device_drivers() {
    use bindery_devices::{DRIVERS, TransferBook, folder::Profile};

    let dir = tempfile::tempdir().unwrap();
    let stock = Calibre::new("CALIBRE_CURRENT_BIN", dir.path().join("drivers"));
    let mtp_ids = stock.run("calibre-debug", &["-c", "from calibre_extensions import libmtp; import json; print(json.dumps(sorted(set(libmtp.known_devices()))))"]);
    assert_eq!(
        serde_json::from_str::<Vec<(u16, u16)>>(&mtp_ids).unwrap(),
        serde_json::from_str::<Vec<(u16, u16, u32)>>(include_str!("../data/mtp_ids.json"))
            .unwrap()
            .into_iter()
            .map(|(vendor, product, _)| (vendor, product))
            .collect::<Vec<_>>()
    );
    // calibre-debug -c executes in a function. Share one namespace between
    // the reference helpers and their imports.
    let results = stock.run(
        "calibre-debug",
        &[
            "-c",
            "import sys; exec(sys.argv[1], {})",
            r#"
from datetime import datetime, timezone
from calibre.customize.builtins import plugins
from calibre.devices.interface import DevicePlugin
from calibre.devices.usbms.driver import USBMS
from calibre.ebooks.metadata.book.base import Metadata
from calibre.customize.ui import is_disabled
import json


def seq(x):
    return list(x) if isinstance(x, (list, tuple)) else [x]


def usb_cases(a):
    # Exercise calibre's descriptor filter independently of live hardware.
    a.can_handle = a.can_handle_windows = lambda *args, **kwargs: True
    vendors = a.VENDOR_ID
    if not isinstance(vendors, dict):
        vendors = {v: {p: a.BCD for p in seq(a.PRODUCT_ID)} for v in seq(vendors)}
    cases = set()
    for v, products in vendors.items():
        for p, revisions in products.items():
            for b in [0, 65535, *(revisions or [])]:
                cases.add((v, p, b))
            b = next(iter(revisions or [0]))
            cases.update([(65535, p, b), (v, 65535, b)])
    return [
        (v, p, b, DevicePlugin.is_usb_connected(a, [(v, p, b, "", "", "")])[0])
        for v, p, b in sorted(cases)
    ]


def describe(c):
    a = c(None)
    name = c.__name__
    d = dict(
        name=c.name,
        platforms=c.supported_platforms,
        vendor=c.VENDOR_ID,
        product=c.PRODUCT_ID,
        bcd=c.BCD,
        enabled=not is_disabled(c),
    )
    d["class"] = c.__module__ + "." + name
    d["models"] = [x.settings_key for x in c.model_metadata()]
    d["transport"] = {
        "FOLDER_DEVICE_FOR_CONFIG": "folder",
        "SMART_DEVICE_APP": "wireless",
        "MTP_DEVICE": "MTP",
    }.get(name, "USB mass storage")
    if not issubclass(c, USBMS):
        return d
    if name != "FOLDER_DEVICE_FOR_CONFIG":
        # PRST1.can_handle actually enumerates Linux device nodes.
        if name != "PRST1":
            strings = [
                ("", "", ""),
                ("", "", "1.00"),
                ("Other", "Product", "1.00"),
                ("Linux 2.6.28 with pxa3xx_u2d", "Seleucia Disk", ""),
                ("philips", "Philips d", ""),
                ("", "ShineBook", ""),
                ("Elonex", "eBook", ""),
                ("Other", "Cybook Orizon", ""),
            ]
            strings.extend(
                ("Bookeen", product, "")
                for product in [
                    "Cybook Gen3",
                    "Cybook Opus",
                    "Cybook Orizon",
                    "Cybook",
                    "Lev",
                    "Nolimbook",
                    "Letto",
                    "Nolim",
                    "Saga",
                    "NolimbookXL",
                ]
            )
            d["strings"] = [(m, p, s, a.can_handle((0, 0, 0, m, p, s))) for m, p, s in strings]
        d["usb"] = usb_cases(a)
    if name == "ANDROID":
        a.post_open_callback()
    from calibre.devices.folder_device.driver import FOLDER_DEVICE
    runtime = FOLDER_DEVICE if name == 'FOLDER_DEVICE_FOR_CONFIG' else c
    d['runtime_files'] = [runtime.METADATA_CACHE, runtime.DRIVEINFO]
    # With no hardware present simulate two ordered disks, the first
    # containing the Kobo database. Platform-specific code runs on all hosts.
    if name == "KOBOTOUCH":
        a.is_main_drive = lambda path: path == 'C:'
    d['drive_order'] = [
        a.linux_swap_drives(['disk1','disk2'])[0] == 'disk2',
        a.osx_sort_names(dict(main='disk1',carda='disk2'))['main'] == 'disk2',
        a.windows_sort_drives(dict(main='C:',carda='D:'))['main'] == 'D:',
    ]
    p = d["profile"] = dict(
        formats=c.FORMATS,
        gui_name=a.get_gui_name(),
        cache=c.METADATA_CACHE,
        delete_exts=c.DELETE_EXTS,
        subdirs=bool(c.SUPPORTS_SUB_DIRS and c.SUPPORTS_SUB_DIRS_DEFAULT),
        supports_subdirs=c.SUPPORTS_SUB_DIRS,
        recursive=bool(c.SUPPORTS_SUB_DIRS or c.SUPPORTS_SUB_DIRS_FOR_SCAN),
        scan_root=c.SCAN_FROM_ROOT,
        template=a.save_template(),
        config=name,
    )
    for k in ["main", "carda", "cardb"]:
        for upload in [True, False]:
            key = ("" if upload else "scan_") + k.replace("card", "card_")
            p[key] = seq(getattr(a, "get_" + k + "_ebook_dir")(upload))
    if name == "KOBOTOUCH":
        from types import SimpleNamespace
        d["device_names"] = []
        for pid in c.PRODUCT_ID:
            models = ["", "390", "391", "393", "690", "691", "693"] if pid == 0x4237 else [""]
            for model in models:
                probe = c(None)
                probe.gui_name = p["gui_name"]
                probe.detected_device = SimpleNamespace(idProduct=pid)
                probe.get_device_model_id = lambda: model
                d["device_names"].append([pid, model, probe.set_device_name(), probe.detected_product_id()])
        c.gui_name = p["gui_name"]
    d["paths"] = {}
    for title in [
        "River Song",
        "Lumière: Tea & Échos?",
        "CON",
        "Book #1% (Original)",
        "_A",
        "Tagged",
        "Periodical",
        "Nested",
        "Leading dot",
        ".Hidden",
        "trailing. ",
        "A" * 260,
        "Málaga 東京 — Αθήνα",
        "A/B" + chr(92) + "C:D*E?F",
        "First... Last",
        "NUL.txt",
    ]:
        mi = Metadata(title, ["Ada North", "John West"])
        mi.author_sort = "North, Ada & West, John"
        mi.application_id = mi.id = 42
        mi.tags = {
            "Tagged": ["/Comics/Science"],
            "Periodical": ["News"],
            "Nested": ["/A & B/Vol. 1"],
            "Leading dot": ["/.././Books"],
        }.get(title, [])
        mi.pubdate = datetime(2020, 5, 9, tzinfo=timezone.utc)
        d["paths"][title] = [mi.tags, {
            fmt: a.create_upload_path("/mnt", mi, "book." + fmt, create_dirs=False).removeprefix("/mnt/")
            for fmt in sorted({"epub", *(f.lower() for f in c.FORMATS)})
        }]
    return d


print(
    json.dumps(
        {c.__name__: describe(c) for c in plugins if issubclass(c, DevicePlugin)},
        sort_keys=True,
    )
)
"#,
        ],
    );
    let mut expected: std::collections::BTreeMap<String, Value> =
        serde_json::from_str(results.trim()).unwrap();
    let folder = Profile::folder();
    for driver in DRIVERS.iter() {
        let class = driver.class.rsplit('.').next().unwrap();
        let mut reference = expected
            .remove(class)
            .unwrap_or_else(|| panic!("Unexpected driver {class}"));
        // Linux calibre loads the Unix backend. The Rust registry also
        // includes calibre.devices.mtp.windows.driver's platform.
        if class == "MTP_DEVICE" {
            reference["platforms"]
                .as_array_mut()
                .unwrap()
                .push(json!("windows"));
        }
        let actual = serde_json::to_value(driver).unwrap();
        for key in [
            "class",
            "name",
            "platforms",
            "models",
            "enabled",
            "vendor",
            "product",
            "bcd",
            "transport",
        ] {
            assert_eq!(actual[key], reference[key], "{class} {key}");
        }
        if driver.transport == "USB mass storage" {
            if class != "PRST1" {
                let strings: Vec<(String, String, String, bool)> =
                    serde_json::from_value(reference["strings"].take()).unwrap();
                for (maker, product, serial, matches) in strings {
                    assert_eq!(
                        driver.matches_usb_strings(&maker, &product, &serial),
                        matches,
                        "{class} {maker:?} {product:?} {serial:?}"
                    );
                }
            }
            let cases: Vec<(u16, u16, u16, bool)> =
                serde_json::from_value(reference["usb"].take()).unwrap();
            assert!(!cases.is_empty(), "{class}");
            for (vendor, product, revision, matches) in cases {
                assert_eq!(
                    driver.candidate(vendor, product, revision),
                    matches,
                    "{class} {vendor:04x}:{product:04x} rev {revision:04x}"
                );
            }
        }
        let profile = if driver.transport == "folder" {
            Some(&folder)
        } else {
            driver.profile.as_ref()
        };
        assert_eq!(
            profile.is_some(),
            reference["profile"].is_object(),
            "{class}"
        );
        let Some(profile) = profile else { continue };
        assert_eq!(
            reference["runtime_files"],
            json!([profile.mounted_cache(), profile.drive_info_names().0]),
            "{class} runtime files"
        );
        if profile.config == "KOBOTOUCH" {
            let names: Vec<(u16, String, String, u16)> =
                serde_json::from_value(reference["device_names"].take()).unwrap();
            let root = tempfile::tempdir().unwrap();
            let kobo = root.path().join(".kobo");
            fs::create_dir(&kobo).unwrap();
            for (product, model, expected, css_pid) in names {
                let mut device = profile.clone();
                device.apply_usb_revision(product, 0);
                fs::write(
                    kobo.join("version"),
                    format!("serial,build,version,{model}"),
                )
                .unwrap();
                assert_eq!(
                    bindery_devices::kobo_send::effective_product(product, Some(root.path())),
                    css_pid,
                    "Kobo CSS product {product:x} {model}"
                );
                assert_eq!(
                    device.mounted_name(Some(root.path())),
                    expected,
                    "{product:x} {model}"
                );
            }
        }
        let swaps = ["linux", "macos", "windows"].map(|os| {
            profile
                .swap_storage(os, (0, 0, 0), &Value::Null)
                .unwrap_or(false)
        });
        assert_eq!(
            reference["drive_order"],
            json!(swaps),
            "{class} volume order"
        );
        let fields = serde_json::to_value(profile).unwrap();
        for (key, value) in reference["profile"].as_object().unwrap() {
            assert_eq!(&fields[key], value, "{class} {key}");
        }
        for (title, case) in reference["paths"].as_object().unwrap() {
            for (format, path) in case[1].as_object().unwrap() {
                let book = TransferBook {
                    file: format!("book.{format}").into(),
                    stored: Default::default(),
                    plugboards: Value::Null,
                    template_fields: Default::default(),
                    format: format.clone(),
                    metadata: json!({"title":title,"authors":["Ada North","John West"],
                    "author_sort":"North, Ada & West, John","application_id":42,"tags":case[0],"pubdate":"2020-05-09T00:00:00Z"}),
                };
                assert_eq!(
                    profile
                        .book_name_in(&book, &Value::Null, std::path::Path::new("/mnt"))
                        .unwrap(),
                    // Keep Windows device names safe even when stock Linux
                    // emits a path that cannot be represented on FAT.
                    path.as_str().unwrap().replace("NUL.txt", "NUL_.txt"),
                    "{class} {title} {format}"
                );
            }
        }
    }
    assert!(expected.is_empty(), "Missing drivers {:?}", expected.keys());
}

/// The two protocol drivers do not inherit USBMS. Exercise their own path
/// functions without opening a socket or depending on attached hardware.
#[test]
#[ignore = "requires stock calibre 9.21"]
fn protocol_upload_paths() {
    use bindery_devices::{TransferBook, mtp, wireless};
    let dir = tempfile::tempdir().unwrap();
    let stock = Calibre::new("CALIBRE_CURRENT_BIN", dir.path().join("protocols"));
    let results = stock.run("calibre-debug", &["-c","import sys; exec(sys.argv[1], {})",r#"
from calibre.devices.smart_device_app.driver import SMART_DEVICE_APP
from calibre.devices.mtp.driver import MTP_DEVICE
from calibre.ebooks.metadata.book.base import Metadata
from datetime import datetime, timezone
from types import SimpleNamespace
import json

wireless = SMART_DEVICE_APP(None)
wireless._debug = lambda *args: None
wireless.client_wants_uuid_file_names = False
mtp = MTP_DEVICE(None)
for fmt in ['epub','mobi','pdf','azw3','kfx','cbz','fb2','txt','docx','kepub']:
    for template in ['{author_sort}/{title} - {authors}', '{title}', '{authors}/{title}/{id}']:
        mtp.get_pref = lambda key: template
        wireless.save_template = lambda: template
        for title in ['Simple', '.Hidden', 'A'*260, 'A/B+Hot: epub', 'First... Last', 'Málaga 東京 — Αθήνα', 'Tagged', 'News', 'Mixed']:
            mi = Metadata(title, ['Ada North','John West'])
            mi.author_sort = 'North, Ada & West, John'
            mi.id = mi.application_id = 42
            mi.tags = {'Tagged':['/Poetry/Modern'], 'News':['News'], 'Mixed':['/Dates','News']}.get(title, [])
            mi.pubdate = datetime(2020,5,9,tzinfo=timezone.utc)
            filename = 'book.' + fmt
            for prefix in ['', 'Books', 'Reader/My Books']:
                result = mtp.create_upload_path(prefix, mi, filename, {})
                print(json.dumps([fmt, template, title, mi.tags, prefix, '/'.join(result)]))
            for use in (True, False):
                wireless.settings = lambda: SimpleNamespace(extra_customization=[False]*30, use_subdirs=use)
                for reserve in [0,40,90]:
                    wireless.exts_path_lengths = {fmt:reserve}
                    print(json.dumps([fmt, template, title, mi.tags, [use,reserve], wireless._create_upload_path(mi, filename)]))
"#]);
    let mut count = 0;
    for row in results.lines() {
        let (format, template, title, tags, options, expected): (
            String,
            String,
            String,
            Vec<String>,
            Value,
            String,
        ) = serde_json::from_str(row).unwrap();
        let book = TransferBook {
            file: format!("book.{format}").into(),
            format,
            metadata: json!({"title":title,"authors":["Ada North","John West"],"author_sort":"North, Ada & West, John","application_id":42,"tags":tags,"pubdate":"2020-05-09T00:00:00Z"}),
            stored: Default::default(),
            template_fields: Default::default(),
            plugboards: Value::Null,
        };
        let path = if let Some(prefix) = options.as_str() {
            let mut dirs: Vec<_> = prefix
                .split('/')
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            dirs.extend(
                mtp::upload_parts(&book, &json!({"send_template":template}), &dirs).unwrap(),
            );
            dirs.join("/")
        } else {
            wireless::upload_path(
                &book,
                &template,
                options[0].as_bool().unwrap(),
                options[1].as_u64().unwrap() as usize,
            )
            .unwrap()
        };
        assert_eq!(path, expected, "{row}");
        count += 1;
    }
    assert_eq!(count, 2430);
}
