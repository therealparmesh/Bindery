use bindery_catalogue::{
    Import, add, add_checked, add_unless_same_title, attach_format, backup_metadata, backup_opf,
    catalog, check, create, custom, data_files, default_author_sort, edit, export, full_text,
    library::Library, metadata, plugboard, recovery, remove, remove_format, removed,
    removed_formats, restore_book, restore_format, same_title_editions, saved, template,
    title_sort, update_duplicate_with_status,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

fn local_iso(instant: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(instant)
        .unwrap()
        .with_timezone(&chrono::Local)
        .to_rfc3339()
}

fn new_library() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    create(&lib).unwrap();
    (dir, lib)
}

fn fields(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn import(title: &str, authors: &[&str], extra: &[(&str, &str)]) -> Import {
    Import {
        title: title.into(),
        authors: authors.iter().map(|s| (*s).to_owned()).collect(),
        fields: fields(extra),
        cover: None,
    }
}

fn add_txt(root: &Path, dir: &Path, name: &str, body: &str, mi: Import) -> i64 {
    let file = dir.join(name);
    fs::write(&file, body).unwrap();
    add(root, &file, &mi).unwrap()
}

fn matching_ids(lib: &Library, query: &str) -> Vec<i64> {
    let s = lib.search_checked(query).unwrap();
    lib.books
        .iter()
        .filter(|b| s.matches(b))
        .map(|b| b.id)
        .collect()
}

fn run_with_isolated_config(test_name: &str, child_env: &str) -> bool {
    if std::env::var_os(child_env).is_some() {
        return false;
    }
    let cfg = tempfile::tempdir().unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test_name, "--nocapture"])
        .env(child_env, "1")
        .env("BINDERY_CONFIG_DIRECTORY", cfg.path())
        .env_remove("CALIBRE_CONFIG_DIRECTORY")
        .env_remove("CALIBRE_OVERRIDE_LANG")
        .status()
        .unwrap();
    assert!(status.success(), "isolated child test {test_name} failed");
    true
}

#[test]
fn create_rejects_non_empty_directory_and_opens_clean_empty_library() {
    let dir = tempfile::tempdir().unwrap();
    let non_empty = dir.path().join("NotEmpty");
    fs::create_dir_all(&non_empty).unwrap();
    fs::write(non_empty.join("stray.txt"), "x").unwrap();
    assert!(create(&non_empty).is_err());

    let empty = dir.path().join("EmptyLib");
    fs::create_dir_all(empty.join(".DS_Store")).unwrap();
    assert!(create(&empty).is_err());
    fs::remove_dir(empty.join(".DS_Store")).unwrap();
    fs::write(empty.join(".DS_Store"), b"Finder view").unwrap();
    create(&empty).unwrap();
    assert_eq!(fs::read(empty.join(".DS_Store")).unwrap(), b"Finder view");
    let lib = Library::open(&empty).unwrap();
    assert!(lib.books.is_empty());
}

#[test]
fn add_edit_preserves_uuid_and_moves_book_directory_cleanly() {
    let (dir, lib) = new_library();
    let id = add_txt(
        &lib,
        dir.path(),
        "book.txt",
        "Original text.",
        import("Old Title", &["Jane Doe"], &[("publisher", "Old Press")]),
    );
    let before = metadata(&lib, id).unwrap();
    let uuid = before["uuid"].as_str().unwrap().to_owned();
    let old_path = before["path"].as_str().unwrap().to_owned();

    edit(
        &lib,
        id,
        &fields(&[
            ("title", "Renamed Title"),
            ("authors", "Ada Lovelace & Grace Hopper"),
            ("publisher", "New Press"),
            ("tags", "History, Science"),
            ("rating", "4"),
            ("series", "Pioneers"),
            ("series_index", "3.5"),
            ("languages", "eng, fra"),
            ("identifiers", "isbn:9780156030304"),
            ("comments", "<p>A note.</p>"),
        ]),
        None,
    )
    .unwrap();

    let after = metadata(&lib, id).unwrap();
    assert_eq!(after["uuid"].as_str().unwrap(), uuid);
    assert_eq!(after["title"], "Renamed Title");
    assert_eq!(after["authors"], json!(["Ada Lovelace", "Grace Hopper"]));
    assert_eq!(after["publisher"], "New Press");
    assert_eq!(after["series"], "Pioneers");
    assert_eq!(after["series_index"], 3.5);
    assert_eq!(after["rating"], 4.0);
    assert!(after["identifiers"]["isbn"] == "9780156030304");
    assert_ne!(after["path"].as_str().unwrap(), old_path);
    assert!(!lib.join(&old_path).exists());
    assert!(!lib.join("Jane Doe").exists());
    assert!(bindery_catalogue::check::library(&lib).unwrap().is_empty());

    let opened = Library::open(&lib).unwrap();
    let book = &opened.books[0];
    let path = bindery_catalogue::library::format_file(
        &lib,
        &book.directory,
        &book.title,
        &book.formats[0],
    )
    .unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), "Original text.");
}

#[test]
fn duplicate_detection_and_update_duplicate_modes() {
    let (dir, lib) = new_library();
    let txt = dir.path().join("a.txt");
    let html = dir.path().join("a.html");
    fs::write(&txt, "First version").unwrap();
    fs::write(&html, "<html><body>Second format</body></html>").unwrap();

    let id1 = add(&lib, &txt, &import("Same Book", &["Author A"], &[])).unwrap();
    assert_eq!(same_title_editions(&lib, "Same Book").unwrap().len(), 1);
    assert_eq!(
        add_unless_same_title(&lib, &txt, &import("Same Book", &["Author A"], &[])).unwrap(),
        None
    );
    assert_eq!(
        add_checked(
            &lib,
            Some(&txt),
            &import("Same Book", &["Author A"], &[]),
            false
        )
        .unwrap(),
        None
    );
    let id2 = add_checked(
        &lib,
        Some(&txt),
        &import("Same Book", &["Author A"], &[]),
        true,
    )
    .unwrap()
    .unwrap();
    assert_ne!(id1, id2);

    // Attach missing format and test conflicting-format replace=false vs replace=true.
    let uuid1 = metadata(&lib, id1).unwrap()["uuid"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(update_duplicate_with_status(&lib, id1, &uuid1, &html, false, None).unwrap());
    let txt2 = dir.path().join("b.txt");
    fs::write(&txt2, "Second version").unwrap();
    assert!(!update_duplicate_with_status(&lib, id1, &uuid1, &txt2, false, None).unwrap());
    let opened = Library::open(&lib).unwrap();
    let b1 = opened.books.iter().find(|b| b.id == id1).unwrap();
    let fmts: BTreeSet<_> = b1.formats.iter().map(|f| f.name.as_str()).collect();
    assert!(fmts.contains("TXT") && fmts.contains("HTML"));
    let txt_fmt = b1.formats.iter().find(|f| f.name == "TXT").unwrap();
    assert_eq!(
        fs::read_to_string(b1.file(&lib, txt_fmt).unwrap()).unwrap(),
        "First version"
    );
    assert!(update_duplicate_with_status(&lib, id1, &uuid1, &txt2, true, None).unwrap());
    let opened = Library::open(&lib).unwrap();
    let b1 = opened.books.iter().find(|b| b.id == id1).unwrap();
    let txt_fmt = b1.formats.iter().find(|f| f.name == "TXT").unwrap();
    assert_eq!(
        fs::read_to_string(b1.file(&lib, txt_fmt).unwrap()).unwrap(),
        "Second version"
    );
}

#[test]
fn format_attach_remove_and_restore_roundtrip() {
    let (dir, lib) = new_library();
    let txt = dir.path().join("book.txt");
    let md = dir.path().join("book.md");
    fs::write(&txt, "TXT payload").unwrap();
    fs::write(&md, "# Markdown payload").unwrap();

    let id = add(&lib, &txt, &import("Format Test", &["Writer"], &[])).unwrap();
    attach_format(&lib, id, &md, false).unwrap();
    // Refuses overwrite when replace=false
    assert!(attach_format(&lib, id, &md, false).is_err());

    remove_format(&lib, id, "MD").unwrap();
    assert!(
        removed_formats(&lib)
            .unwrap()
            .contains(&(id, "MD".to_owned()))
    );
    restore_format(&lib, id, "MD").unwrap();
    assert!(!removed_formats(&lib).unwrap().iter().any(|(i, _)| *i == id));
    let opened = Library::open(&lib).unwrap();
    assert!(opened.books[0].formats.iter().any(|f| f.name == "MD"));
}

#[test]
fn book_remove_and_restore_preserves_metadata_and_payload() {
    let (dir, lib) = new_library();
    let id = add_txt(
        &lib,
        dir.path(),
        "novel.txt",
        "Keep every byte.",
        import("Deleted Novel", &["M. Shelley"], &[("tags", "Classic")]),
    );
    let orig_uuid = metadata(&lib, id).unwrap()["uuid"]
        .as_str()
        .unwrap()
        .to_owned();

    remove(&lib, id).unwrap();
    assert!(Library::open(&lib).unwrap().books.is_empty());
    assert_eq!(removed(&lib).unwrap(), vec![id]);

    restore_book(&lib, id).unwrap();
    let opened = Library::open(&lib).unwrap();
    assert_eq!(opened.books.len(), 1);
    assert_eq!(opened.books[0].title, "Deleted Novel");
    assert_eq!(opened.books[0].authors, vec!["M. Shelley"]);
    assert_eq!(opened.books[0].tags, vec!["Classic"]);
    assert_eq!(opened.books[0].formats.len(), 1);
    assert_eq!(
        fs::read_to_string(
            opened.books[0]
                .file(&lib, &opened.books[0].formats[0])
                .unwrap()
        )
        .unwrap(),
        "Keep every byte."
    );
    assert_eq!(
        metadata(&lib, opened.books[0].id).unwrap()["uuid"]
            .as_str()
            .unwrap(),
        orig_uuid
    );
}

#[test]
fn title_sort_handles_english_articles_quotes_and_unicode() {
    if run_with_isolated_config(
        "title_sort_handles_english_articles_quotes_and_unicode",
        "BINDERY_TITLE_SORT_DEFAULT_CHILD",
    ) {
        return;
    }
    assert_eq!(title_sort("The Great Gatsby"), "Great Gatsby, The");
    assert_eq!(title_sort("A Tale of Two Cities"), "Tale of Two Cities, A");
    assert_eq!(title_sort("An Introduction"), "Introduction, An");
    assert_eq!(title_sort("Dune"), "Dune");
    assert_eq!(title_sort("\"The Odyssey\""), "Odyssey, The");
    assert_eq!(title_sort("Étoile"), "Étoile");
}

#[test]
fn default_author_sort_handles_multiple_authors_and_suffixes() {
    if run_with_isolated_config(
        "default_author_sort_handles_multiple_authors_and_suffixes",
        "BINDERY_AUTHOR_SORT_DEFAULT_CHILD",
    ) {
        return;
    }
    assert_eq!(default_author_sort(&["Jane Austen".into()]), "Austen, Jane");
    assert_eq!(
        default_author_sort(&["Martin Luther King Jr.".into()]),
        "King, Martin Luther Jr."
    );
    assert_eq!(
        default_author_sort(&["Ada Lovelace".into(), "Grace Hopper".into()]),
        "Lovelace, Ada & Hopper, Grace"
    );
}

#[test]
fn custom_columns_support_all_types_and_computed_columns() {
    let (dir, lib) = new_library();
    custom::create(&lib, "shelf", "Shelf", "text", false, json!({})).unwrap();
    custom::create(&lib, "read", "Read", "bool", false, json!({})).unwrap();
    custom::create(&lib, "pages", "Pages", "int", false, json!({})).unwrap();
    custom::create(&lib, "score", "Score", "float", false, json!({})).unwrap();
    custom::create(&lib, "stars", "Stars", "rating", false, json!({})).unwrap();
    custom::create(&lib, "arc", "Arc", "series", false, json!({})).unwrap();
    custom::create(&lib, "notes", "Notes", "comments", false, json!({})).unwrap();
    custom::create(
        &lib,
        "status",
        "Status",
        "enumeration",
        false,
        json!({"enum_values": ["Unread", "Reading", "Done"]}),
    )
    .unwrap();
    custom::create(&lib, "keywords", "Keywords", "text", true, json!({})).unwrap();
    custom::create(
        &lib,
        "summary",
        "Summary",
        "composite",
        false,
        json!({"composite_template": "{title} [{#shelf}]"}),
    )
    .unwrap();

    // Invalid column labels are rejected.
    assert!(custom::create(&lib, "BadLabel", "Bad", "text", false, json!({})).is_err());
    assert!(custom::create(&lib, "1num", "Bad", "text", false, json!({})).is_err());

    let id = add_txt(
        &lib,
        dir.path(),
        "c.txt",
        "body",
        import("Atlas", &["Author"], &[]),
    );
    edit(
        &lib,
        id,
        &fields(&[
            ("#shelf", "North"),
            ("#read", "true"),
            ("#pages", "320"),
            ("#score", "4.75"),
            ("#stars", "5"),
            ("#arc", "Main"),
            ("#arc_index", "2"),
            ("#notes", "Great read"),
            ("#status", "Done"),
            ("#keywords", "Maps, Travel"),
        ]),
        None,
    )
    .unwrap();

    let opened = Library::open(&lib).unwrap();
    assert_eq!(opened.custom_columns.len(), 10);
    assert!(
        opened
            .custom_columns
            .iter()
            .any(|c| c.key == "#shelf" && c.editable)
    );
    assert!(
        opened
            .custom_columns
            .iter()
            .any(|c| c.key == "#summary" && !c.editable)
    );

    let meta = metadata(&lib, id).unwrap();
    assert_eq!(meta["#shelf"], "North");
    assert_eq!(meta["#summary"], "Atlas [North]");
    assert_eq!(meta["#pages"], 320);
    assert_eq!(meta["#read"], true);
    assert_eq!(meta["#score"], 4.75);
    assert_eq!(meta["#stars"], 5);
    assert_eq!(meta["#arc"], "Main");
    assert_eq!(meta["#arc_index"], 2.0);
    assert_eq!(meta["#notes"], "Great read");
    assert_eq!(meta["#status"], "Done");
    assert_eq!(meta["#keywords"], json!(["Maps", "Travel"]));
}

#[test]
fn search_queries_cover_fields_booleans_negation_regex_comparisons_and_saved_searches() {
    let (dir, lib) = new_library();
    custom::create(&lib, "pages", "Pages", "int", false, json!({})).unwrap();
    custom::create(&lib, "read", "Read", "bool", false, json!({})).unwrap();
    custom::create(
        &lib,
        "badge",
        "Badge",
        "composite",
        false,
        json!({"composite_template": "{title}-{rating}"}),
    )
    .unwrap();

    let id1 = add_txt(
        &lib,
        dir.path(),
        "b1.txt",
        "body 1",
        import(
            "Dune",
            &["Frank Herbert"],
            &[
                ("tags", "SciFi, Classic"),
                ("rating", "5"),
                ("series", "Dune"),
                ("series_index", "1"),
                ("publisher", "Chilton"),
                ("identifiers", "isbn:9780441172719"),
            ],
        ),
    );
    edit(
        &lib,
        id1,
        &fields(&[("#pages", "412"), ("#read", "true")]),
        None,
    )
    .unwrap();

    let id2 = add_txt(
        &lib,
        dir.path(),
        "b2.txt",
        "body 2",
        import(
            "Foundation",
            &["Isaac Asimov"],
            &[("tags", "SciFi"), ("rating", "3"), ("publisher", "Gnome")],
        ),
    );
    edit(
        &lib,
        id2,
        &fields(&[("#pages", "255"), ("#read", "false")]),
        None,
    )
    .unwrap();

    saved::update(&lib, "favorites", Some("rating:>=4")).unwrap();

    let opened = Library::open(&lib).unwrap();
    assert_eq!(matching_ids(&opened, ""), vec![id1, id2]);
    assert_eq!(matching_ids(&opened, "title:=Dune"), vec![id1]);
    assert_eq!(matching_ids(&opened, "author:Asimov"), vec![id2]);
    assert_eq!(
        matching_ids(&opened, "tags:SciFi and not tags:Classic"),
        vec![id2]
    );
    assert_eq!(matching_ids(&opened, "title:~^Foun"), vec![id2]);
    assert_eq!(matching_ids(&opened, "#pages:>300"), vec![id1]);
    assert_eq!(matching_ids(&opened, "#read:yes"), vec![id1]);
    assert_eq!(matching_ids(&opened, "#read:no"), vec![id2]);
    assert_eq!(matching_ids(&opened, "#read:true"), vec![id1, id2]);
    assert_eq!(matching_ids(&opened, "series:true"), vec![id1]);
    assert_eq!(matching_ids(&opened, "series:false"), vec![id2]);
    assert_eq!(
        matching_ids(&opened, "identifiers:isbn:9780441172719"),
        vec![id1]
    );
    assert_eq!(matching_ids(&opened, "formats:TXT"), vec![id1, id2]);
    assert_eq!(matching_ids(&opened, "#badge:Dune-"), vec![id1]);
    assert_eq!(matching_ids(&opened, "search:favorites"), vec![id1]);

    // Prefer exact names when the library contains searches differing only in case.
    saved::update(&lib, "Favorites", Some("not search:favorites")).unwrap();
    let both = Library::open(&lib).unwrap();
    assert_eq!(matching_ids(&both, "search:Favorites"), vec![id2]);
    assert_eq!(matching_ids(&both, "search:favorites"), vec![id1]);
    saved::update(&lib, "Favorites", None).unwrap();

    // Remove saved search cleanly.
    saved::update(&lib, "favorites", None).unwrap();
    let reopened = Library::open(&lib).unwrap();
    assert!(reopened.saved_searches.is_empty());
}

#[test]
fn full_text_search_indexes_books_and_supports_phrases_diacritics_stemming_and_updates() {
    if run_with_isolated_config(
        "full_text_search_indexes_books_and_supports_phrases_diacritics_stemming_and_updates",
        "BINDERY_FTS_TEST_CHILD",
    ) {
        return;
    }
    let (dir, lib) = new_library();
    let id1 = add_txt(
        &lib,
        dir.path(),
        "s1.txt",
        "Sailing with a silver lantern from the café harbour.\nA lighthouse shines.",
        import("Harbour", &["Ana"], &[]),
    );
    let id2 = add_txt(
        &lib,
        dir.path(),
        "s2.txt",
        "An amber compass guides the frozen ship.",
        import("Polar", &["Ben"], &[]),
    );

    let phrase = full_text::search(&lib, "\"silver lantern\"", false).unwrap();
    assert_eq!(phrase.hits.len(), 1);
    assert_eq!(phrase.hits[0].book_id, id1);

    let diacritic = full_text::search(&lib, "cafe", false).unwrap();
    assert_eq!(diacritic.hits.len(), 1);
    assert_eq!(diacritic.hits[0].book_id, id1);

    let stemmed = full_text::search(&lib, "sail", true).unwrap();
    assert_eq!(stemmed.hits.len(), 1);
    assert_eq!(stemmed.hits[0].book_id, id1);

    let boolean = full_text::search(&lib, "amber OR lighthouse", false).unwrap();
    let ids: BTreeSet<_> = boolean.hits.iter().map(|h| h.book_id).collect();
    assert_eq!(ids, BTreeSet::from([id1, id2]));
    assert!(
        full_text::search(&lib, "nonexistentwordxyz", false)
            .unwrap()
            .hits
            .is_empty()
    );

    // Updating a book's format refreshes the index; removing a book evicts stale hits.
    let updated = dir.path().join("s1_updated.txt");
    fs::write(&updated, "A brass telescope watches the comet.").unwrap();
    attach_format(&lib, id1, &updated, true).unwrap();
    assert!(
        full_text::search(&lib, "\"silver lantern\"", false)
            .unwrap()
            .hits
            .is_empty()
    );
    let refreshed = full_text::search(&lib, "\"brass telescope\"", false).unwrap();
    assert_eq!(refreshed.hits.len(), 1);
    assert_eq!(refreshed.hits[0].book_id, id1);

    remove(&lib, id2).unwrap();
    assert!(
        full_text::search(&lib, "amber", false)
            .unwrap()
            .hits
            .is_empty()
    );
    let remaining = full_text::search(&lib, "comet", false).unwrap();
    assert_eq!(remaining.hits.len(), 1);
    assert_eq!(remaining.hits[0].book_id, id1);
}

fn minimal_pdf_bytes(text: &str) -> Vec<u8> {
    let escaped = text
        .replace('\\', "\\\\")
        .replace('(', "\\(")
        .replace(')', "\\)");
    let stream = format!("BT /F1 12 Tf 72 720 Td ({escaped}) Tj ET\n");
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = vec![0usize];
    let objects = [
        "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_owned(),
        "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".to_owned(),
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>\nendobj\n".to_owned(),
        "4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n".to_owned(),
        format!(
            "5 0 obj\n<< /Length {} >>\nstream\n{stream}endstream\nendobj\n",
            stream.len()
        ),
    ];
    for obj in &objects {
        offsets.push(pdf.len());
        pdf.extend_from_slice(obj.as_bytes());
    }
    let xref_pos = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n", offsets.len()).as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for off in &offsets[1..] {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
            offsets.len()
        )
        .as_bytes(),
    );
    pdf
}

#[test]
fn full_text_search_indexes_pdf_books() {
    if run_with_isolated_config(
        "full_text_search_indexes_pdf_books",
        "BINDERY_FTS_PDF_TEST_CHILD",
    ) {
        return;
    }
    let (dir, lib) = new_library();
    let pdf_path = dir.path().join("observatory.pdf");
    fs::write(&pdf_path, minimal_pdf_bytes("Quartz Observatory Almanac")).unwrap();
    let id = add(&lib, &pdf_path, &import("Observatory Guide", &["Ada"], &[])).unwrap();
    let found = full_text::search(&lib, "\"Quartz Observatory\"", false).unwrap();
    assert_eq!(found.hits.len(), 1);
    assert_eq!(found.hits[0].book_id, id);
    assert_eq!(found.hits[0].format, "PDF");
}

#[test]
fn opening_older_calibre_schema_library_upgrades_atomically_to_v28_preserving_books() {
    let (dir, lib) = new_library();
    let id = add_txt(
        &lib,
        dir.path(),
        "legacy.txt",
        "Legacy Calibre book content",
        import("Legacy Volume", &["Grace Hopper"], &[("tags", "Classic")]),
    );
    // Simulate a Calibre schema v26 database before opening in Bindery.
    {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        db.execute_batch(
            "DROP TABLE book_storage;
             DROP TRIGGER books_pages_link_create_trigger;
             DROP TABLE books_pages_link;
             ALTER TABLE books ADD COLUMN flags INTEGER NOT NULL DEFAULT 1;
             ALTER TABLE books ADD COLUMN isbn TEXT DEFAULT '';
             ALTER TABLE books ADD COLUMN lccn TEXT DEFAULT '';
             DELETE FROM library_id;
             PRAGMA user_version = 26;",
        )
        .unwrap();
    }
    let opened = Library::open(&lib).unwrap();
    assert_eq!(opened.books.len(), 1);
    assert_eq!(opened.books[0].id, id);
    assert_eq!(opened.books[0].title, "Legacy Volume");
    assert_eq!(opened.books[0].authors, vec!["Grace Hopper"]);
    assert_eq!(opened.books[0].tags, vec!["Classic"]);

    let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
    let ver: i64 = db
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(ver, 28);
    let has_uuid: bool = db
        .query_row("SELECT EXISTS(SELECT 1 FROM library_id)", [], |r| r.get(0))
        .unwrap();
    assert!(has_uuid);
    let has_flags: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('books') WHERE name='flags')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!has_flags);
}

#[test]
fn gpm_templates_evaluate_expressions_loops_functions_and_reject_python_templates() {
    let meta = json!({
        "title": "The Starlight Map",
        "authors": ["Ada Lovelace", "Grace Hopper"],
        "series": "Voyages",
        "series_index": 2.0,
        "tags": ["SciFi", "Adventure"]
    });
    let lookup = |k: &str| -> bindery_catalogue::Result<String> {
        Ok(match k {
            "title" => "The Starlight Map".into(),
            "authors" => "Ada Lovelace & Grace Hopper".into(),
            "series" => "Voyages".into(),
            "series_index" => "2".into(),
            _ => String::new(),
        })
    };
    let ctx = template::Context {
        metadata: &meta,
        field: &lookup,
        stored: None,
    };

    assert_eq!(
        ctx.render("{series:|-| }{title}").unwrap(),
        "-Voyages The Starlight Map"
    );
    assert_eq!(
        ctx.render("program: if $series then strcat($series, ' #', $series_index) else $title fi")
            .unwrap(),
        "Voyages #2"
    );
    assert_eq!(
        ctx.render("program: def join2(a, b): strcat(a, ':', b) fed; join2('x', 'y')")
            .unwrap(),
        "x:y"
    );
    assert_eq!(
        ctx.render("program: r = ''; for i in 'a,b,c': r = strcat(r, i) rof; r")
            .unwrap(),
        "abc"
    );
    // String, list and hierarchical slices share negative offsets and an open end.
    for (expr, expected) in [
        ("substr('aβc', -2, 0)", "βc"),
        ("sublist('a, b, c', -2, 0, ',')", "b, c"),
        ("subitems('a.b.c, d.e', -2, 0)", "b.c, d.e"),
        ("sublist('a,b,c', 2, 1, ',')", ""),
        (
            "in_list('a,b', ',', 'b', 'first', 'a', 'second', 'none')",
            "first",
        ),
    ] {
        assert_eq!(
            ctx.render(&format!("program: {expr}")).unwrap(),
            expected,
            "{expr}"
        );
    }
    assert!(ctx.render("program: list_union('a', 'b', '')").is_err());
    assert!(
        ctx.render("program: switch('a', 'pattern', 'missing default')")
            .is_err()
    );

    // Excluded Python templates must fail cleanly rather than execute Python.
    assert!(
        ctx.render("python: def evaluate(book, context): return 'no'")
            .is_err()
    );
}

#[test]
fn catalog_generates_all_eight_formats_and_refuses_writing_inside_library() {
    let (dir, lib) = new_library();
    let id1 = add_txt(
        &lib,
        dir.path(),
        "a.txt",
        "First book body",
        import(
            "Book {One}",
            &["Ana García"],
            &[("tags", "Alpha"), ("publisher", "Press & Co")],
        ),
    );
    let id2 = add_txt(
        &lib,
        dir.path(),
        "b.txt",
        "Second book body",
        import("Book Two", &["Ana García"], &[("tags", "Beta")]),
    );

    // Refuses writing inside the managed library directory.
    assert!(catalog::generate(&lib, &[id1], &lib.join("bad.csv"), "Cat", "all", "id").is_err());
    // Refuses unsupported format.
    assert!(
        catalog::generate(
            &lib,
            &[id1],
            &dir.path().join("bad.lrf"),
            "Cat",
            "all",
            "id"
        )
        .is_err()
    );

    let out_dir = dir.path().join("catalogues");
    fs::create_dir_all(&out_dir).unwrap();
    for ext in ["csv", "xml", "bib", "epub", "kepub", "azw3", "mobi", "pdf"] {
        let dest = out_dir.join(format!("out.{ext}"));
        catalog::generate(
            &lib,
            &[id1, id2],
            &dest,
            "My Catalogue",
            "all",
            "title_sort",
        )
        .unwrap();
        assert!(fs::metadata(&dest).unwrap().len() > 0, "empty {ext}");
    }

    let csv = fs::read_to_string(out_dir.join("out.csv")).unwrap();
    assert!(csv.contains("Book {One}") && csv.contains("Book Two"));
    let bib = fs::read_to_string(out_dir.join("out.bib")).unwrap();
    assert!(bib.contains("@book{") && bib.contains("Book Two"));
    let xml = fs::read_to_string(out_dir.join("out.xml")).unwrap();
    assert!(xml.contains("Book {One}") && xml.contains("<record"));
}

#[test]
fn data_files_crud_export_and_path_traversal_rejection() {
    let (dir, lib) = new_library();
    let id = add_txt(
        &lib,
        dir.path(),
        "d.txt",
        "book",
        import("With Data", &["Author"], &[]),
    );
    let data = data_files::BookData::open(&lib, id).unwrap();
    data.add("notes/map.txt", &b"hello notes"[..], false)
        .unwrap();
    assert!(data.add("notes/map.txt", &b"dup"[..], false).is_err());
    assert!(data.add("../escape.txt", &b"bad"[..], false).is_err());
    assert!(data.add("/abs/escape.txt", &b"bad"[..], false).is_err());

    let entries = data.list().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "notes/map.txt");

    data.rename("notes/map.txt", "notes/chart.txt", false)
        .unwrap();
    let saved_copy = dir.path().join("chart-copy.txt");
    data.save("notes/chart.txt", &saved_copy, false).unwrap();
    assert_eq!(fs::read(&saved_copy).unwrap(), b"hello notes");

    data.remove("notes/chart.txt", true).unwrap();
    assert!(data.list().unwrap().is_empty());
}

#[test]
fn export_save_book_and_plugboard_roundtrip() {
    let (dir, lib) = new_library();
    let id = add_txt(
        &lib,
        dir.path(),
        "e.txt",
        "Exportable prose",
        import(
            "Ledger",
            &["Ana"],
            &[("series", "Arc"), ("series_index", "1")],
        ),
    );
    let existing = plugboard::for_library(&lib).unwrap();
    assert!(existing.is_object());
    let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
    db.execute(
        "INSERT OR REPLACE INTO preferences(key,val) VALUES('plugboards',?)",
        [
            serde_json::json!({"epub": {"save_to_disk": [["{series} - {title}", "title"]]}})
                .to_string(),
        ],
    )
    .unwrap();
    drop(db);
    let updated = plugboard::for_library(&lib).unwrap();
    let book_meta = metadata(&lib, id).unwrap();
    let transformed =
        plugboard::apply_with_stored(&book_meta, &updated, "epub", "save_to_disk", None).unwrap();
    assert_eq!(transformed["title"], "Arc - Ledger");
    let untouched =
        plugboard::apply_with_stored(&book_meta, &updated, "mobi", "save_to_disk", None).unwrap();
    assert_eq!(untouched["title"], "Ledger");

    let opened = Library::open(&lib).unwrap();
    let out = dir.path().join("saved");
    fs::create_dir_all(&out).unwrap();
    let opts = export::Options {
        template: "{authors}/{title}".into(),
        ..export::Options::default()
    };
    opts.save_book(&lib, &opened.books[0], &out).unwrap();
    assert!(out.join("Ana/Ledger.txt").exists());
    assert!(out.join("Ana/Ledger.opf").exists());
}

#[test]
fn backup_recovery_clone_settings_and_integrity_check() {
    let (dir, lib) = new_library();
    custom::create(&lib, "genre", "Genre", "text", false, json!({})).unwrap();
    saved::update(&lib, "recent", Some("tags:Keep")).unwrap();
    let id = add_txt(
        &lib,
        dir.path(),
        "r.txt",
        "Recoverable payload",
        import("Survived", &["Writer"], &[("tags", "Keep")]),
    );
    edit(&lib, id, &fields(&[("#genre", "Mystery")]), None).unwrap();

    let backed = backup_metadata(&lib, true).unwrap();
    assert_eq!(backed.len(), 1);
    let opf = backup_opf(&lib, id).unwrap();
    assert!(String::from_utf8_lossy(&opf).contains("Survived"));

    // Clean library passes check::library with zero issues.
    let report = check::library(&lib).unwrap();
    assert!(report.values().all(Vec::is_empty), "{report:?}");

    // Drop an extra stray file inside the book folder -> check::library reports it.
    let opened = Library::open(&lib).unwrap();
    let stray = lib.join(&opened.books[0].directory).join("extra.txt");
    fs::write(&stray, "unexpected").unwrap();
    let report2 = check::library(&lib).unwrap();
    assert!(report2.values().any(|v| !v.is_empty()));
    fs::remove_file(&stray).unwrap();

    // Clone settings to a fresh empty folder preserves custom columns & saved searches.
    let cloned = dir.path().join("Cloned");
    fs::create_dir_all(&cloned).unwrap();
    fs::write(cloned.join("Desktop.ini"), b"Folder view").unwrap();
    fs::write(cloned.join("notes.txt"), b"Keep").unwrap();
    assert!(recovery::clone_settings(&lib, &cloned).is_err());
    assert!(!cloned.join("metadata.db").exists());
    fs::remove_file(cloned.join("notes.txt")).unwrap();
    recovery::clone_settings(&lib, &cloned).unwrap();
    assert_eq!(
        fs::read(cloned.join("Desktop.ini")).unwrap(),
        b"Folder view"
    );
    let cloned_lib = Library::open(&cloned).unwrap();
    assert_eq!(cloned_lib.custom_columns.len(), 1);
    assert_eq!(
        cloned_lib.saved_searches.get("recent").map(String::as_str),
        Some("tags:Keep")
    );

    // Corrupt metadata.db and recover from OPF backups.
    fs::write(lib.join("metadata.db"), b"corrupted database bytes").unwrap();
    let rec = recovery::restore(&lib).unwrap();
    assert_eq!(rec.books, 1);
    let restored = Library::open(&lib).unwrap();
    assert_eq!(restored.books.len(), 1);
    assert_eq!(restored.books[0].title, "Survived");
}

#[test]
fn recovery_and_edits_keep_utf16_opf_metadata_and_extensions() {
    let (dir, lib) = new_library();
    let id = add_txt(
        &lib,
        dir.path(),
        "folio.txt",
        "Book",
        import("Café 東京", &["Elena Park"], &[]),
    );
    let path = lib
        .join(&Library::open(&lib).unwrap().books[0].directory)
        .join("metadata.opf");
    let opf = String::from_utf8(backup_opf(&lib, id).unwrap())
        .unwrap()
        .replace("UTF-8", "UTF-16")
        .replace(
            "</metadata>",
            r#"<meta name="vendor:shelf" content="旅"/><meta name="calibre:author_sort" content="Old sort"/></metadata>"#,
        );
    let bytes: Vec<u8> = "\u{feff}"
        .encode_utf16()
        .chain(opf.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect();
    fs::write(&path, bytes).unwrap();

    let report = recovery::restore(&lib).unwrap();
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert_eq!(metadata(&lib, id).unwrap()["title"], "Café 東京");
    edit(&lib, id, &fields(&[("author_sort", "Park, Elena")]), None).unwrap();
    let updated = fs::read_to_string(&path).unwrap();
    assert!(updated.contains(r#"name="vendor:shelf" content="旅""#));
    let parsed = bindery_formats::read_metadata(&path).unwrap();
    assert_eq!(parsed.title, "Café 東京");
    assert_eq!(parsed.author_sort.as_deref(), Some("Park, Elena"));
}

#[test]
fn stored_gpm_template_modules_and_database_functions_work_in_computed_columns() {
    let (dir, lib) = new_library();
    custom::create(&lib, "shelf", "Shelf", "text", false, json!({})).unwrap();
    custom::create(
        &lib,
        "computed",
        "Computed",
        "composite",
        false,
        json!({"composite_template": "program: fmt_tag($#shelf)"}),
    )
    .unwrap();
    let conn = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
    let stored = json!([[
        "fmt_tag",
        "Format a shelf label",
        1,
        "program: arguments(v='none'); set_globals(g=strcat('[', v, ']')); globals(g)"
    ]]);
    conn.execute(
        "INSERT OR REPLACE INTO preferences (key, val) VALUES ('user_template_functions', ?1)",
        [stored.to_string()],
    )
    .unwrap();
    drop(conn);

    let id1 = add_txt(&lib, dir.path(), "a.txt", "a", import("One", &["A"], &[]));
    let id2 = add_txt(&lib, dir.path(), "b.txt", "b", import("Two", &["A"], &[]));
    edit(&lib, id1, &fields(&[("#shelf", "East")]), None).unwrap();
    edit(&lib, id2, &fields(&[("#shelf", "East")]), None).unwrap();

    let m1 = metadata(&lib, id1).unwrap();
    assert_eq!(m1["#computed"], "[East]");

    let loaded = template::Stored::for_library(&lib).unwrap();
    let lookup = |_: &str| -> bindery_catalogue::Result<String> { Ok(String::new()) };
    let ctx = template::Context {
        metadata: &m1,
        field: &lookup,
        stored: Some(&loaded),
    };
    assert_eq!(
        ctx.render("program: strcat(book_count('#shelf:East', 0), ':', field_exists('#shelf'))")
            .unwrap(),
        "2:1"
    );
}

#[test]
fn template_database_book_values_works_outside_composites_and_is_refused_inside() {
    if run_with_isolated_config(
        "template_database_book_values_works_outside_composites_and_is_refused_inside",
        "BINDERY_TEMPLATE_DB_REFUSED_CHILD",
    ) {
        return;
    }
    let (dir, lib) = new_library();
    custom::create(
        &lib,
        "all_titles",
        "All Titles",
        "composite",
        false,
        json!({"composite_template": "program: book_values('title', 'author:Ada', ', ', 0)"}),
    )
    .unwrap();
    let id1 = add_txt(
        &lib,
        dir.path(),
        "1.txt",
        "a",
        import("Alpha", &["Ada"], &[]),
    );
    let _id2 = add_txt(
        &lib,
        dir.path(),
        "2.txt",
        "b",
        import("Beta", &["Ada"], &[]),
    );
    let m = metadata(&lib, id1).unwrap();
    assert!(
        m["#all_titles"]
            .as_str()
            .unwrap()
            .contains("cannot be used in a composite column")
    );

    let loaded = template::Stored::for_library(&lib).unwrap();
    let lookup = |_: &str| -> bindery_catalogue::Result<String> { Ok(String::new()) };
    let ctx = template::Context {
        metadata: &m,
        field: &lookup,
        stored: Some(&loaded),
    };
    let val = ctx
        .render("program: book_values('title', 'author:Ada', ', ', 0)")
        .unwrap();
    assert!(val.contains("Alpha") && val.contains("Beta"), "{val}");
}

#[test]
fn search_supports_grouped_or_expressions_and_negated_groups() {
    let (dir, lib) = new_library();
    let id1 = add_txt(
        &lib,
        dir.path(),
        "1.txt",
        "a",
        import("Red", &["A"], &[("tags", "T1")]),
    );
    let id2 = add_txt(
        &lib,
        dir.path(),
        "2.txt",
        "b",
        import("Blue", &["B"], &[("tags", "T2")]),
    );
    let id3 = add_txt(
        &lib,
        dir.path(),
        "3.txt",
        "c",
        import("Green", &["C"], &[("tags", "T3")]),
    );
    let opened = Library::open(&lib).unwrap();
    assert_eq!(
        matching_ids(&opened, "(title:Red or title:Green) and not tags:T3"),
        vec![id1]
    );
    assert_eq!(
        matching_ids(&opened, "not (title:Red or title:Green)"),
        vec![id2]
    );
    let ids: BTreeSet<_> = matching_ids(&opened, "title:Red or title:Green")
        .into_iter()
        .collect();
    assert_eq!(ids, BTreeSet::from([id1, id3]));
    assert!(opened.search_checked("(title:foo").is_err());
    assert!(opened.search_checked("title:foo)").is_err());
}

#[test]
fn search_handles_rating_and_series_index_comparisons() {
    let (dir, lib) = new_library();
    let id1 = add_txt(
        &lib,
        dir.path(),
        "1.txt",
        "a",
        import(
            "Book 1",
            &["A"],
            &[("rating", "5"), ("series", "S"), ("series_index", "1")],
        ),
    );
    let id2 = add_txt(
        &lib,
        dir.path(),
        "2.txt",
        "b",
        import(
            "Book 2",
            &["A"],
            &[("rating", "2"), ("series", "S"), ("series_index", "4")],
        ),
    );
    let opened = Library::open(&lib).unwrap();
    assert_eq!(matching_ids(&opened, "rating:>=4"), vec![id1]);
    assert_eq!(matching_ids(&opened, "rating:<3"), vec![id2]);
    assert_eq!(matching_ids(&opened, "series_index:>2"), vec![id2]);
    assert_eq!(matching_ids(&opened, "series_index:<=1"), vec![id1]);
}

#[test]
fn search_matches_unicode_and_case_insensitive_titles_and_authors() {
    if run_with_isolated_config(
        "search_matches_unicode_and_case_insensitive_titles_and_authors",
        "BINDERY_SEARCH_UNICODE_CI_CHILD",
    ) {
        return;
    }
    let (dir, lib) = new_library();
    let id = add_txt(
        &lib,
        dir.path(),
        "u.txt",
        "text",
        import("Café Résumé", &["José García"], &[]),
    );
    let opened = Library::open(&lib).unwrap();
    assert_eq!(matching_ids(&opened, "title:café"), vec![id]);
    assert_eq!(matching_ids(&opened, "author:garcía"), vec![id]);
}

#[test]
fn standalone_opf_writes_valid_opf2_package_with_custom_metadata() {
    let (dir, lib) = new_library();
    custom::create(&lib, "mood", "Mood", "text", false, json!({})).unwrap();
    let id = add_txt(
        &lib,
        dir.path(),
        "a.txt",
        "a",
        import("OPF Book", &["Author"], &[]),
    );
    edit(&lib, id, &fields(&[("#mood", "Calm")]), None).unwrap();
    let opf_bytes = backup_opf(&lib, id).unwrap();
    let opf = String::from_utf8(opf_bytes).unwrap();
    assert!(opf.contains("OPF Book"));
    assert!(opf.contains("calibre:user_metadata:#mood"));
    assert!(opf.contains("Calm"));
}

#[test]
fn custom_device_fields_returns_expected_rec_index_and_metadata() {
    let (dir, lib) = new_library();
    custom::create(&lib, "rack", "Rack", "text", false, json!({})).unwrap();
    let id = add_txt(
        &lib,
        dir.path(),
        "a.txt",
        "a",
        import("Device Book", &["A"], &[]),
    );
    edit(&lib, id, &fields(&[("#rack", "Top")]), None).unwrap();
    let dev = custom::device_fields(&lib, Some(id)).unwrap();
    assert_eq!(dev["#rack"]["#value#"], "Top");
    assert!(dev["#rack"]["rec_index"].as_u64().unwrap() >= 23);
}

#[test]
fn clearing_custom_and_standard_fields_removes_stored_values() {
    let (dir, lib) = new_library();
    custom::create(&lib, "note", "Note", "text", false, json!({})).unwrap();
    let id = add_txt(
        &lib,
        dir.path(),
        "a.txt",
        "a",
        import(
            "Clearable",
            &["A"],
            &[("publisher", "Pub"), ("tags", "T1, T2")],
        ),
    );
    edit(&lib, id, &fields(&[("#note", "Hello")]), None).unwrap();
    edit(
        &lib,
        id,
        &fields(&[("publisher", ""), ("tags", ""), ("#note", "")]),
        None,
    )
    .unwrap();
    let m = metadata(&lib, id).unwrap();
    assert!(m["publisher"].is_null() || m["publisher"] == "");
    assert_eq!(m["tags"], json!([]));
    assert!(m["#note"].is_null() || m["#note"] == "");
}

#[test]
fn bibtex_catalog_disambiguates_duplicate_keys_and_strips_unmatched_braces() {
    let (dir, lib) = new_library();
    let id1 = add_txt(
        &lib,
        dir.path(),
        "1.txt",
        "a",
        import(
            "Broken \" Quote",
            &["Same Author"],
            &[
                ("publisher", "P"),
                ("comments", "<p>Note with unmatched &#123; brace</p>\n"),
            ],
        ),
    );
    let id2 = add_txt(
        &lib,
        dir.path(),
        "2.txt",
        "b",
        import("Second Book", &["Same Author"], &[("publisher", "P")]),
    );
    let out = dir.path().join("refs.bib");
    catalog::generate(&lib, &[id1, id2], &out, "Refs", "all", "id").unwrap();
    let text = fs::read_to_string(&out).unwrap();
    assert!(
        text.contains(&format!("@book{{ SameAuthor{id1},")),
        "{text}"
    );
    assert!(
        text.contains(&format!("@book{{ SameAuthor{id2},")),
        "{text}"
    );
    assert!(!text.contains("Broken \" Quote"));
    assert!(
        text.contains("note = \"Note with unmatched  brace\""),
        "{text}"
    );
    assert_eq!(text.matches("@book{").count(), 2);

    let csv_out = dir.path().join("refs.csv");
    catalog::generate(&lib, &[id1], &csv_out, "Refs", "title,comments", "id").unwrap();
    let csv = fs::read_to_string(&csv_out).unwrap();
    assert!(
        !csv.contains("<p>"),
        "HTML comment with trailing newline should be stripped: {csv}"
    );
    assert!(csv.contains("Note with unmatched { brace"), "{csv}");
}

#[test]
fn filename_field_formats_identifiers_and_sanitizes_separators() {
    let m = json!({
        "title": "A/B: C?D",
        "authors": ["Ada"],
        "series": "Orbit",
        "series_index": 2.0,
        "pubdate": "2020-05-10T00:00:00+00:00",
        "identifiers": {
            "doi": "10.1234/abc",
            "isbn": "9780441172719"
        }
    });
    assert_eq!(
        export::filename_field(&m, "title", 1, "%Y-%m").unwrap(),
        "A_B: C?D"
    );
    assert_eq!(
        export::filename_field(&m, "pubdate", 1, "%Y-%m").unwrap(),
        "2020-05"
    );
    assert_eq!(
        export::filename_field(&m, "series_index", 1, "%Y-%m").unwrap(),
        "2"
    );
    assert_eq!(
        export::filename_field(&m, "identifiers", 1, "%Y-%m").unwrap(),
        "doi:10.1234_abc, isbn:9780441172719"
    );
    assert_eq!(
        export::filename_field(&m, "isbn", 1, "%Y-%m").unwrap(),
        "9780441172719"
    );
}

#[test]
fn conversion_decode_recommendations_parses_python_dict_payload() {
    let map = bindery_catalogue::conversion_preferences::decode_recommendations(
        b"{'smarten_punctuation': True, 'remove_paragraph_spacing': False}",
    )
    .unwrap();
    assert_eq!(map["smarten_punctuation"], true);
    assert_eq!(map["remove_paragraph_spacing"], false);
    assert!(
        bindery_catalogue::conversion_preferences::decode_recommendations(b"not-a-dict").is_err()
    );
}

#[test]
fn check_library_reports_missing_format_file() {
    let (dir, lib) = new_library();
    let _id = add_txt(
        &lib,
        dir.path(),
        "m.txt",
        "hello",
        import("Missing File", &["A"], &[]),
    );
    let opened = Library::open(&lib).unwrap();
    let book = &opened.books[0];
    let p = bindery_catalogue::library::format_file(
        &lib,
        &book.directory,
        &book.title,
        &book.formats[0],
    )
    .unwrap();
    fs::remove_file(p).unwrap();
    let report = check::library(&lib).unwrap();
    assert!(report.values().any(|v| !v.is_empty()));
}

#[test]
fn import_file_reads_txt_book_and_sets_stem_title() {
    if run_with_isolated_config(
        "import_file_reads_txt_book_and_sets_stem_title",
        "BINDERY_IMPORT_STEM_CHILD",
    ) {
        return;
    }
    let (dir, lib) = new_library();
    let src = dir.path().join("Voyage Home.txt");
    fs::write(&src, "Chapter 1\n\nAll aboard.").unwrap();
    let (id, _warn) = bindery_catalogue::import_file(&lib, &src).unwrap();
    let m = metadata(&lib, id).unwrap();
    assert_eq!(m["title"], "Voyage Home");
}

#[test]
fn edit_checked_aborts_when_precondition_callback_fails() {
    let (dir, lib) = new_library();
    let id = add_txt(
        &lib,
        dir.path(),
        "c.txt",
        "body",
        import("Original", &["A"], &[]),
    );
    let res = bindery_catalogue::edit_checked(
        &lib,
        id,
        &fields(&[("title", "Changed")]),
        None,
        |_, _| Err("stale snapshot".into()),
    );
    assert!(res.is_err());
    assert_eq!(metadata(&lib, id).unwrap()["title"], "Original");
}

#[test]
fn export_options_includes_filters_requested_formats() {
    let opts = export::Options {
        formats: "epub, txt".into(),
        ..export::Options::default()
    };
    assert!(opts.includes("EPUB"));
    assert!(opts.includes("txt"));
    assert!(!opts.includes("MOBI"));

    let all = export::Options {
        formats: "all".into(),
        ..export::Options::default()
    };
    assert!(all.includes("AZW3"));
}

#[test]
fn template_handles_escaped_braces_and_reports_unmatched_closing_brace() {
    let meta = json!({"title": "Echo"});
    let lookup = |k: &str| -> bindery_catalogue::Result<String> {
        Ok(if k == "title" {
            "Echo".into()
        } else {
            String::new()
        })
    };
    let ctx = template::Context {
        metadata: &meta,
        field: &lookup,
        stored: None,
    };
    assert_eq!(ctx.render("{{{title}}}").unwrap(), "{Echo}");
    assert!(ctx.render("broken } brace").is_err());
}

#[test]
fn library_open_fails_cleanly_without_metadata_db() {
    let dir = tempfile::tempdir().unwrap();
    assert!(Library::open(dir.path()).is_err());
}

#[test]
fn next_series_index_matches_stock_calibre_rules() {
    let (dir, lib) = new_library();
    add_txt(
        &lib,
        dir.path(),
        "g1.txt",
        "a",
        import("Gap 1", &["A"], &[("series", "Gap"), ("series_index", "1")]),
    );
    add_txt(
        &lib,
        dir.path(),
        "g3.txt",
        "b",
        import("Gap 3", &["A"], &[("series", "Gap"), ("series_index", "3")]),
    );
    add_txt(
        &lib,
        dir.path(),
        "f1.txt",
        "c",
        import(
            "Frac 1",
            &["A"],
            &[("series", "Frac"), ("series_index", "1")],
        ),
    );
    add_txt(
        &lib,
        dir.path(),
        "f2.txt",
        "d",
        import(
            "Frac 2",
            &["A"],
            &[("series", "Frac"), ("series_index", "2.5")],
        ),
    );
    add_txt(
        &lib,
        dir.path(),
        "z0.txt",
        "e",
        import(
            "Zero 0",
            &["A"],
            &[("series", "Zero"), ("series_index", "0")],
        ),
    );
    add_txt(
        &lib,
        dir.path(),
        "c2.txt",
        "f",
        import(
            "Case 2",
            &["A"],
            &[("series", "Case"), ("series_index", "2")],
        ),
    );

    let opened = Library::open(&lib).unwrap();
    assert_eq!(opened.next_series_index("Gap"), 4.0);
    assert_eq!(opened.next_series_index("Frac"), 3.0);
    assert_eq!(opened.next_series_index("Zero"), 1.0);
    assert_eq!(opened.next_series_index("case"), 3.0);
    assert_eq!(opened.next_series_index("Missing"), 1.0);
    assert_eq!(opened.next_series_index("   "), 1.0);
}

#[test]
fn virtual_libraries_categories_and_completions_roundtrip() {
    let (dir, lib) = new_library();
    custom::create(&lib, "shelf", "Shelf", "text", false, json!({})).unwrap();
    let id1 = add_txt(
        &lib,
        dir.path(),
        "1.txt",
        "a",
        import(
            "Dune",
            &["Frank Herbert"],
            &[
                ("publisher", "Chilton"),
                ("series", "Dune"),
                ("tags", "Sci-Fi, Classic"),
                ("languages", "eng"),
                ("rating", "5"),
            ],
        ),
    );
    let id2 = add_txt(
        &lib,
        dir.path(),
        "2.txt",
        "b",
        import(
            "Dune Messiah",
            &["Frank Herbert"],
            &[
                ("publisher", "Putnam"),
                ("series", "Dune"),
                ("tags", "Sci-Fi"),
                ("languages", "eng, fra"),
                ("rating", "4"),
            ],
        ),
    );
    edit(&lib, id1, &fields(&[("#shelf", "Top")]), None).unwrap();
    edit(&lib, id2, &fields(&[("#shelf", "Top")]), None).unwrap();

    saved::update_virtual_library(&lib, "Sci-Fi Shelf", Some("tags:\"=Sci-Fi\"")).unwrap();
    saved::update_virtual_library(&lib, "Temporary", Some("rating:>=4")).unwrap();
    saved::update_virtual_library(&lib, "Temporary", None).unwrap();

    let opened = Library::open(&lib).unwrap();
    assert_eq!(
        opened
            .virtual_libraries
            .get("Sci-Fi Shelf")
            .map(String::as_str),
        Some("tags:\"=Sci-Fi\"")
    );
    assert!(!opened.virtual_libraries.contains_key("Temporary"));

    let all: Vec<usize> = (0..opened.books.len()).collect();
    let cats = opened.categories(&all);
    assert_eq!(cats.authors, vec![("Frank Herbert".into(), 2)]);
    assert_eq!(cats.series, vec![("Dune".into(), 2)]);
    assert_eq!(
        cats.publishers,
        vec![("Chilton".into(), 1), ("Putnam".into(), 1)]
    );
    assert_eq!(cats.tags, vec![("Classic".into(), 1), ("Sci-Fi".into(), 2)]);
    assert_eq!(cats.formats, vec![("TXT".into(), 2)]);
    assert_eq!(cats.ratings, vec![("5".into(), 1), ("4".into(), 1)]);
    assert_eq!(cats.custom.get("#shelf"), Some(&vec![("Top".into(), 2)]));

    assert_eq!(
        opened.completion_values("publisher"),
        vec!["Chilton".to_string(), "Putnam".to_string()]
    );
    assert_eq!(opened.completion_values("#shelf"), vec!["Top".to_string()]);
}

#[test]
fn bulk_edit_supports_tags_series_autonumber_title_case_cover_and_search_replace() {
    let (dir, lib) = new_library();
    let id1 = add_txt(
        &lib,
        dir.path(),
        "b1.txt",
        "one",
        import(
            "the first book",
            &["Ada North"],
            &[("tags", "Draft, Sci-Fi"), ("publisher", "Old Press")],
        ),
    );
    let id2 = add_txt(
        &lib,
        dir.path(),
        "b2.txt",
        "two",
        import(
            "the second book",
            &["Ada North"],
            &[("tags", "Draft"), ("publisher", "Old Press")],
        ),
    );

    let sr = bindery_catalogue::bulk::SearchReplaceStep {
        field: "publisher".into(),
        destination: None,
        mode: bindery_catalogue::bulk::ReplaceMode::Replace,
        search: r"Old (\w+)".into(),
        replace: r"New \1".into(),
        regex: true,
        case_sensitive: false,
        ..Default::default()
    };
    let preview = bindery_catalogue::bulk::preview_search_replace_for_edit(
        &lib,
        &[id1, id2],
        &bindery_catalogue::bulk::BulkEdit {
            search_replace_steps: vec![sr.clone()],
            ..Default::default()
        },
        5,
    )
    .unwrap();
    assert_eq!(preview.len(), 2);
    assert_eq!(preview[0].1, "Old Press");
    assert_eq!(preview[0].2, "New Press");

    let spec = bindery_catalogue::bulk::BulkEdit {
        series: Some("Starlight".into()),
        auto_number_series: true,
        add_tags: vec!["Reviewed".into()],
        remove_tags: vec!["draft".into()],
        title_case: Some(bindery_catalogue::bulk::TitleCase::Title),
        cover: Some(bindery_catalogue::bulk::CoverAction::Generate),
        search_replace_steps: vec![sr],
        ..Default::default()
    };
    let report = bindery_catalogue::bulk::apply(&lib, &[id1, id2], &spec).unwrap();
    assert_eq!(report.updated, 2);
    assert!(report.errors.is_empty());

    let m1 = metadata(&lib, id1).unwrap();
    let m2 = metadata(&lib, id2).unwrap();
    assert_eq!(m1["title"], "The First Book");
    assert_eq!(m2["title"], "The Second Book");
    assert_eq!(m1["series"], "Starlight");
    assert_eq!(m1["series_index"], 1.0);
    assert_eq!(m2["series_index"], 2.0);
    assert_eq!(m1["publisher"], "New Press");
    assert_eq!(m1["tags"], json!(["Sci-Fi", "Reviewed"]));
    assert_eq!(m2["tags"], json!(["Reviewed"]));
    assert!(
        Library::open(&lib)
            .unwrap()
            .books
            .iter()
            .all(|b| b.cover(&lib).is_some())
    );

    let remove_cover = bindery_catalogue::bulk::BulkEdit {
        cover: Some(bindery_catalogue::bulk::CoverAction::Remove),
        clear_tags: true,
        ..Default::default()
    };
    let r2 = bindery_catalogue::bulk::apply(&lib, &[id1], &remove_cover).unwrap();
    assert_eq!(r2.updated, 1);
    let m1_after = metadata(&lib, id1).unwrap();
    assert_eq!(m1_after["tags"], json!([]));
    assert_eq!(m1_after["has_cover"], false);
    assert!(
        Library::open(&lib)
            .unwrap()
            .books
            .iter()
            .find(|b| b.id == id1)
            .unwrap()
            .cover(&lib)
            .is_none()
    );
}

#[test]
fn add_empty_book_and_merge_books_combines_formats_metadata_cover_and_trashes_sources() {
    let (dir, lib) = new_library();
    let empty_id = bindery_catalogue::add_checked(
        &lib,
        None,
        &bindery_catalogue::Import {
            title: "Empty Target".into(),
            authors: vec!["Ada North".into()],
            fields: [
                ("tags".into(), "Primary".into()),
                ("identifiers".into(), "isbn:1111111111".into()),
                ("comments".into(), "<p>Target note</p>".into()),
            ]
            .into_iter()
            .collect(),
            cover: None,
        },
        true,
    )
    .unwrap()
    .unwrap();

    let cover_img = bindery_formats::cover::generate("Source", "Ada North").unwrap();
    let mut cover_buf = std::io::Cursor::new(Vec::new());
    cover_img
        .write_to(&mut cover_buf, image::ImageFormat::Jpeg)
        .unwrap();
    let src_md = dir.path().join("source.md");
    fs::write(&src_md, "# Chapter 1\n\nMerged prose.").unwrap();
    let src_id = bindery_catalogue::add(
        &lib,
        &src_md,
        &bindery_catalogue::Import {
            title: "Duplicate Edition".into(),
            authors: vec!["Ada North".into()],
            fields: [
                ("tags".into(), "Extra, primary".into()),
                ("publisher".into(), "Orbit".into()),
                ("series".into(), "Star".into()),
                ("series_index".into(), "2".into()),
                ("rating".into(), "4".into()),
                ("identifiers".into(), "isbn:9999999999, google:abc".into()),
                ("comments".into(), "<p>Source note</p>".into()),
            ]
            .into_iter()
            .collect(),
            cover: Some(cover_buf.into_inner()),
        },
    )
    .unwrap();

    let report = bindery_catalogue::bulk::merge_books_with_mode(
        &lib,
        empty_id,
        &[src_id],
        bindery_catalogue::bulk::MergeMode::DeleteOthers,
    )
    .unwrap();
    assert_eq!(report.merged_books, 1);
    assert_eq!(report.added_formats, 1);
    assert_eq!(report.removed_books, 1);

    let opened = Library::open(&lib).unwrap();
    assert_eq!(opened.books.len(), 1);
    let merged = &opened.books[0];
    assert_eq!(merged.id, empty_id);
    assert_eq!(merged.title, "Empty Target");
    assert_eq!(merged.formats.len(), 1);
    assert_eq!(merged.formats[0].name, "MD");
    assert!(merged.cover(&lib).is_some());

    let m = metadata(&lib, empty_id).unwrap();
    assert_eq!(m["publisher"], "Orbit");
    assert_eq!(m["series"], "Star");
    assert_eq!(m["series_index"], 2.0);
    assert_eq!(m["rating"], 4.0);
    assert_eq!(m["tags"], json!(["Primary", "Extra"]));
    assert_eq!(m["identifiers"]["isbn"], "1111111111");
    assert_eq!(m["identifiers"]["google"], "abc");
    assert!(m["comments"].as_str().unwrap().contains("Target note"));
    assert!(m["comments"].as_str().unwrap().contains("Source note"));
    // Source book is recoverable in trash
    assert!(bindery_catalogue::removed(&lib).unwrap().contains(&src_id));
}

#[test]
fn embed_metadata_copy_to_library_delete_custom_column_and_rename_category() {
    let (dir, lib1) = new_library();
    let lib2 = dir.path().join("SecondLib");
    create(&lib2).unwrap();

    // Custom column create & delete
    custom::create(&lib1, "tempcol", "Temp Col", "text", false, json!({})).unwrap();
    assert_eq!(Library::open(&lib1).unwrap().custom_columns.len(), 1);
    custom::delete(&lib1, "#tempcol").unwrap();
    assert!(Library::open(&lib1).unwrap().custom_columns.is_empty());

    // Add real EPUB fixture and update library metadata, then embed metadata into stored EPUB
    let epub = Path::new(env!("CARGO_MANIFEST_DIR")).join("../formats/tests/fixtures/harbour.epub");
    let (id, _) = bindery_catalogue::import_file(&lib1, &epub).unwrap();
    edit(
        &lib1,
        id,
        &fields(&[
            ("title", "Embedded Title"),
            ("publisher", "OldPub"),
            ("tags", "DraftTag, Sci-Fi"),
        ]),
        None,
    )
    .unwrap();

    let embed_rep = bindery_catalogue::bulk::embed_metadata(&lib1, &[id]).unwrap();
    assert_eq!(embed_rep.updated_formats, 1);
    assert!(embed_rep.errors.is_empty());
    let opened1 = Library::open(&lib1).unwrap();
    let stored_epub = opened1.books[0]
        .file(&lib1, &opened1.books[0].formats[0])
        .unwrap();
    assert_eq!(
        bindery_formats::read_metadata(&stored_epub).unwrap().title,
        "Embedded Title"
    );

    // Rename & delete categories globally
    assert_eq!(
        bindery_catalogue::bulk::rename_category(&lib1, "publisher", "OldPub", Some("Orbit"))
            .unwrap(),
        1
    );
    assert_eq!(
        bindery_catalogue::bulk::rename_category(&lib1, "tags", "DraftTag", None).unwrap(),
        1
    );
    let m = metadata(&lib1, id).unwrap();
    assert_eq!(m["publisher"], "Orbit");
    assert_eq!(m["tags"], json!(["Sci-Fi"]));

    // Copy to second library preserves metadata & EPUB format; same-library copy is rejected
    assert!(bindery_catalogue::bulk::copy_to_library(&lib1, &lib1, &[id], false).is_err());
    let copy_rep = bindery_catalogue::bulk::copy_to_library(&lib1, &lib2, &[id], false).unwrap();
    assert_eq!(copy_rep.copied_books, 1);
    assert!(copy_rep.errors.is_empty());
    let opened2 = Library::open(&lib2).unwrap();
    assert_eq!(opened2.books.len(), 1);
    assert_eq!(opened2.books[0].title, "Embedded Title");
    assert_eq!(opened2.books[0].formats.len(), 1);
    assert_eq!(
        metadata(&lib2, opened2.books[0].id).unwrap()["publisher"],
        "Orbit"
    );

    // Exact same-case category rename is a clean no-op
    assert_eq!(
        bindery_catalogue::bulk::rename_category(&lib1, "publisher", "Orbit", Some("Orbit"))
            .unwrap(),
        0
    );

    // Copy to library preserves data/ companion files and matching custom columns
    custom::create(&lib1, "shelf", "Shelf", "text", false, json!({})).unwrap();
    custom::create(&lib2, "shelf", "Shelf", "text", false, json!({})).unwrap();
    edit(&lib1, id, &fields(&[("#shelf", "A-12")]), None).unwrap();
    {
        let d = data_files::BookData::open(&lib1, id).unwrap();
        d.add("notes.txt", std::io::Cursor::new(b"reader note"), false)
            .unwrap();
    }
    let copy2 = bindery_catalogue::bulk::copy_to_library(&lib1, &lib2, &[id], false).unwrap();
    assert_eq!(copy2.copied_books, 1);
    let copied_id = Library::open(&lib2)
        .unwrap()
        .books
        .iter()
        .map(|b| b.id)
        .max()
        .unwrap();
    assert_eq!(metadata(&lib2, copied_id).unwrap()["#shelf"], "A-12");
    let dst_files = data_files::BookData::open(&lib2, copied_id)
        .unwrap()
        .list()
        .unwrap();
    assert_eq!(dst_files.len(), 1);
    assert_eq!(dst_files[0].name, "notes.txt");
}

#[test]
fn pubdate_and_datetime_normalize_to_calibre_utc_without_day_shift() {
    use bindery_catalogue::{UNDEFINED_DATE, display_date, normalize_datetime, normalize_pubdate};

    assert_eq!(
        normalize_pubdate("2024-05-10").unwrap(),
        "2024-05-10 12:00:00+00:00"
    );
    assert_eq!(
        normalize_pubdate("2024-05").unwrap(),
        "2024-05-15 12:00:00+00:00"
    );
    assert_eq!(
        normalize_pubdate("2024").unwrap(),
        "2024-01-01 12:00:00+00:00"
    );
    assert_eq!(
        normalize_pubdate("2024-05-10T00:00:00Z").unwrap(),
        "2024-05-10 12:00:00+00:00"
    );
    assert_eq!(
        normalize_pubdate("2024-05-10T15:30:00+02:00").unwrap(),
        "2024-05-10 13:30:00+00:00"
    );
    assert_eq!(normalize_pubdate("").unwrap(), UNDEFINED_DATE);
    assert_eq!(normalize_pubdate("0101-01-01").unwrap(), UNDEFINED_DATE);
    assert!(normalize_pubdate("not-a-date").is_err());
    assert_eq!(
        normalize_datetime("2024-08-20").unwrap(),
        "2024-08-20 12:00:00+00:00"
    );

    // Display never shifts UTC midnight or UTC noon back a day
    assert_eq!(display_date("2024-05-10 00:00:00+00:00"), "2024-05-10");
    assert_eq!(display_date("2024-05-10 12:00:00+00:00"), "2024-05-10");
    assert_eq!(display_date(UNDEFINED_DATE), "");

    let (dir, lib) = new_library();
    custom::create(&lib, "read_on", "Read On", "datetime", false, json!({})).unwrap();
    let id = add_txt(
        &lib,
        dir.path(),
        "d.txt",
        "body",
        import("Date Book", &["Author"], &[]),
    );
    edit(
        &lib,
        id,
        &fields(&[("pubdate", "2024-05-10"), ("#read_on", "2025-01-20")]),
        None,
    )
    .unwrap();
    let m = metadata(&lib, id).unwrap();
    assert_eq!(m["pubdate"], "2024-05-10 12:00:00+00:00");
    assert_eq!(m["#read_on"], "2025-01-20 12:00:00+00:00");

    // OPF uses W3CDTF 'T' separator for dc:date
    let opf = String::from_utf8(backup_opf(&lib, id).unwrap()).unwrap();
    assert!(
        opf.contains(">2024-05-10T12:00:00+00:00</dc:date>"),
        "{opf}"
    );

    // Export filename formatting never shifts UTC midnight or date-only pubdates by -1 day
    let utc_mid = json!({ "pubdate": "2024-05-10 00:00:00+00:00" });
    assert_eq!(
        export::filename_field(&utc_mid, "pubdate", 1, "%Y-%m-%d").unwrap(),
        "2024-05-10"
    );
    let date_only = json!({ "pubdate": "2024-05-10" });
    assert_eq!(
        export::filename_field(&date_only, "pubdate", 1, "%Y-%m-%d").unwrap(),
        "2024-05-10"
    );

    // Search matches exact calendar date even on stock Calibre UTC-midnight pubdates
    let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
    db.create_scalar_function(
        "title_sort",
        1,
        rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| ctx.get::<String>(0),
    )
    .unwrap();
    db.execute(
        "UPDATE books SET pubdate='2024-05-10 00:00:00+00:00' WHERE id=?",
        [id],
    )
    .unwrap();
    drop(db);
    let opened = Library::open(&lib).unwrap();
    assert!(
        opened
            .search("pubdate:=2024-05-10")
            .matches(&opened.books[0])
    );
    assert!(
        !opened
            .search("pubdate:=2024-05-09")
            .matches(&opened.books[0])
    );

    edit(&lib, id, &fields(&[("pubdate", "")]), None).unwrap();
    assert_eq!(metadata(&lib, id).unwrap()["pubdate"], UNDEFINED_DATE);
}

#[test]
fn parity_title_sort_gpm_templates_custom_series_merge_and_recovery() {
    if run_with_isolated_config(
        "parity_title_sort_gpm_templates_custom_series_merge_and_recovery",
        "BINDERY_PARITY_TITLE_SORT_CHILD",
    ) {
        return;
    }
    // 1. Calibre 9.21 strips leading quote characters independently after article reorder.
    assert_eq!(title_sort("The \"Great\" Gatsby"), "Great\" Gatsby, The");
    assert_eq!(title_sort("\"The Odyssey\""), "Odyssey, The");

    // 2. GPM operator precedence, escaped quotes, nested braces/pipes, for-loop non-collision,
    //    and inlist_field on multi-author lists
    let meta = json!({
        "title": "Harbor",
        "authors": ["Ada Lovelace", "Grace Hopper"],
        "series": "Arc",
        "series_index": 1.5,
    });
    let lookup = |k: &str| -> bindery_catalogue::Result<String> {
        Ok(match k {
            "title" => "Harbor".into(),
            "authors" => "Ada Lovelace & Grace Hopper".into(),
            "series" => "Arc".into(),
            "series_index" => "1.5".into(),
            _ => String::new(),
        })
    };
    let ctx = template::Context {
        metadata: &meta,
        stored: None,
        field: &lookup,
    };
    assert_eq!(ctx.render("program: ('a' & 'b') == 'ab'").unwrap(), "1");
    assert_eq!(ctx.render("program: 'a' & 'b' == 'ab'").unwrap(), "a");
    assert_eq!(ctx.render("program: 'a' & 'b' == 'b'").unwrap(), "a1");
    assert_eq!(ctx.render("program: 'don\\'t'").unwrap(), "don\\'t");
    assert_eq!(
        ctx.render("{title:'if $title == \"}\" then \"a|b\" else \"ok\" fi'}")
            .unwrap(),
        "ok"
    );
    assert_eq!(
        ctx.render("program: r=''; for x in title: r=r&x rof; r")
            .unwrap(),
        "Harbor"
    );
    assert_eq!(
        ctx.render("program: r=''; for x in 'title': r=r&x rof; r")
            .unwrap(),
        "Harbor"
    );
    assert_eq!(
        ctx.render("program: r=''; for x in 'literal_val': r=r&x rof; r")
            .unwrap(),
        "literal_val"
    );
    assert_eq!(
        ctx.render("program: 'Grace Hopper' inlist_field 'authors'")
            .unwrap(),
        "1"
    );
    assert_eq!(ctx.render("{series_index:02d}").unwrap(), "01");
    assert_eq!(
        ctx.render("program: titlecase('the lord of the rings')")
            .unwrap(),
        "The Lord of the Rings"
    );
    assert_eq!(
        ctx.render("program: format_number(1234.5, '{:,.1f}')")
            .unwrap(),
        "1,234.5"
    );
    assert_eq!(
        ctx.render("program: human_readable(1536)").unwrap(),
        "1.5 KB"
    );
    assert_eq!(
        ctx.render("program: human_readable(2097152)").unwrap(),
        "2 MB"
    );
    assert_eq!(
        ctx.render("program: list_sort('c,a,b', 0, ',')").unwrap(),
        "a, b, c"
    );
    assert_eq!(
        ctx.render("program: list_intersection('a,b,c', 'b,c,d', ',')")
            .unwrap(),
        "b, c"
    );
    assert_eq!(
        ctx.render("program: list_difference('a,b,c', 'b', ',')")
            .unwrap(),
        "a, c"
    );
    assert_eq!(
        ctx.render("program: swap_around_articles('The Expanse', ';')")
            .unwrap(),
        "Expanse; The"
    );

    // 3. Custom #<series>_index editing, merge_books preserving custom columns, deleted custom
    //    column OPF cleanup, and Trash restore tolerating deleted custom column
    let (dir, lib) = new_library();
    custom::create(&lib, "arc", "Arc", "series", false, json!({})).unwrap();
    custom::create(&lib, "note", "Note", "text", false, json!({})).unwrap();
    let id1 = add_txt(
        &lib,
        dir.path(),
        "b1.txt",
        "One",
        import("First", &["Author (42)"], &[]),
    );
    let id2 = add_txt(
        &lib,
        dir.path(),
        "b2.txt",
        "Two",
        import(
            "Second",
            &["Author (42)"],
            &[
                ("#arc", "Chronicles"),
                ("#arc_index", "3.5"),
                ("#note", "kept"),
            ],
        ),
    );
    let m2 = metadata(&lib, id2).unwrap();
    assert_eq!(m2["#arc"], "Chronicles");
    assert_eq!(m2["#arc_index"], 3.5);

    bindery_catalogue::bulk::merge_books_with_mode(
        &lib,
        id1,
        &[id2],
        bindery_catalogue::bulk::MergeMode::DeleteOthers,
    )
    .unwrap();
    let merged = metadata(&lib, id1).unwrap();
    assert_eq!(merged["#arc"], "Chronicles");
    assert_eq!(merged["#arc_index"], 3.5);
    assert_eq!(merged["#note"], "kept");

    // Delete custom column while id2 is in Trash; OPF backup removes stale user_metadata,
    // and restoring id2 from Trash still succeeds cleanly.
    custom::delete(&lib, "#note").unwrap();
    let opf = String::from_utf8(backup_opf(&lib, id1).unwrap()).unwrap();
    assert!(!opf.contains("calibre:user_metadata:#note"), "{opf}");
    restore_book(&lib, id2).unwrap();

    // Recovery handles top-level author folders ending in " (42)" cleanly.
    backup_metadata(&lib, true).unwrap();
    fs::remove_file(lib.join("metadata.db")).unwrap();
    let rec = recovery::restore(&lib).unwrap();
    assert_eq!(rec.books, 2);

    // Windows reserved filename sanitization in Save to disk
    let export_dir = dir.path().join("out");
    let opts = export::Options {
        template: "CON/{title}".into(),
        ..Default::default()
    };
    let dest = export::Destination::new(&export_dir, &json!({"title": "NUL"}), 1, &opts).unwrap();
    assert!(dest.directory.ends_with("CON_"), "{:?}", dest.directory);
}

#[test]
fn metadata_opf_prefs_backup_and_embed_cover_parity() {
    let (dir, lib) = new_library();

    // 1. Auto-sync of metadata_db_prefs_backup.json on saved searches, virtual libraries,
    //    and custom column create/delete.
    saved::update(&lib, "unread", Some("not tags:read")).unwrap();
    saved::update_virtual_library(&lib, "scifi", Some("tags:Sci-Fi")).unwrap();
    custom::create(&lib, "read_at", "Read At", "datetime", false, json!({})).unwrap();
    let backup: serde_json::Value =
        serde_json::from_slice(&fs::read(lib.join("metadata_db_prefs_backup.json")).unwrap())
            .unwrap();
    assert_eq!(backup["saved_searches"]["unread"], "not tags:read");
    assert_eq!(backup["virtual_libraries"]["scifi"], "tags:Sci-Fi");
    assert!(backup["field_metadata"]["#read_at"].is_object());

    custom::create(&lib, "tempcol", "Temp", "text", false, json!({})).unwrap();
    let backup_with_temp: serde_json::Value =
        serde_json::from_slice(&fs::read(lib.join("metadata_db_prefs_backup.json")).unwrap())
            .unwrap();
    assert!(backup_with_temp["field_metadata"]["#tempcol"].is_object());
    custom::delete(&lib, "#tempcol").unwrap();
    let backup_after_del: serde_json::Value =
        serde_json::from_slice(&fs::read(lib.join("metadata_db_prefs_backup.json")).unwrap())
            .unwrap();
    assert!(backup_after_del["field_metadata"].get("#tempcol").is_none());

    // 2. ISBN normalization, timestamp editing, and rating scale consistency.
    let id = add_txt(
        &lib,
        dir.path(),
        "book.txt",
        "content",
        import(
            "Multi Author Book",
            &["Jane Austen", "Mary Shelley"],
            &[
                ("identifiers", "isbn:978-0-306-40615-7, doi:10.1000/xyz"),
                ("timestamp", "2026-02-14T10:20:30+02:00"),
                ("rating", "3.5"),
                ("#read_at", "2026-03-01 09:30:00"),
            ],
        ),
    );
    let m = metadata(&lib, id).unwrap();
    assert_eq!(m["identifiers"]["isbn"], "9780306406157");
    assert_eq!(m["identifiers"]["doi"], "10.1000/xyz");
    assert_eq!(m["timestamp"], "2026-02-14 08:20:30+00:00");
    assert_eq!(m["rating"], 3.5);

    // ISBN-10 with lowercase x normalizes to uppercase X without hyphens; invalid ISBN kept trimmed.
    assert_eq!(
        bindery_catalogue::normalize_isbn("0-8044-2957-x"),
        "080442957X"
    );
    assert_eq!(
        bindery_catalogue::normalize_isbn("0-306-40615-2"),
        "0306406152"
    );
    assert_eq!(
        bindery_catalogue::normalize_isbn("  not-an-isbn  "),
        "not-an-isbn"
    );

    // 3. OPF parity:
    //    - calibre:timestamp has timezone suffix (+00:00) even when SQLite stores naive timestamp
    //    - opf:file-as appears only on first dc:creator for multi-author books
    //    - custom datetime column wrapped in {"__class__": "datetime.datetime", "__value__": "...+00:00"}
    //    - repeated edits do not accumulate blank lines
    let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
    db.create_scalar_function(
        "title_sort",
        1,
        rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| ctx.get::<String>(0),
    )
    .unwrap();
    db.execute(
        "UPDATE books SET timestamp='2026-02-14 08:20:30' WHERE id=?",
        [id],
    )
    .unwrap();
    drop(db);

    let opf_str = String::from_utf8(backup_opf(&lib, id).unwrap()).unwrap();
    assert!(
        opf_str.contains(r#"name="calibre:timestamp" content="2026-02-14T08:20:30+00:00""#),
        "{opf_str}"
    );
    assert!(
        opf_str.contains(r#"name="calibre:rating" content="7""#),
        "{opf_str}"
    );
    assert_eq!(
        opf_str.matches("opf:file-as=").count(),
        1,
        "opf:file-as must only be on first dc:creator:\n{opf_str}"
    );
    assert!(opf_str.contains(">Jane Austen</dc:creator>"), "{opf_str}");
    assert!(opf_str.contains(">Mary Shelley</dc:creator>"), "{opf_str}");

    // Parse user_metadata:#read_at JSON from OPF and verify datetime.datetime wrapper.
    let doc = roxmltree::Document::parse(&opf_str).unwrap();
    let um_content = doc
        .descendants()
        .find(|n| {
            n.tag_name().name() == "meta"
                && n.attribute("name") == Some("calibre:user_metadata:#read_at")
        })
        .and_then(|n| n.attribute("content"))
        .unwrap();
    let um_json: serde_json::Value = serde_json::from_str(um_content).unwrap();
    assert_eq!(um_json["#value#"]["__class__"], "datetime.datetime");
    assert_eq!(um_json["#value#"]["__value__"], "2026-03-01T09:30:00+00:00");

    // Verify device_fields still emits plain ISO string for SmartDevice compatibility.
    let dev_fields = custom::device_fields(&lib, Some(id)).unwrap();
    assert_eq!(
        dev_fields["#read_at"]["#value#"],
        "2026-03-01T09:30:00+00:00"
    );

    // Repeated edits must not accumulate blank lines in metadata.opf.
    let book_dir = lib.join(m["path"].as_str().unwrap());
    let mut prev_lines = None;
    for i in 0..5 {
        edit(
            &lib,
            id,
            &fields(&[("comments", &format!("Edit pass {i}"))]),
            None,
        )
        .unwrap();
        let text = fs::read_to_string(book_dir.join("metadata.opf")).unwrap();
        let line_count = text.lines().count();
        if let Some(prev) = prev_lines {
            assert_eq!(
                line_count, prev,
                "Blank lines accumulated on edit {i}:\n{text}"
            );
        }
        prev_lines = Some(line_count);
    }

    // 4. conversion::embed preserves existing embedded cover on EPUB when has_cover == false.
    let epub = Path::new(env!("CARGO_MANIFEST_DIR")).join("../formats/tests/fixtures/harbour.epub");
    let epub_copy = dir.path().join("with_cover.epub");
    fs::copy(&epub, &epub_copy).unwrap();
    // Embed a tiny valid PNG cover into the EPUB first.
    let mut png_bytes = Vec::new();
    image::RgbImage::from_pixel(4, 4, image::Rgb([10, 20, 30]))
        .write_to(
            &mut std::io::Cursor::new(&mut png_bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    bindery_formats::edit_library_metadata(
        &epub_copy,
        std::collections::BTreeMap::new(),
        Some(Some(png_bytes.as_slice())),
        bindery_formats::MetadataTarget::Library,
    )
    .unwrap();
    assert!(
        bindery_formats::read_metadata(&epub_copy)
            .unwrap()
            .cover
            .is_some()
    );

    // Book `id` has has_cover == false; embedding its metadata into `epub_copy` must keep the cover.
    assert_eq!(metadata(&lib, id).unwrap()["has_cover"], false);
    bindery_catalogue::conversion::embed(&lib, id, &epub_copy).unwrap();
    let after = bindery_formats::read_metadata(&epub_copy).unwrap();
    assert_eq!(after.title, "Multi Author Book");
    assert!(
        after.cover.is_some(),
        "embed must preserve existing embedded cover when has_cover == false"
    );
}

#[test]
fn full_text_indexes_epub3_without_changing_its_library_format() {
    let (dir, lib) = new_library();
    let src = dir.path().join("book.epub3");
    build_stored_epub(&src);
    let (id, _) = bindery_catalogue::import_file(&lib, &src).unwrap();
    let result = full_text::search(&lib, "Hello", false).unwrap();
    assert_eq!(result.hits.len(), 1);
    assert_eq!(result.hits[0].book_id, id);
    assert_eq!(result.hits[0].format, "EPUB3");
}

fn build_stored_epub(path: &Path) {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }
    let entries: &[(&str, &[u8])] = &[
        ("mimetype", b"application/epub+zip"),
        (
            "META-INF/container.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#,
        ),
        (
            "content.opf",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:title>Placeholder</dc:title>
    <dc:creator opf:role="aut">Placeholder Author</dc:creator>
    <dc:language>en</dc:language>
    <dc:identifier id="uid">urn:uuid:11111111-1111-1111-1111-111111111111</dc:identifier>
  </metadata>
  <manifest>
    <item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine><itemref idref="ch1"/></spine>
</package>"#,
        ),
        (
            "ch1.xhtml",
            br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Ch1</title></head><body><p>Hello</p></body></html>"#,
        ),
    ];
    let mut out = Vec::new();
    let mut central = Vec::new();
    for &(name, data) in entries {
        let offset = out.len() as u32;
        let crc = crc32(data);
        let len = data.len() as u32;
        let name_bytes = name.as_bytes();
        let name_len = name_bytes.len() as u16;
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // Stored
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // Stored
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    let count = entries.len() as u16;
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    fs::write(path, out).unwrap();
}

#[test]
fn conversion_embed_and_save_book_write_custom_column_user_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("lib");
    create(&lib).unwrap();
    bindery_catalogue::custom::create(&lib, "shelf", "Shelf", "text", false, json!({})).unwrap();
    bindery_catalogue::custom::create(&lib, "genre", "Genre", "text", true, json!({})).unwrap();

    let src_epub = dir.path().join("source.epub");
    build_stored_epub(&src_epub);
    let id = add(
        &lib,
        &src_epub,
        &Import {
            title: "Custom Column Book".into(),
            authors: vec!["Ada Lovelace".into()],
            fields: BTreeMap::from([
                ("#shelf".into(), "Top Shelf".into()),
                ("#genre".into(), "Sci-Fi, Classic".into()),
            ]),
            ..Default::default()
        },
    )
    .unwrap();

    // Verify metadata_with_definitions populates user_metadata while metadata omits it.
    assert!(metadata(&lib, id).unwrap().get("user_metadata").is_none());
    let with_defs = bindery_catalogue::metadata_with_definitions(&lib, id, true).unwrap();
    assert_eq!(with_defs["user_metadata"]["#shelf"]["#value#"], "Top Shelf");
    assert_eq!(
        with_defs["user_metadata"]["#genre"]["is_multiple"]["list_to_ui"],
        ", "
    );

    // 1. conversion::embed writes calibre:user_metadata entries into the EPUB OPF.
    let embedded_epub = dir.path().join("embedded.epub");
    fs::copy(&src_epub, &embedded_epub).unwrap();
    bindery_catalogue::conversion::embed(&lib, id, &embedded_epub).unwrap();
    let embedded_text = String::from_utf8_lossy(&fs::read(&embedded_epub).unwrap()).into_owned();
    assert!(
        embedded_text.contains("calibre:user_metadata:#shelf"),
        "conversion::embed must embed #shelf user_metadata"
    );
    assert!(
        embedded_text.contains("Top Shelf"),
        "conversion::embed must include #shelf value"
    );
    assert!(
        embedded_text.contains("calibre:user_metadata:#genre"),
        "conversion::embed must embed #genre user_metadata"
    );

    // 2. export::Options::save_book also embeds calibre:user_metadata into exported EPUB.
    let out_dir = dir.path().join("export_out");
    let opened = bindery_catalogue::library::Library::open(&lib).unwrap();
    let opts = bindery_catalogue::export::Options {
        template: "{title}".into(),
        update: true,
        opf: false,
        cover: false,
        ..Default::default()
    };
    opts.save_book(&lib, &opened.books[0], &out_dir).unwrap();
    let exported_epub = out_dir.join("Custom Column Book.epub");
    let exported_text = String::from_utf8_lossy(&fs::read(&exported_epub).unwrap()).into_owned();
    assert!(
        exported_text.contains("calibre:user_metadata:#shelf"),
        "save_book must embed #shelf user_metadata"
    );
    assert!(
        exported_text.contains("Top Shelf"),
        "save_book must include #shelf value"
    );
    assert!(
        exported_text.contains("calibre:user_metadata:#genre"),
        "save_book must embed #genre user_metadata"
    );
}

#[test]
fn conversion_preserves_library_metadata_across_writable_formats_without_touching_source() {
    let (dir, lib) = new_library();
    custom::create(&lib, "shelf", "Shelf", "text", false, json!({})).unwrap();

    // Start from a bare TXT file with no embedded metadata, then edit rich library metadata.
    let raw_txt = dir.path().join("raw.txt");
    fs::write(
        &raw_txt,
        "Chapter 1\n\nIt was a bright cold day in April, and the clocks were striking thirteen.",
    )
    .unwrap();
    let cover_bytes = {
        let img = image::RgbaImage::from_pixel(40, 60, image::Rgba([20, 90, 180, 255]));
        let mut buf = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .to_rgb8()
            .write_to(&mut buf, image::ImageFormat::Jpeg)
            .unwrap();
        buf.into_inner()
    };
    let mut imp = import(
        "Edited Library Title",
        &["Ada Lovelace", "Grace Hopper"],
        &[
            ("publisher", "Bindery Press"),
            ("series", "Analytical Engines"),
            ("series_index", "3"),
            ("tags", "History, Computing"),
            ("rating", "4"),
            ("comments", "Curated synopsis from Bindery."),
            ("languages", "eng"),
            ("identifiers", "isbn:9780141036144"),
            ("#shelf", "Favorites"),
        ],
    );
    imp.cover = Some(cover_bytes);
    let id = bindery_catalogue::add(&lib, &raw_txt, &imp).unwrap();

    let opened = bindery_catalogue::library::Library::open(&lib).unwrap();
    let book = &opened.books[0];
    let src = book.file(&lib, &book.formats[0]).unwrap();
    let src_bytes_before = fs::read(&src).unwrap();
    let meta_before = bindery_catalogue::metadata_with_definitions(&lib, id, true).unwrap();

    for ext in [
        "epub",
        "epub3",
        "kepub",
        "kepub.epub",
        "azw3",
        "mobi",
        "pdf",
        "docx",
        "fb2",
        "odt",
        "rtf",
        "pdb",
        "htmlz",
        "txtz",
        "oebzip",
        "kfx",
    ] {
        let dest = dir.path().join(format!("out.{ext}"));
        bindery_catalogue::conversion::convert(&lib, id, &src, &dest)
            .unwrap_or_else(|e| panic!("convert to {ext} failed: {e}"));
        assert!(
            fs::metadata(&dest).unwrap().len() > 0,
            "empty output for {ext}"
        );
        let parsed = bindery_formats::read_metadata(&dest)
            .unwrap_or_else(|e| panic!("read_metadata({ext}) failed: {e}"));
        assert_eq!(
            parsed.title, "Edited Library Title",
            "title mismatch for {ext}"
        );
        if ext != "pdb" {
            assert!(
                parsed.authors.iter().any(|a| a.contains("Ada Lovelace")),
                "author missing for {ext}: {:?}",
                parsed.authors
            );
        }
        if matches!(
            ext,
            "epub" | "epub3" | "kepub" | "kepub.epub" | "htmlz" | "txtz" | "oebzip"
        ) {
            assert_eq!(
                parsed.series.as_deref(),
                Some("Analytical Engines"),
                "{ext}"
            );
            assert_eq!(parsed.series_index, Some(3.0), "{ext}");
            assert_eq!(parsed.publisher.as_deref(), Some("Bindery Press"), "{ext}");
            assert!(parsed.tags.iter().any(|t| t == "Computing"), "{ext}");
            let archive = bindery_formats::ebook_rs::EpubArchive::open(&dest).unwrap();
            let files = archive.list_files();
            if matches!(ext, "epub" | "epub3" | "kepub" | "kepub.epub" | "oebzip") {
                assert!(
                    !files.iter().any(|n| n.ends_with("cover_override.jpg")),
                    "{ext} must not leave a duplicate cover_override.jpg: {files:?}"
                );
            }
            let opf_name = files
                .into_iter()
                .find(|n| n.ends_with(".opf"))
                .unwrap_or_else(|| panic!("{ext} has no .opf entry"));
            let opf_text = archive.read_string(&opf_name).unwrap();
            assert!(
                opf_text.contains("calibre:user_metadata")
                    && opf_text.contains("#shelf")
                    && opf_text.contains("Favorites"),
                "{ext} missing custom column in OPF: {opf_text}"
            );
        }
    }

    // Outputs (including non-writable md and html, plus kfx) also receive Bindery's edited library metadata
    // when converting from a writable source format (like EPUB) without touching that source.
    let epub_src = dir.path().join("out.epub");
    let epub_src_before = fs::read(&epub_src).unwrap();
    let mut updated_fields = BTreeMap::new();
    updated_fields.insert("publisher".into(), "Updated Press".into());
    updated_fields.insert(
        "comments".into(),
        "Updated description from Bindery.".into(),
    );
    updated_fields.insert("languages".into(), "fra".into());
    bindery_catalogue::edit(&lib, id, &updated_fields, None).unwrap();
    for ext in ["kfx", "md", "html"] {
        let dest = dir.path().join(format!("from_epub.{ext}"));
        bindery_catalogue::conversion::convert(&lib, id, &epub_src, &dest)
            .unwrap_or_else(|e| panic!("convert epub->{ext} failed: {e}"));
        let parsed = bindery_formats::read_metadata(&dest)
            .unwrap_or_else(|e| panic!("read_metadata({ext}) failed: {e}"));
        assert_eq!(parsed.title, "Edited Library Title", "{ext}");
        assert!(
            parsed.authors.iter().any(|a| a.contains("Ada Lovelace"))
                && parsed.authors.iter().any(|a| a.contains("Grace Hopper")),
            "{ext} lost co-author: {:?}",
            parsed.authors
        );
        if ext == "kfx" {
            assert_eq!(parsed.publisher.as_deref(), Some("Updated Press"), "kfx");
            assert!(
                parsed
                    .comments
                    .as_deref()
                    .is_some_and(|c| c.contains("Updated description")),
                "kfx comments: {:?}",
                parsed.comments
            );
            assert!(
                parsed.languages.iter().any(|l| l == "fra"),
                "kfx languages: {:?}",
                parsed.languages
            );
        }
    }
    // Converting from DOCX/MOBI to a non-writable format like OEB still preserves the library cover.
    for src_ext in ["docx", "mobi"] {
        let src_fmt = dir.path().join(format!("out.{src_ext}"));
        let oeb_dest = dir.path().join(format!("from_{src_ext}.oeb"));
        bindery_catalogue::conversion::convert(&lib, id, &src_fmt, &oeb_dest)
            .unwrap_or_else(|e| panic!("convert {src_ext}->oeb failed: {e}"));
        let oeb_meta = bindery_formats::read_metadata(&oeb_dest).unwrap();
        assert!(
            oeb_meta.cover.is_some(),
            "{src_ext}->oeb lost library cover"
        );
        assert!(
            oeb_meta.authors.iter().any(|a| a.contains("Ada Lovelace"))
                && oeb_meta.authors.iter().any(|a| a.contains("Grace Hopper")),
            "{src_ext}->oeb authors: {:?}",
            oeb_meta.authors
        );
    }
    assert_eq!(fs::read(&epub_src).unwrap(), epub_src_before);

    // Source format and original title/authors/series/custom columns must remain untouched.
    assert_eq!(fs::read(&src).unwrap(), src_bytes_before);
    let meta_after = bindery_catalogue::metadata_with_definitions(&lib, id, true).unwrap();
    assert_eq!(meta_after["title"], meta_before["title"]);
    assert_eq!(meta_after["authors"], meta_before["authors"]);
    assert_eq!(meta_after["series"], meta_before["series"]);
    assert_eq!(meta_after["user_metadata"], meta_before["user_metadata"]);
}

#[test]
fn restore_title_sort_search_timestamp_and_series_sort() {
    if run_with_isolated_config(
        "restore_title_sort_search_timestamp_and_series_sort",
        "BINDERY_RESTORE_TITLE_SORT_CHILD",
    ) {
        return;
    }
    let (dir, lib) = new_library();
    let txt = dir.path().join("book.txt");
    fs::write(&txt, "body").unwrap();
    let id = add(
        &lib,
        &txt,
        &Import {
            title: "The Voyage".into(),
            authors: vec!["Ana Garcia".into()],
            fields: fields(&[
                ("title_sort", "Custom Sort Order"),
                ("series", "The Great Cycle"),
                ("series_index", "2"),
            ]),
            cover: None,
        },
    )
    .unwrap();

    // metadata() populates series_sort for composite/template consumers
    let m = metadata(&lib, id).unwrap();
    assert_eq!(m["series_sort"], "Great Cycle, The");

    // timestamp: is an alias for date: in search
    let opened = Library::open(&lib).unwrap();
    assert!(opened.search("timestamp:true").matches(&opened.books[0]));

    // Trash remove + restore preserves custom title_sort
    remove(&lib, id).unwrap();
    restore_book(&lib, id).unwrap();
    let restored = metadata(&lib, id).unwrap();
    assert_eq!(restored["title_sort"], "Custom Sort Order");
}

#[test]
fn annotations_stock_calibre_compat_tombstones_preserve_fields_and_fts_wildcards() {
    use bindery_catalogue::annotations::{self, NewAnnotation};

    let (dir, lib) = new_library();
    let id = add_txt(
        &lib,
        dir.path(),
        "book.txt",
        "text",
        import("Calibre Compat", &["Author"], &[]),
    );

    // underline and note MUST store annot_type = 'highlight' in SQLite for stock Calibre compat
    let u = annotations::add(
        &lib,
        &NewAnnotation {
            book_id: id,
            format: "epub".into(),
            annot_type: "underline".into(),
            highlighted_text: "Underlined passage".into(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(u.annot_type, "underline");
    assert_eq!(u.raw_data["type"], "highlight");
    assert_eq!(u.raw_data["style"]["kind"], "decoration");
    assert_eq!(u.raw_data["style"]["which"], "underline");

    let n = annotations::add(
        &lib,
        &NewAnnotation {
            book_id: id,
            format: "epub".into(),
            annot_type: "note".into(),
            notes: "Standalone margin note".into(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(n.annot_type, "note");
    assert_eq!(n.raw_data["type"], "highlight");

    // Verify SQLite column ONLY contains 'highlight' or 'bookmark'
    let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
    let db_types: Vec<String> = db
        .prepare("SELECT DISTINCT annot_type FROM annotations ORDER BY annot_type")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(db_types, vec!["highlight"]);

    // Insert a stock Calibre soft-delete tombstone row directly
    db.execute(
        "INSERT INTO annotations(book, format, user_type, user, timestamp, annot_id, annot_type, annot_data, searchable_text)
         VALUES(?1, 'EPUB', 'local', 'viewer', 1700000000.0, 'tombstone-1', 'highlight',
                '{\"type\":\"highlight\",\"uuid\":\"tombstone-1\",\"highlighted_text\":\"Ghost text\",\"removed\":true}',
                'Ghost text')",
        [id],
    )
    .unwrap();
    drop(db);

    // Tombstone is hidden from list, search, and Library::open annotations search
    assert_eq!(
        annotations::list(&lib, Some(id), None, None).unwrap().len(),
        2
    );
    assert_eq!(
        annotations::list(&lib, Some(id), None, Some("note"))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        annotations::list(&lib, Some(id), None, Some("underline"))
            .unwrap()
            .len(),
        1
    );
    assert!(
        annotations::search(&lib, "Ghost", false, None)
            .unwrap()
            .is_empty()
    );
    let opened = Library::open(&lib).unwrap();
    assert!(!opened.search("annotations:Ghost").matches(&opened.books[0]));
    assert!(
        opened
            .search("annotations:Standalone")
            .matches(&opened.books[0])
    );

    // Wildcard queries like "*" and "Under**" never fail with FTS5 syntax errors
    assert_eq!(
        annotations::search(&lib, "*", false, Some(id))
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        annotations::search(&lib, "***", false, Some(id))
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        annotations::search(&lib, "Under**", false, Some(id))
            .unwrap()
            .len(),
        1
    );

    // import_calibre_json preserves stock Calibre CFI/spine/toc/style/timestamp fields and skips removed=true
    let calibre_json = json!({
        "version": 1,
        "type": "calibre_annotation_collection",
        "annotations": [
            {
                "type": "highlight",
                "uuid": "cal-cfi-1",
                "highlighted_text": "Rich highlight",
                "notes": "CFI note",
                "start_cfi": "/2/4/2/1:0",
                "end_cfi": "/2/4/2/1:14",
                "spine_index": 3,
                "spine_name": "chapter3.xhtml",
                "toc_family_titles": ["Part I", "Chapter 3"],
                "pos_type": "epubcfi",
                "style": { "kind": "color", "which": "green" },
                "timestamp": "2024-06-15T10:20:30+00:00"
            },
            {
                "type": "highlight",
                "uuid": "cal-removed-1",
                "highlighted_text": "Deleted in Calibre",
                "removed": true
            }
        ]
    })
    .to_string();
    let (imported, _) =
        annotations::import_calibre_json_scoped(&lib, Some(id), "EPUB", &calibre_json).unwrap();
    assert_eq!(imported, 1);
    let loaded = annotations::list(&lib, Some(id), None, None)
        .unwrap()
        .into_iter()
        .find(|a| a.annot_id == "cal-cfi-1")
        .unwrap();
    assert_eq!(loaded.raw_data["start_cfi"], "/2/4/2/1:0");
    assert_eq!(loaded.raw_data["end_cfi"], "/2/4/2/1:14");
    assert_eq!(loaded.raw_data["spine_index"], 3);
    assert_eq!(loaded.raw_data["spine_name"], "chapter3.xhtml");
    assert_eq!(
        loaded.raw_data["toc_family_titles"],
        json!(["Part I", "Chapter 3"])
    );
    assert_eq!(loaded.raw_data["pos_type"], "epubcfi");
    assert_eq!(loaded.raw_data["timestamp"], "2024-06-15T10:20:30+00:00");
}

#[test]
fn composite_columns_library_open_fields_and_is_names_escaping() {
    if run_with_isolated_config(
        "composite_columns_library_open_fields_and_is_names_escaping",
        "BINDERY_COMPOSITE_FIELDS_CHILD",
    ) {
        return;
    }
    let (dir, lib) = new_library();
    custom::create(
        &lib,
        "people",
        "People",
        "text",
        true,
        json!({"is_names": true}),
    )
    .unwrap();
    custom::create(
        &lib,
        "meta_check",
        "Meta Check",
        "composite",
        false,
        json!({"composite_template": "{has_cover}|{languages}|{series_sort}"}),
    )
    .unwrap();
    custom::create(
        &lib,
        "people_copy",
        "People Copy",
        "composite",
        true,
        json!({"composite_template": "{#people}", "is_names": true}),
    )
    .unwrap();
    let id_bare = add_txt(
        &lib,
        dir.path(),
        "bare.txt",
        "body",
        import("Bare Book", &["Alice"], &[]),
    );
    let id_full = add_txt(
        &lib,
        dir.path(),
        "full.txt",
        "body",
        import(
            "Full Book",
            &["Bob"],
            &[
                ("languages", "eng"),
                ("series", "The Horizon"),
                ("#people", "Smith && Sons & Jane Doe"),
            ],
        ),
    );
    let opened = Library::open(&lib).unwrap();
    let bare = opened.books.iter().find(|b| b.id == id_bare).unwrap();
    assert_eq!(
        bare.extra["#meta_check"],
        vec!["No||"],
        "must not emit TEMPLATE ERROR for missing has_cover/languages/series_sort"
    );
    let full = opened.books.iter().find(|b| b.id == id_full).unwrap();
    assert_eq!(full.extra["#meta_check"], vec!["No|eng|Horizon, The"]);
    assert_eq!(
        full.extra["#people_copy"],
        vec!["Smith & Sons", "Jane Doe"],
        "is_names composite must split on & respecting && escaping"
    );
}

#[test]
fn stock_trash_skips_metadata_json_and_cross_schema_restore_and_nullable_has_cover() {
    let (dir, lib) = new_library();
    let id1 = add_txt(
        &lib,
        dir.path(),
        "a.txt",
        "body1",
        import("Trashed Book", &["Author"], &[]),
    );
    // Test nullable has_cover in metadata() and format_change()
    {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        db.create_scalar_function(
            "title_sort",
            1,
            rusqlite::functions::FunctionFlags::SQLITE_UTF8,
            |c| c.get::<String>(0),
        )
        .unwrap();
        db.execute("UPDATE books SET has_cover = NULL WHERE id = ?", [id1])
            .unwrap();
    }
    let m = metadata(&lib, id1).unwrap();
    assert_eq!(m["has_cover"], false);
    let extra = dir.path().join("extra.md");
    fs::write(&extra, "# hello").unwrap();
    attach_format(&lib, id1, &extra, false).unwrap();

    // Remove id1, then simulate stock Calibre trash by deleting rune_trash and adding metadata.json
    remove(&lib, id1).unwrap();
    {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        db.execute("DELETE FROM rune_trash WHERE id = ?", [id1])
            .unwrap();
    }
    let trash_dir = lib.join(format!(".caltrash/b/{id1}"));
    fs::write(
        trash_dir.join("metadata.json"),
        r#"{"title":"Trashed Book"}"#,
    )
    .unwrap();
    restore_book(&lib, id1).unwrap();
    let restored = metadata(&lib, id1).unwrap();
    let fmts: Vec<&str> = restored["formats"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect();
    assert!(
        !fmts.contains(&"JSON"),
        "metadata.json must not register as JSON format: {fmts:?}"
    );
    let book_dir = lib.join(restored["path"].as_str().unwrap());
    assert!(
        !book_dir.join("metadata.json").exists(),
        "stock Calibre metadata.json must not be copied into book dir"
    );

    // Cross-schema restore: inject legacy v26 columns (flags, isbn, lccn) into rune_trash snapshot
    let id2 = add_txt(
        &lib,
        dir.path(),
        "b.txt",
        "body2",
        import(
            "Cross Schema",
            &["Author"],
            &[("title_sort", "Custom, Sort")],
        ),
    );
    let orig_uuid = metadata(&lib, id2).unwrap()["uuid"]
        .as_str()
        .unwrap()
        .to_owned();
    remove(&lib, id2).unwrap();
    {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        let raw: Vec<u8> = db
            .query_row("SELECT records FROM rune_trash WHERE id = ?", [id2], |r| {
                r.get(0)
            })
            .unwrap();
        let mut snap: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        let books_tbl = snap["tables"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|t| t["name"] == "books")
            .unwrap();
        // Insert legacy columns BEFORE uuid/sort so indices shift!
        books_tbl["columns"]
            .as_array_mut()
            .unwrap()
            .insert(1, json!("flags"));
        books_tbl["columns"]
            .as_array_mut()
            .unwrap()
            .insert(2, json!("isbn"));
        for row in books_tbl["rows"].as_array_mut().unwrap() {
            row.as_array_mut().unwrap().insert(1, json!({"Integer": 1}));
            row.as_array_mut().unwrap().insert(2, json!({"Text": ""}));
        }
        let updated = serde_json::to_vec(&snap).unwrap();
        db.execute(
            "UPDATE rune_trash SET records = ? WHERE id = ?",
            rusqlite::params![updated, id2],
        )
        .unwrap();
    }
    restore_book(&lib, id2).unwrap();
    let restored2 = metadata(&lib, id2).unwrap();
    assert_eq!(restored2["uuid"], orig_uuid);
    assert_eq!(restored2["title_sort"], "Custom, Sort");

    // empty_trash clears rune_trash table too
    remove(&lib, id2).unwrap();
    assert!(bindery_catalogue::bulk::empty_trash(&lib).unwrap() >= 1);
    let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
    let leftover: i64 = db
        .query_row("SELECT COUNT(*) FROM rune_trash", [], |r| r.get(0))
        .unwrap();
    assert_eq!(leftover, 0);
}

#[test]
fn custom_delete_drops_views_and_recovery_rebuilds_field_metadata() {
    let (dir, lib) = new_library();
    let id_a = custom::create(&lib, "col_a", "Col A", "text", true, json!({})).unwrap();
    let id_b = custom::create(&lib, "col_b", "Col B", "text", true, json!({})).unwrap();
    assert_eq!(id_a, 1);
    assert_eq!(id_b, 2);

    // Delete #col_a and verify tag_browser views are dropped
    custom::delete(&lib, "col_a").unwrap();
    let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
    let dangling: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='view' AND name LIKE '%custom_column_1%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        dangling, 0,
        "tag_browser views for deleted custom column must be dropped"
    );
    drop(db);

    // Verify metadata_db_prefs_backup.json uses clean field_metadata (is_multiple dict, no #value#/#extra#)
    let prefs: serde_json::Value =
        serde_json::from_slice(&fs::read(lib.join("metadata_db_prefs_backup.json")).unwrap())
            .unwrap();
    let col_b_meta = &prefs["field_metadata"]["#col_b"];
    assert!(col_b_meta["is_multiple"].is_object());
    assert!(col_b_meta.get("is_multiple2").is_none());
    assert!(col_b_meta.get("#value#").is_none());
    assert!(col_b_meta.get("#extra#").is_none());

    // Clone settings: #col_b gets new id = 1, and field_metadata must reflect colnum=1, custom_column_1
    let cloned = dir.path().join("cloned_lib");
    recovery::clone_settings(&lib, &cloned).unwrap();
    let cdb = rusqlite::Connection::open(cloned.join("metadata.db")).unwrap();
    let fm_str: String = cdb
        .query_row(
            "SELECT val FROM preferences WHERE key='field_metadata'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let fm: serde_json::Value = serde_json::from_str(&fm_str).unwrap();
    assert_eq!(fm["#col_b"]["colnum"], 1);
    assert_eq!(fm["#col_b"]["table"], "custom_column_1");
    assert!(fm["#col_b"]["is_multiple"].is_object());

    // Restore: also rebuilds field_metadata to match reassigned custom_columns.id
    let book_id = add_txt(
        &lib,
        dir.path(),
        "book.txt",
        "hello",
        import("Sidecar Book", &["Author"], &[("#col_b", "Alpha")]),
    );
    assert!(book_id > 0);
    let rep = recovery::restore(&lib).unwrap();
    assert_eq!(rep.books, 1);
    let rdb = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
    let rfm_str: String = rdb
        .query_row(
            "SELECT val FROM preferences WHERE key='field_metadata'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let rfm: serde_json::Value = serde_json::from_str(&rfm_str).unwrap();
    assert_eq!(rfm["#col_b"]["colnum"], 1);
    assert_eq!(rfm["#col_b"]["table"], "custom_column_1");
}

#[test]
fn case_only_category_renames_and_copy_to_library_safety() {
    if run_with_isolated_config(
        "case_only_category_renames_and_copy_to_library_safety",
        "BINDERY_CASE_ONLY_CAT_CHILD",
    ) {
        return;
    }
    use bindery_catalogue::bulk;
    let (dir, lib) = new_library();
    let id1 = add_txt(
        &lib,
        dir.path(),
        "1.txt",
        "one",
        import(
            "Book One",
            &["frank herbert"],
            &[("tags", "scifi"), ("series", "dune"), ("publisher", "ace")],
        ),
    );
    let id2 = add_txt(
        &lib,
        dir.path(),
        "2.txt",
        "two",
        import(
            "Book Two",
            &["frank herbert"],
            &[("tags", "scifi"), ("series", "dune"), ("publisher", "ace")],
        ),
    );

    assert_eq!(
        bulk::rename_category(&lib, "tags", "scifi", Some("SciFi")).unwrap(),
        2
    );
    assert_eq!(
        bulk::rename_category(&lib, "series", "dune", Some("Dune")).unwrap(),
        2
    );
    assert_eq!(
        bulk::rename_category(&lib, "publisher", "ace", Some("Ace")).unwrap(),
        2
    );
    assert_eq!(
        bulk::rename_category(&lib, "authors", "frank herbert", Some("Frank Herbert")).unwrap(),
        2
    );

    let m1 = metadata(&lib, id1).unwrap();
    let m2 = metadata(&lib, id2).unwrap();
    assert_eq!(m1["tags"], json!(["SciFi"]));
    assert_eq!(m2["tags"], json!(["SciFi"]));
    assert_eq!(m1["series"], "Dune");
    assert_eq!(m1["publisher"], "Ace");
    assert_eq!(m1["authors"], json!(["Frank Herbert"]));
    assert_eq!(m1["author_sort"], "Herbert, Frank");

    // copy_to_library(delete_after=true) refuses to delete source when a format file is missing on disk
    let dst = dir.path().join("dst_lib");
    create(&dst).unwrap();
    let opened = Library::open(&lib).unwrap();
    let b1 = opened.books.iter().find(|b| b.id == id1).unwrap();
    let missing_file = b1.file(&lib, &b1.formats[0]).unwrap();
    fs::remove_file(&missing_file).unwrap();

    let copy_rep = bulk::copy_to_library(&lib, &dst, &[id1], true).unwrap();
    assert!(!copy_rep.errors.is_empty());
    assert_eq!(
        copy_rep.deleted_books, 0,
        "must not delete source when format file is missing"
    );
    assert!(metadata(&lib, id1).is_ok());
}

#[test]
fn gpm_precedence_set_globals_and_for_loop_isolation() {
    let meta = json!({
        "title": "Dune",
        "authors": ["Frank Herbert"],
        "tags": ["authors", "classic"],
    });
    let lookup = |k: &str| -> bindery_catalogue::Result<String> {
        Ok(match k {
            "title" => "Dune".into(),
            "authors" => "Frank Herbert".into(),
            "tags" => "authors, classic".into(),
            _ => String::new(),
        })
    };
    let ctx = template::Context {
        metadata: &meta,
        stored: None,
        field: &lookup,
    };

    // & binds looser than == and + (Calibre precedence: || < && < ! < & < comparisons < +,- < *,/)
    assert_eq!(ctx.render("program: 'a' & 'b' == 'ab'").unwrap(), "a");
    assert_eq!(ctx.render("program: 'a' & 'b' == 'b'").unwrap(), "a1");
    assert_eq!(ctx.render("program: ('a' & 'b') == 'ab'").unwrap(), "1");
    assert_eq!(ctx.render("program: 'x' & 1 + 2").unwrap(), "x3");
    assert_eq!(ctx.render("program: !'a' & 'b' == 'ab'").unwrap(), "");

    // set_globals(x = 'new') uses existing local x = 'old' lazily (Calibre 791871a5),
    // and evaluates the default only when x is absent from locals.
    assert_eq!(
        ctx.render("program: x = 'old'; set_globals(x = 'new'); globals(x); x")
            .unwrap(),
        "old"
    );
    assert_eq!(
        ctx.render("program: set_globals(z = 'new'); globals(z); z")
            .unwrap(),
        "new"
    );
    // set_globals(x) copies local variable x to global x
    assert_eq!(
        ctx.render("program: y = 'from_local'; set_globals(y); y = 'changed'; globals(y); y")
            .unwrap(),
        "from_local"
    );

    // for t in $tags does NOT re-resolve a tag literally named "authors" as metadata["authors"]
    assert_eq!(
        ctx.render("program: out = ''; for t in $tags: out = out & '[' & t & ']' rof; out")
            .unwrap(),
        "[authors][classic]"
    );
    // Bare variable matching a metadata field name still iterates that metadata field
    assert_eq!(
        ctx.render("program: out = ''; for a in authors: out = out & a rof; out")
            .unwrap(),
        "Frank Herbert"
    );
}

#[test]
fn search_pages_quoted_colons_vl_ci_and_user_categories() {
    if run_with_isolated_config(
        "search_pages_quoted_colons_vl_ci_and_user_categories",
        "BINDERY_SEARCH_PAGES_VL_CATS_CHILD",
    ) {
        return;
    }
    let (dir, lib) = new_library();
    let id1 = add_txt(
        &lib,
        dir.path(),
        "1.txt",
        "one",
        import(
            "Date: 1984",
            &["George Orwell"],
            &[("tags", "SciFi, .hidden")],
        ),
    );
    let id2 = add_txt(
        &lib,
        dir.path(),
        "2.txt",
        "two",
        import(
            "Other Book",
            &["Author"],
            &[("tags", "History, hidden.sub")],
        ),
    );
    {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        // id1 has pages = 0 (unscanned), id2 has pages = 320
        db.execute(
            "INSERT OR REPLACE INTO books_pages_link(book, pages, algorithm, format, format_size, needs_scan) VALUES(?1, 0, 0, 'TXT', 3, 1)",
            [id1],
        )
        .unwrap();
        db.execute(
            "INSERT OR REPLACE INTO books_pages_link(book, pages, algorithm, format, format_size, needs_scan) VALUES(?1, 320, 0, 'TXT', 3, 0)",
            [id2],
        )
        .unwrap();
        db.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES('virtual_libraries', ?)",
            [json!({"SciFiShelf": "tags:=SciFi"}).to_string()],
        )
        .unwrap();
        db.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES('user_categories', ?)",
            [json!({
                "Favorites": [["SciFi", "tags", 0], [".hidden", "tags", 0]],
                "Favorites.Sub": [["History", "tags", 0]]
            })
            .to_string()],
        )
        .unwrap();
    }

    let opened = Library::open(&lib).unwrap();
    let b1 = opened.books.iter().find(|b| b.id == id1).unwrap();
    let b2 = opened.books.iter().find(|b| b.id == id2).unwrap();

    // pages:true / pages:false / pages:<10 ignore pages <= 0
    assert!(!opened.search("pages:true").matches(b1));
    assert!(opened.search("pages:false").matches(b1));
    assert!(!opened.search("pages:<10").matches(b1));
    assert!(opened.search("pages:true").matches(b2));
    assert!(opened.search("pages:>200").matches(b2));

    // Quoted unqualified strings with colons are NOT split into fielded searches
    assert!(opened.search("\"Date: 1984\"").matches(b1));
    assert!(!opened.search("\"Date: 1984\"").matches(b2));
    assert!(opened.search("title:\"Date: 1984\"").matches(b1));

    // vl: is case-insensitive and strips optional leading '='
    assert!(opened.search("vl:scifishelf").matches(b1));
    assert!(opened.search("vl:=SCIFISHELF").matches(b1));
    assert!(!opened.search("vl:=scifishelf").matches(b2));

    // @category:val handles true, false, specific value, and leading '.' values without hierarchy misparse
    assert!(opened.search("@favorites:true").matches(b1));
    assert!(!opened.search("@favorites:true").matches(b2));
    assert!(opened.search("@favorites:.true").matches(b2));
    assert!(!opened.search("@favorites:bogus").matches(b1));
    assert!(!opened.search("@favorites:bogus").matches(b2));
    assert!(opened.search("@favorites:scifi").matches(b1));
    assert!(!opened.search("@favorites:scifi").matches(b2));
    // Leading '.' member '.hidden' must match b1 (exact '.hidden') and NOT b2 ('hidden.sub')
    assert!(opened.search("@favorites:.hidden").matches(b1));
    assert!(!opened.search("@favorites:.hidden").matches(b2));
}

#[test]
fn normalize_datetime_windows_names_and_catalog_identifiers() {
    use bindery_catalogue::{UNDEFINED_DATE, bulk, normalize_datetime, wireless_sync};

    // normalize_datetime preserves explicit full midnight timestamps and accepts +0000/-0500
    assert_eq!(
        normalize_datetime("2024-06-15T00:00:00Z").unwrap(),
        "2024-06-15 00:00:00+00:00"
    );
    assert_eq!(
        normalize_datetime("2024-06-15T00:00:00+0000").unwrap(),
        "2024-06-15 00:00:00+00:00"
    );
    assert_eq!(
        normalize_datetime("2024-06-15T10:30:00-0500").unwrap(),
        "2024-06-15 15:30:00+00:00"
    );
    assert_eq!(
        normalize_datetime("2024-06-15").unwrap(),
        "2024-06-15 12:00:00+00:00"
    );

    // Windows reserved names with extensions / spaces before dot & trailing dots/spaces
    let (dir, lib) = new_library();
    let id_con = add_txt(
        &lib,
        dir.path(),
        "source.txt",
        "body",
        import("Author . .", &["CON .foo"], &[]),
    );
    let m_con = metadata(&lib, id_con).unwrap();
    let p_con = m_con["path"].as_str().unwrap();
    assert!(
        p_con.starts_with("CONw .foo/"),
        "reserved stem before dot must be modified: {p_con}"
    );
    assert!(
        !p_con.contains("Author . ("),
        "trailing spaces/dots must be trimmed: {p_con}"
    );

    let out_dir = dir.path().join("export_out");
    let opts = export::Options {
        template: "CON .foo/{title}".into(),
        ..Default::default()
    };
    let long_title = "a".repeat(260);
    let dest = export::Destination::new(
        &out_dir,
        &json!({"title": long_title, "authors": ["A"]}),
        1,
        &opts,
    )
    .unwrap();
    assert!(
        dest.directory.ends_with("CON_ .foo"),
        "{:?}",
        dest.directory
    );
    dest.format("epub", |p| Ok(fs::write(p, b"epub")?)).unwrap();

    // Catalog: UNDEFINED_DATE emits no year/month, no volume without series, escapes file path
    edit(&lib, id_con, &fields(&[("pubdate", "")]), None).unwrap();
    assert_eq!(metadata(&lib, id_con).unwrap()["pubdate"], UNDEFINED_DATE);
    let bib_path = dir.path().join("out.bib");
    catalog::generate(&lib, &[id_con], &bib_path, "Cat", "all", "id").unwrap();
    let bib = fs::read_to_string(&bib_path).unwrap();
    assert!(bib.contains("@misc{"), "{bib}");
    assert!(
        !bib.contains("year = \"101\"") && !bib.contains("year = \"100\""),
        "{bib}"
    );
    assert!(!bib.contains("volume = "), "{bib}");

    // Identifiers with calibre:non-numeric, uuid:other, and comma+colon survive recovery, merge, and copy
    let id_a = add_txt(
        &lib,
        dir.path(),
        "ida.txt",
        "a",
        import("IDs A", &["Author"], &[]),
    );
    let id_b = add_txt(
        &lib,
        dir.path(),
        "idb.txt",
        "b",
        import("IDs B", &["Author"], &[]),
    );
    {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        db.execute(
            "INSERT INTO identifiers(book, type, val) VALUES(?1, 'calibre', 'not-a-number')",
            [id_a],
        )
        .unwrap();
        db.execute(
            "INSERT INTO identifiers(book, type, val) VALUES(?1, 'uri', 'https://example.com/a,k:v')",
            [id_b],
        )
        .unwrap();
    }
    backup_metadata(&lib, true).unwrap();
    let rec = recovery::restore(&lib).unwrap();
    assert!(rec.books >= 3, "problems: {:?}", rec.problems);
    let m_b = metadata(&lib, id_b).unwrap();
    assert_eq!(m_b["identifiers"]["uri"], "https://example.com/a,k:v");

    // Merge id_b into id_a preserves comma+colon identifier
    bulk::merge_books_with_mode(&lib, id_a, &[id_b], bulk::MergeMode::KeepOthers).unwrap();
    assert_eq!(
        metadata(&lib, id_a).unwrap()["identifiers"]["uri"],
        "https://example.com/a,k:v"
    );

    // Copy to library preserves comma+colon identifier
    let dst = dir.path().join("id_dst");
    create(&dst).unwrap();
    bulk::copy_to_library(&lib, &dst, &[id_a], false).unwrap();
    let dst_lib = Library::open(&dst).unwrap();
    let copied = metadata(&dst, dst_lib.books[0].id).unwrap();
    assert_eq!(copied["identifiers"]["uri"], "https://example.com/a,k:v");

    // Plugboard custom rating divides by 2.0
    let boards = json!({"epub": {"any device": [["{#stars}", "title"]]}});
    let book_meta = json!({
        "title": "Old",
        "#stars": 8,
        "user_metadata": { "#stars": { "datatype": "rating", "#value#": 8 } }
    });
    let applied =
        plugboard::apply_with_stored(&book_meta, &boards, "epub", "save_to_disk", None).unwrap();
    assert_eq!(applied["title"], "4");

    // Wireless sync unwraps JsonCodec datetime dicts
    custom::create(&dst, "readdate", "Read Date", "datetime", false, json!({})).unwrap();
    let cid = dst_lib.books[0].id;
    let cmeta = metadata(&dst, cid).unwrap();
    let sync_dec = wireless_sync::synchronize_inventory(
        &dst,
        None,
        &json!({"isReadDateSyncCol": "#readdate"}),
        &[json!({
            "uuid": cmeta["uuid"],
            "last_modified": {"__class__": "datetime.datetime", "__value__": cmeta["last_modified"]},
            "_sync_type_": 2,
            "_last_read_date_": {"__class__": "datetime.datetime", "__value__": "2026-04-01T12:00:00+00:00"}
        })],
        chrono::Utc::now(),
    )
    .unwrap()
    .pop()
    .unwrap();
    assert!(sync_dec.changed);
    assert_eq!(
        metadata(&dst, cid).unwrap()["#readdate"],
        "2026-04-01 12:00:00+00:00"
    );

    // Unsupported future schema version (> CURRENT) is rejected clearly
    let future_lib = dir.path().join("future_lib");
    create(&future_lib).unwrap();
    {
        let db = rusqlite::Connection::open(future_lib.join("metadata.db")).unwrap();
        db.pragma_update(None, "user_version", 99).unwrap();
    }
    let err = Library::open(&future_lib).unwrap_err();
    assert!(
        err.contains("Unsupported calibre library schema version 99"),
        "{err}"
    );
}

#[test]
fn conversion_embed_clears_stale_user_metadata_when_library_has_no_custom_columns() {
    use bindery_catalogue::conversion;

    let (dir, lib) = new_library();
    let epub_path = dir.path().join("stale.epub");
    build_stored_epub(&epub_path);

    // First embed a custom column into the EPUB
    custom::create(&lib, "shelf", "Shelf", "text", false, json!({})).unwrap();
    let id = add(
        &lib,
        &epub_path,
        &import("Stale Meta", &["Author"], &[("#shelf", "OldShelf")]),
    )
    .unwrap();
    conversion::embed(&lib, id, &epub_path).unwrap();
    let before_text = String::from_utf8_lossy(&fs::read(&epub_path).unwrap()).into_owned();
    assert!(
        before_text.contains("calibre:user_metadata:#shelf"),
        "{before_text}"
    );

    // Delete the custom column so library now has NO custom columns, then re-embed
    custom::delete(&lib, "shelf").unwrap();
    conversion::embed(&lib, id, &epub_path).unwrap();
    let after_text = String::from_utf8_lossy(&fs::read(&epub_path).unwrap()).into_owned();
    assert!(
        !after_text.contains("calibre:user_metadata"),
        "stale user_metadata must be cleared when library has no custom columns: {after_text}"
    );
}

#[test]
fn rename_merge_composites_plugboard_restore_title_sort_and_pdb_convert() {
    if run_with_isolated_config(
        "rename_merge_composites_plugboard_restore_title_sort_and_pdb_convert",
        "BINDERY_RENAME_MERGE_SORT_CHILD",
    ) {
        return;
    }
    use bindery_catalogue::{bulk, conversion};

    // 1. rename_category non-ASCII case-only merge on single-valued series & publisher
    // must NOT lose any book's series or publisher.
    {
        let (dir, lib) = new_library();
        let b1 = add_txt(
            &lib,
            dir.path(),
            "s1.txt",
            "one",
            import(
                "One",
                &["Author"],
                &[("series", "élan"), ("publisher", "élan press")],
            ),
        );
        let b2 = add_txt(
            &lib,
            dir.path(),
            "s2.txt",
            "two",
            import(
                "Two",
                &["Author"],
                &[("series", "Élan"), ("publisher", "Élan Press")],
            ),
        );
        bulk::rename_category(&lib, "series", "élan", Some("Élan")).unwrap();
        bulk::rename_category(&lib, "publisher", "élan press", Some("Élan Press")).unwrap();
        let m1 = metadata(&lib, b1).unwrap();
        let m2 = metadata(&lib, b2).unwrap();
        assert_eq!(m1["series"], "Élan");
        assert_eq!(m2["series"], "Élan");
        assert_eq!(m1["publisher"], "Élan Press");
        assert_eq!(m2["publisher"], "Élan Press");
    }

    // 2. `{pages}` on unscanned books, unrated `{rating}`, standalone `{series_index}`,
    // and plugboard unrated `{rating}`.
    {
        let (dir, lib) = new_library();
        custom::create(
            &lib,
            "pg_comp",
            "Pages Comp",
            "composite",
            false,
            json!({"composite_template": "{title}{pages:| (| pp)}"}),
        )
        .unwrap();
        custom::create(
            &lib,
            "rate_comp",
            "Rating Comp",
            "composite",
            false,
            json!({"composite_template": "{title}{rating:| (|★)}"}),
        )
        .unwrap();
        custom::create(
            &lib,
            "sidx_comp",
            "Series Index Comp",
            "composite",
            false,
            json!({"composite_template": "{title}{series_index:| #|}"}),
        )
        .unwrap();

        let id = add_txt(
            &lib,
            dir.path(),
            "unscanned.txt",
            "hello",
            import("Plain Book", &["Author"], &[]),
        );
        let meta = metadata(&lib, id).unwrap();
        assert!(meta["pages"].is_null());
        assert_eq!(meta["#pg_comp"], "Plain Book");
        assert_eq!(meta["#rate_comp"], "Plain Book");
        assert_eq!(meta["#sidx_comp"], "Plain Book");

        let opened = Library::open(&lib).unwrap();
        let book = opened.books.iter().find(|b| b.id == id).unwrap();
        assert_eq!(
            book.extra.get("#pg_comp").map(Vec::as_slice),
            Some(&["Plain Book".to_owned()][..])
        );
        assert_eq!(
            book.extra.get("#rate_comp").map(Vec::as_slice),
            Some(&["Plain Book".to_owned()][..])
        );
        assert_eq!(
            book.extra.get("#sidx_comp").map(Vec::as_slice),
            Some(&["Plain Book".to_owned()][..])
        );

        // Plugboard must treat unrated rating (0.0 or null) as empty string.
        let boards = json!({"epub": {"any device": [["{title}{rating:| (|★)}", "title"]]}});
        let applied_unrated =
            plugboard::apply_with_stored(&meta, &boards, "epub", "save_to_disk", None).unwrap();
        assert_eq!(applied_unrated["title"], "Plain Book");

        // Once rated + pages populated + series set, templates render them cleanly.
        {
            let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
            db.execute(
                "INSERT OR REPLACE INTO books_pages_link(book, pages, algorithm, format, format_size) VALUES(?1, 320, 0, 'TXT', 5)",
                [id],
            )
            .unwrap();
        }
        edit(
            &lib,
            id,
            &fields(&[("rating", "4.5"), ("series", "Arc"), ("series_index", "2")]),
            None,
        )
        .unwrap();
        let meta2 = metadata(&lib, id).unwrap();
        assert_eq!(meta2["pages"], 320);
        assert_eq!(meta2["#pg_comp"], "Plain Book (320 pp)");
        assert_eq!(meta2["#rate_comp"], "Plain Book (4.5★)");
        assert_eq!(meta2["#sidx_comp"], "Plain Book #2");
        let applied_rated =
            plugboard::apply_with_stored(&meta2, &boards, "epub", "save_to_disk", None).unwrap();
        assert_eq!(applied_rated["title"], "Plain Book (4.5★)");
    }

    // 3. `Column::restore` preserves literal `"None"` on non-datetime custom columns
    // while still treating `"None"` as unset on datetime columns.
    {
        let (dir, lib) = new_library();
        custom::create(
            &lib,
            "status",
            "Status",
            "enumeration",
            false,
            json!({"enum_values": ["None", "Active"]}),
        )
        .unwrap();
        custom::create(&lib, "label", "Label", "text", false, json!({})).unwrap();
        custom::create(&lib, "subseries", "Subseries", "series", false, json!({})).unwrap();
        custom::create(&lib, "notes", "Notes", "comments", false, json!({})).unwrap();
        custom::create(&lib, "readdate", "Read Date", "datetime", false, json!({})).unwrap();

        let id = add_txt(
            &lib,
            dir.path(),
            "none_lit.txt",
            "hello",
            import(
                "Literal None",
                &["Author"],
                &[
                    ("#status", "None"),
                    ("#label", "None"),
                    ("#subseries", "None"),
                    ("#notes", "None"),
                ],
            ),
        );
        // Remove to trash and restore (which goes through `opf::restore` -> `Column::restore`).
        remove(&lib, id).unwrap();
        restore_book(&lib, id).unwrap();
        let opened = Library::open(&lib).unwrap();
        let restored = metadata(&lib, opened.books[0].id).unwrap();
        assert_eq!(restored["#status"], "None");
        assert_eq!(restored["#label"], "None");
        assert_eq!(restored["#subseries"], "None");
        assert_eq!(restored["#notes"], "None");
        assert!(restored["#readdate"].is_null());
    }

    // 4. `metadata::add` skips `"und"` when picking language for `title_sort`
    // and respects explicit `title_sort`.
    {
        let (dir, lib) = new_library();
        let id_fr = add_txt(
            &lib,
            dir.path(),
            "fr.txt",
            "bonjour",
            import(
                "Le Petit Prince",
                &["Antoine"],
                &[("languages", "und, fra")],
            ),
        );
        assert_eq!(
            metadata(&lib, id_fr).unwrap()["title_sort"],
            "Petit Prince, Le"
        );

        let id_explicit = add_txt(
            &lib,
            dir.path(),
            "fr2.txt",
            "bonjour",
            import(
                "Le Petit Prince",
                &["Antoine"],
                &[("languages", "fra"), ("title_sort", "Custom Sort")],
            ),
        );
        assert_eq!(
            metadata(&lib, id_explicit).unwrap()["title_sort"],
            "Custom Sort"
        );

        let id_empty = add_txt(
            &lib,
            dir.path(),
            "fr3.txt",
            "bonjour",
            import(
                "Le Petit Prince",
                &["Antoine"],
                &[("languages", "fra"), ("title_sort", "")],
            ),
        );
        assert_eq!(metadata(&lib, id_empty).unwrap()["title_sort"], "");
    }

    // 5. Converting `.pdb` -> non-writable format (`.html`) must preserve `authors`.
    {
        let (dir, lib) = new_library();
        let seed_txt = dir.path().join("seed.txt");
        fs::write(&seed_txt, "Chapter 1\n\nHello from PalmDOC.\n").unwrap();
        let pdb_path = dir.path().join("palm.pdb");
        bindery_formats::convert(&seed_txt, &pdb_path).unwrap();

        let id = add(&lib, &pdb_path, &import("Palm Tale", &["Jane Doe"], &[])).unwrap();
        let html_out = dir.path().join("out.html");
        conversion::convert(&lib, id, &pdb_path, &html_out).unwrap();
        let html = fs::read_to_string(&html_out).unwrap();
        assert!(
            html.contains("Jane Doe"),
            "converted HTML from PDB must preserve author metadata: {html}"
        );
    }

    // 6. Converting Kindle MOBI -> non-writable format (`.html`) preserves all co-authors.
    {
        let (dir, lib) = new_library();
        let seed_txt = dir.path().join("seed.txt");
        fs::write(&seed_txt, "Chapter 1\n\nHello from Kindle.\n").unwrap();
        let mobi_path = dir.path().join("kindle.mobi");
        bindery_formats::convert(&seed_txt, &mobi_path).unwrap();

        let id = add(
            &lib,
            &mobi_path,
            &import("Kindle Coauthors", &["Ada Lovelace", "Grace Hopper"], &[]),
        )
        .unwrap();
        let html_out = dir.path().join("kindle_out.html");
        conversion::convert(&lib, id, &mobi_path, &html_out).unwrap();
        let html = fs::read_to_string(&html_out).unwrap();
        assert!(
            html.contains("Ada Lovelace") && html.contains("Grace Hopper"),
            "converted HTML from MOBI must preserve all co-authors: {html}"
        );
    }
}

#[test]
fn calibre_789_compat_lock_pages_custom_trash_annotations_opf_search_and_gpm() {
    if run_with_isolated_config(
        "calibre_789_compat_lock_pages_custom_trash_annotations_opf_search_and_gpm",
        "BINDERY_CALIBRE_789_COMPAT_CHILD",
    ) {
        return;
    }
    use bindery_catalogue::{annotations, check, custom, recovery, template};

    // 1. No `.bindery.lock` inside library root; check::library tolerates legacy `.bindery.lock`.
    {
        let (dir, lib) = new_library();
        let id = add_txt(
            &lib,
            dir.path(),
            "lock.txt",
            "hello",
            import("Lock Free", &["Author"], &[]),
        );
        edit(&lib, id, &fields(&[("tags", "clean")]), None).unwrap();
        assert!(!lib.join(".bindery.lock").exists());
        assert!(check::library(&lib).unwrap().is_empty());

        // Legacy `.bindery.lock` left behind by older Bindery is still tolerated by check::library.
        fs::write(lib.join(".bindery.lock"), b"").unwrap();
        assert!(check::library(&lib).unwrap().is_empty());
    }

    // 2. Calibre 9 `books_pages_link.needs_scan` on add/attach/replace/remove/restore/recovery.
    {
        let (dir, lib) = new_library();
        let empty_id = add_checked(&lib, None, &import("No Format Yet", &["Author"], &[]), true)
            .unwrap()
            .unwrap();
        let with_fmt_id = add_txt(
            &lib,
            dir.path(),
            "book.txt",
            "contents",
            import("Has Format", &["Author"], &[]),
        );

        let read_pages_row = |id: i64| -> (i64, String, i64, i64) {
            let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
            db.query_row(
                "SELECT pages, format, format_size, needs_scan FROM books_pages_link WHERE book=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap()
        };
        assert_eq!(read_pages_row(empty_id).3, 0);
        assert_eq!(read_pages_row(with_fmt_id).3, 1);

        // Simulate Calibre scanning with_fmt_id and setting pages/format/size/needs_scan=0.
        {
            let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
            db.execute(
                "UPDATE books_pages_link SET pages=250, format='TXT', format_size=8, needs_scan=0 WHERE book=?1",
                [with_fmt_id],
            )
            .unwrap();
        }
        assert_eq!(read_pages_row(with_fmt_id), (250, "TXT".into(), 8, 0));

        // Attaching a second format sets needs_scan=1.
        let md_src = dir.path().join("extra.md");
        fs::write(&md_src, "# Markdown\n").unwrap();
        attach_format(&lib, with_fmt_id, &md_src, false).unwrap();
        assert_eq!(read_pages_row(with_fmt_id).3, 1);

        // Reset needs_scan=0, remove one of two formats -> needs_scan=1, keeps pages until rescan.
        {
            let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
            db.execute(
                "UPDATE books_pages_link SET needs_scan=0 WHERE book=?1",
                [with_fmt_id],
            )
            .unwrap();
        }
        remove_format(&lib, with_fmt_id, "MD").unwrap();
        assert_eq!(read_pages_row(with_fmt_id), (250, "TXT".into(), 8, 1));

        // Reset needs_scan=0, remove last remaining format -> resets pages=0, format='', format_size=0, needs_scan=1.
        {
            let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
            db.execute(
                "UPDATE books_pages_link SET needs_scan=0 WHERE book=?1",
                [with_fmt_id],
            )
            .unwrap();
        }
        remove_format(&lib, with_fmt_id, "TXT").unwrap();
        assert_eq!(read_pages_row(with_fmt_id), (0, String::new(), 0, 1));

        // Restore format sets needs_scan=1.
        {
            let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
            db.execute(
                "UPDATE books_pages_link SET needs_scan=0 WHERE book=?1",
                [with_fmt_id],
            )
            .unwrap();
        }
        restore_format(&lib, with_fmt_id, "TXT").unwrap();
        assert_eq!(read_pages_row(with_fmt_id).3, 1);

        // recovery::restore marks rebuilt books needs_scan=1.
        backup_metadata(&lib, true).unwrap();
        {
            let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
            db.execute("UPDATE books_pages_link SET needs_scan=0", [])
                .unwrap();
        }
        recovery::restore(&lib).unwrap();
        assert_eq!(read_pages_row(with_fmt_id).3, 1);
    }

    // 3. Custom column delete sets update_all_last_mod_dates_on_start + dirties all books,
    //    and custom::create purges stale mark_for_delete=1 columns.
    {
        let (dir, lib) = new_library();
        let id = add_txt(
            &lib,
            dir.path(),
            "c.txt",
            "hi",
            import("Custom Book", &["Author"], &[]),
        );
        custom::create(&lib, "shelf", "Shelf", "text", false, json!({})).unwrap();
        edit(&lib, id, &fields(&[("#shelf", "Top")]), None).unwrap();
        backup_metadata(&lib, true).unwrap();
        {
            let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
            db.execute(
                "DELETE FROM preferences WHERE key='update_all_last_mod_dates_on_start'",
                [],
            )
            .unwrap();
        }

        custom::delete(&lib, "shelf").unwrap();
        {
            let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
            let flag: String = db
                .query_row(
                    "SELECT val FROM preferences WHERE key='update_all_last_mod_dates_on_start'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(flag, "true");
            let dirty: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM metadata_dirtied WHERE book=?1",
                    [id],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(dirty, 1);
        }

        // Simulate stock Calibre deferred deletion (mark_for_delete = 1) and recreate same label.
        let old_id = custom::create(&lib, "reborn", "Reborn", "text", false, json!({})).unwrap();
        {
            let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
            db.execute(
                "UPDATE custom_columns SET mark_for_delete = 1 WHERE id = ?1",
                [old_id],
            )
            .unwrap();
        }
        let new_id = custom::create(&lib, "reborn", "Reborn v2", "int", false, json!({})).unwrap();
        assert_ne!(new_id, old_id);
        edit(&lib, id, &fields(&[("#reborn", "42")]), None).unwrap();
        assert_eq!(metadata(&lib, id).unwrap()["#reborn"], 42);
    }

    // 4. `.caltrash/b/{id}` collision on `metadata::remove` replaces stale trash cleanly.
    {
        let (dir, lib) = new_library();
        let id = add_txt(
            &lib,
            dir.path(),
            "trash.txt",
            "fresh copy",
            import("Trash Test", &["Author"], &[]),
        );
        let stale_dir = lib.join(format!(".caltrash/b/{id}"));
        fs::create_dir_all(&stale_dir).unwrap();
        fs::write(stale_dir.join("stale.txt"), b"leftover").unwrap();

        remove(&lib, id).unwrap();
        assert!(!stale_dir.join("stale.txt").exists());
        assert!(stale_dir.join("metadata.opf").is_file());
        restore_book(&lib, id).unwrap();
        assert_eq!(metadata(&lib, id).unwrap()["title"], "Trash Test");
    }

    // 5. Annotations tombstone on delete, bookmark pos_type & annot_id, empty format,
    //    and draining `annotations_dirtied` in `backup_metadata`.
    {
        let (dir, lib) = new_library();
        let id = add_txt(
            &lib,
            dir.path(),
            "ann.txt",
            "text",
            import("Annotated", &["Author"], &[]),
        );

        let hl = annotations::add(
            &lib,
            &annotations::NewAnnotation {
                book_id: id,
                format: "epub".into(),
                annot_type: "highlight".into(),
                highlighted_text: "To be tombstoned".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let bm_loc = annotations::add(
            &lib,
            &annotations::NewAnnotation {
                book_id: id,
                format: String::new(), // empty format -> ""
                annot_type: "bookmark".into(),
                title: "Page Bookmark".into(),
                location: "page:42".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let bm_cfi = annotations::add(
            &lib,
            &annotations::NewAnnotation {
                book_id: id,
                format: "epub".into(),
                annot_type: "bookmark".into(),
                title: "CFI Bookmark".into(),
                location: "epubcfi(/6/4!/4/2)".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let bm_frac = annotations::add(
            &lib,
            &annotations::NewAnnotation {
                book_id: id,
                format: "epub".into(),
                annot_type: "bookmark".into(),
                title: "Frac Bookmark".into(),
                location: "0.42".into(),
                ..Default::default()
            },
        )
        .unwrap();

        assert_eq!(bm_loc.format, "");
        assert_eq!(bm_loc.annot_id, "Page Bookmark");
        assert!(bm_loc.raw_data.get("pos_type").is_none());
        assert_eq!(bm_loc.raw_data["pos"], "page:42");
        assert_eq!(bm_cfi.raw_data["pos_type"], "epubcfi");
        assert_eq!(bm_frac.raw_data["pos_type"], "frac");

        // Duplicate-title imported bookmarks via Kindle clippings get disambiguated with ` ({loc})`.
        let clippings = dir.path().join("My Clippings.txt");
        fs::write(
            &clippings,
            "Annotated (Author)\n- Your Bookmark on Location 10 | Added on Monday, January 1, 2024\n\n\n==========\nAnnotated (Author)\n- Your Bookmark on Location 20 | Added on Monday, January 1, 2024\n\n\n==========\n",
        )
        .unwrap();
        let (imported, _) =
            annotations::import_from_file_scoped(&lib, Some(id), "MOBI", &clippings).unwrap();
        assert_eq!(imported, 2);
        let mobi_bms = annotations::list(&lib, Some(id), Some("MOBI"), Some("bookmark")).unwrap();
        assert_eq!(mobi_bms.len(), 2);
        for bm in &mobi_bms {
            assert_eq!(bm.annot_id, bm.title);
            assert!(bm.raw_data.get("pos_type").is_none());
        }

        // Delete writes stock Calibre tombstone row instead of hard DELETE.
        annotations::delete(&lib, hl.id).unwrap();
        annotations::delete(&lib, bm_loc.id).unwrap();
        assert!(
            annotations::search(&lib, "tombstoned", false, Some(id))
                .unwrap()
                .is_empty()
        );
        assert!(
            annotations::list(&lib, Some(id), None, None)
                .unwrap()
                .iter()
                .all(|a| a.id != hl.id && a.id != bm_loc.id)
        );
        {
            let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
            let (hl_json, hl_search): (String, String) = db
                .query_row(
                    "SELECT annot_data, searchable_text FROM annotations WHERE id=?1",
                    [hl.id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            let hl_val: serde_json::Value = serde_json::from_str(&hl_json).unwrap();
            assert_eq!(hl_val["removed"], true);
            assert_eq!(hl_val["type"], "highlight");
            assert_eq!(hl_val["uuid"], hl.annot_id);
            assert_eq!(hl_search, "");

            let (bm_json, bm_search): (String, String) = db
                .query_row(
                    "SELECT annot_data, searchable_text FROM annotations WHERE id=?1",
                    [bm_loc.id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            let bm_val: serde_json::Value = serde_json::from_str(&bm_json).unwrap();
            assert_eq!(bm_val["removed"], true);
            assert_eq!(bm_val["type"], "bookmark");
            assert_eq!(bm_val["title"], "Page Bookmark");
            assert_eq!(bm_search, "");
        }

        // Bookmark with empty title keeps annot_id == annot_data["title"].
        let untitled_bm = annotations::add(
            &lib,
            &annotations::NewAnnotation {
                book_id: id,
                format: "EPUB".into(),
                annot_type: "bookmark".into(),
                highlighted_text: "Chapter One".into(),
                location: "0.25".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(untitled_bm.annot_id, "Chapter One");
        {
            let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
            let raw: String = db
                .query_row(
                    "SELECT annot_data FROM annotations WHERE id=?1",
                    [untitled_bm.id],
                    |r| r.get(0),
                )
                .unwrap();
            let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(parsed["title"], "Chapter One");
        }

        // backup_metadata serializes annotations (including tombstones) into metadata.opf
        // in stock Calibre's `calibre:annotation` JSON format and drains annotations_dirtied.
        let book_dir = lib.join(metadata(&lib, id).unwrap()["path"].as_str().unwrap());
        let opf_path = book_dir.join("metadata.opf");
        backup_metadata(&lib, false).unwrap();
        {
            let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
            let remaining_dirty: i64 = db
                .query_row("SELECT COUNT(*) FROM annotations_dirtied", [], |r| r.get(0))
                .unwrap();
            assert_eq!(remaining_dirty, 0);
        }
        let refreshed_opf = fs::read_to_string(&opf_path).unwrap();
        assert!(refreshed_opf.contains(r#"name="calibre:annotation""#));
        assert!(refreshed_opf.contains("Chapter One"));
        assert!(refreshed_opf.contains("&quot;removed&quot;:true"));

        // Rebuilding metadata.db from metadata.opf recovers live annotations and preserves tombstones.
        fs::remove_file(lib.join("metadata.db")).unwrap();
        let recovered = recovery::restore(&lib).unwrap();
        assert_eq!(recovered.books, 1);
        let live_after = annotations::list(&lib, Some(id), None, None).unwrap();
        assert_eq!(live_after.len(), 5);
        assert!(live_after.iter().any(|a| a.annot_id == "Chapter One"));
        assert!(live_after.iter().any(|a| a.title == "CFI Bookmark"));
        {
            let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
            let total_rows: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM annotations WHERE book=?1",
                    [id],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(total_rows, 7);
            let bm_loc_fmt: String = db
                .query_row(
                    "SELECT format FROM annotations WHERE book=?1 AND annot_id='Page Bookmark'",
                    [id],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(bm_loc_fmt, "");
        }
    }

    // 6. Composite field_metadata null table/column/link_column/category_sort,
    //    series custom column `#<label>_index` in rebuild_field_metadata,
    //    and OPF `calibre:author_link_map` emitted & updated.
    {
        let (dir, lib) = new_library();
        let id = add_txt(
            &lib,
            dir.path(),
            "meta.txt",
            "hello",
            import("OPF Check", &["Frank Herbert"], &[]),
        );
        custom::create(
            &lib,
            "comp",
            "Computed",
            "composite",
            false,
            json!({"composite_template": "{title}"}),
        )
        .unwrap();
        custom::create(&lib, "subseries", "Subseries", "series", false, json!({})).unwrap();

        let prefs: serde_json::Value =
            serde_json::from_slice(&fs::read(lib.join("metadata_db_prefs_backup.json")).unwrap())
                .unwrap();
        let comp_fm = &prefs["field_metadata"]["#comp"];
        assert!(comp_fm["table"].is_null());
        assert!(comp_fm["column"].is_null());
        assert!(comp_fm["link_column"].is_null());
        assert!(comp_fm["category_sort"].is_null());

        let idx_fm = &prefs["field_metadata"]["#subseries_index"];
        assert_eq!(idx_fm["datatype"], "float");
        assert_eq!(idx_fm["is_custom"], false);
        assert!(idx_fm["table"].is_null());

        // Set author link in SQLite and verify OPF emits & updates `calibre:author_link_map`.
        {
            let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
            db.execute(
                "UPDATE authors SET link = 'https://example.com/herbert' WHERE name = 'Frank Herbert'",
                [],
            )
            .unwrap();
        }
        let opf_xml = String::from_utf8(backup_opf(&lib, id).unwrap()).unwrap();
        assert!(opf_xml.contains("calibre:author_link_map"));
        assert!(opf_xml.contains("https://example.com/herbert"));

        // Changing author replaces stale `calibre:author_link_map`.
        edit(&lib, id, &fields(&[("authors", "Ursula K. Le Guin")]), None).unwrap();
        let opf_xml2 = String::from_utf8(backup_opf(&lib, id).unwrap()).unwrap();
        assert!(opf_xml2.contains("Ursula K. Le Guin"));
        assert!(!opf_xml2.contains("https://example.com/herbert"));
    }

    // 7. Search `template:"program:..."` & `has_note:false`, plus GPM functions.
    {
        let (dir, lib) = new_library();
        let id1 = add_txt(
            &lib,
            dir.path(),
            "dune.txt",
            "The spice must flow across Arrakis.",
            import(
                "Dune",
                &["Frank Herbert"],
                &[
                    ("series", "The Dune Chronicles"),
                    ("series_index", "1"),
                    ("rating", "4.5"),
                    ("tags", "SciFi.Classic, Desert.Ecology"),
                    ("languages", "eng, fra"),
                    ("pubdate", "1965-08-01"),
                    ("identifiers", "isbn:9780441172719, goodreads:44767458"),
                ],
            ),
        );
        let id2 = add_txt(
            &lib,
            dir.path(),
            "short.txt",
            "Hi",
            import(
                "Short Story",
                &["Jane Doe"],
                &[("rating", "2"), ("pubdate", "2022-05-10")],
            ),
        );
        annotations::add(
            &lib,
            &annotations::NewAnnotation {
                book_id: id1,
                format: "TXT".into(),
                annot_type: "highlight".into(),
                highlighted_text: "The spice must flow".into(),
                ..Default::default()
            },
        )
        .unwrap();
        saved::update_virtual_library(&lib, "Classics", Some("tags:Classic")).unwrap();

        let opened = Library::open(&lib).unwrap();
        let matching = |q: &str| -> Vec<i64> {
            let s = opened.search_checked(q).unwrap();
            opened
                .books
                .iter()
                .filter(|b| s.matches(b))
                .map(|b| b.id)
                .collect()
        };

        // has_note:false / has_note:true work gracefully without crashing.
        let mut all_ids = matching("has_note:false");
        all_ids.sort();
        assert_eq!(all_ids, vec![id1, id2]);
        assert!(matching("has_note:true").is_empty());

        // template: search (strict #@#:([tdnb]): grammar, numeric, text, date, bool Python truthiness, invalid error).
        assert!(
            opened
                .search_checked(r##"template:"program: $series""##)
                .is_err()
        );
        assert_eq!(
            matching(r##"template:"program: $series#@#:b:true""##),
            vec![id1]
        );
        // `#@#:t:true` / `#@#:t:false` perform literal text matching, not presence checks.
        assert!(matching(r##"template:"program: 'Dune'#@#:t:true""##).is_empty());
        assert_eq!(
            matching(r##"template:"program: if $series then 'true' else 'false' fi#@#:t:true""##),
            vec![id1]
        );
        assert_eq!(
            matching(r##"template:"program: if $series then 'true' else 'false' fi#@#:t:false""##),
            vec![id2]
        );
        // Uppercase separators `#@#:[TDNB]:` are accepted like Calibre.
        assert_eq!(
            matching(r##"template:"program: $title"#@#:T:=Dune"##),
            vec![id1]
        );
        assert_eq!(
            matching(r##"template:"program: $rating"#@#:N:>3"##),
            vec![id1]
        );
        assert_eq!(
            matching(r##"template:"program: format_date($pubdate, 'yyyy-MM-dd')"#@#:D:>2020"##),
            vec![id2]
        );
        assert_eq!(
            matching(r##"template:"program: $series#@#:B:true""##),
            vec![id1]
        );
        // Literal `#@#:` inside the template body does not confuse separator splitting,
        // while multiple valid `#@#:[tdnb]:` separators error like Calibre.
        assert_eq!(
            matching(r##"template:"program: '#@#:foo'#@#:t:foo""##),
            vec![id1, id2]
        );
        assert!(
            opened
                .search_checked(r##"template:"program: $title#@#:t:a#@#:t:b""##)
                .is_err()
        );
        assert_eq!(
            matching(r##"template:"program: $rating"#@#:n:>3"##),
            vec![id1]
        );
        assert_eq!(
            matching(r##"template:"program: $rating#@#:n:>3""##),
            vec![id1]
        );
        assert_eq!(
            matching(r##"template:"program: $rating"#@#:n:<=2"##),
            vec![id2]
        );
        assert_eq!(
            matching(r##"template:"program: $title"#@#:t:=Dune"##),
            vec![id1]
        );
        assert_eq!(
            matching(r##"template:"program: format_date($pubdate, 'yyyy-MM-dd')"#@#:d:>2020"##),
            vec![id2]
        );
        assert_eq!(
            matching(r##"template:"program: if $series then '1' else '' fi"#@#:b:true"##),
            vec![id1]
        );
        assert_eq!(
            matching(r##"template:"program: 'false'"#@#:b:true"##).len(),
            2
        );
        assert!(
            opened
                .search_checked(r##"not template:"program: invalid((""##)
                .is_err()
        );

        // Test all new GPM functions against book 1's metadata + stored library.
        let meta = metadata(&lib, id1).unwrap();
        let stored = template::Stored::for_library(&lib).unwrap();
        let lookup = |k: &str| -> bindery_catalogue::Result<String> {
            Ok(match k {
                "title" => meta["title"].as_str().unwrap_or_default().into(),
                "series" => meta["series"].as_str().unwrap_or_default().into(),
                "series_sort" => meta["series_sort"].as_str().unwrap_or_default().into(),
                "pubdate" => meta["pubdate"].as_str().unwrap_or_default().into(),
                "tags" => "SciFi.Classic, Desert.Ecology".into(),
                "identifiers" => "isbn:9780441172719, goodreads:44767458".into(),
                _ => String::new(),
            })
        };
        let ctx = template::Context {
            metadata: &meta,
            stored: Some(&stored),
            field: &lookup,
        };
        let eval = |prog: &str| ctx.render(&format!("program: {prog}")).unwrap();

        // Dates
        assert_eq!(
            eval("format_date('2024-03-05 14:07:09', 'yy/M/d hh:mm ap')"),
            "24/3/5 02:07 pm"
        );
        assert_eq!(
            eval("format_date('2024-03-05 14:07:09+00:00', 'iso')"),
            local_iso("2024-03-05T14:07:09+00:00")
        );
        assert_eq!(eval("format_date_field('pubdate', 'yyyy')"), "1965");
        assert_eq!(eval("days_between('2024-03-10', '2024-03-05')"), "5.0");
        assert_eq!(eval("days_between('2024-03-05', '2024-03-10')"), "-5.0");
        assert!(
            eval("today()").contains('T'),
            "today() must return ISO-8601 datetime"
        );

        // Book / metadata helpers
        assert_eq!(eval("series_sort()"), "Dune Chronicles, The");
        assert_eq!(eval("has_cover()"), "");
        assert_eq!(
            eval("booksize()"),
            fs::metadata(dir.path().join("dune.txt"))
                .unwrap()
                .len()
                .to_string()
        );
        assert_eq!(eval("rating_to_stars('4.5', '1')"), "★★★★⯨");
        assert_eq!(eval("rating_to_stars('4.5', '0')"), "★★★★");
        assert_eq!(eval("language_codes('English, French')"), "eng, fra");
        assert_eq!(eval("language_strings('eng, fra', '0')"), "English, French");
        assert_eq!(
            eval("identifier_in_list($identifiers, 'isbn', 'YES', 'NO')"),
            "YES"
        );
        assert_eq!(
            eval("identifier_in_list($identifiers, 'goodreads:4476', 'YES', 'NO')"),
            "YES"
        );
        assert_eq!(
            eval("identifier_in_list($identifiers, 'doi', 'YES', 'NO')"),
            "NO"
        );
        assert_eq!(eval("annotation_count()"), "1");
        assert_eq!(eval("virtual_libraries()"), "Classics");

        // Lists
        assert_eq!(
            eval("in_list('a, b, c', ',', 'b', 'FOUND', 'MISS')"),
            "FOUND"
        );
        assert_eq!(
            eval("in_list('aa, bb', ',', 'a', 'FOUND', 'MISS')"),
            "FOUND"
        );
        assert_eq!(
            eval("list_re('foo1, bar2, foo3', ',', 'foo([0-9])', 'X\\1')"),
            "X1, X3"
        );
        assert_eq!(
            eval(
                "list_re_group('cat, dog, cow', ',', '^c', '^(c)(.*)$', 'program: uppercase($)', '$')"
            ),
            "Cat, Cow"
        );
        assert_eq!(
            eval("list_equals('b, a, A', ',', 'a:b', ':', 'EQ', 'NE')"),
            "EQ"
        );
        assert_eq!(
            eval("list_remove_duplicates('a, B, a, c, b', ',')"),
            "a, b, c"
        );
        assert_eq!(
            eval(
                "last = list_split('alpha, beta, gamma', ',', 'p'); strcat(last, ':', p_0, '-', p_2)"
            ),
            "gamma:alpha-gamma"
        );
        assert_eq!(
            eval("subitems('History.Military.WWII, Fiction.SciFi', 0, 2)"),
            "Fiction.SciFi, History.Military"
        );
        assert_eq!(
            eval(
                "re_group('hello world', '(hello) (world)', 'program: uppercase($)', 'program: capitalize($)')"
            ),
            "HELLOWorld"
        );

        // Math
        assert_eq!(eval("add(1, 2, 3.5)"), "6.5");
        assert_eq!(eval("subtract(10, 3.5)"), "6.5");
        assert_eq!(eval("multiply(2, 3, 4)"), "24.0");
        assert_eq!(eval("divide(9, 2)"), "4.5");
        assert_eq!(eval("floor(3.9)"), "3");
        assert_eq!(eval("ceiling(3.1)"), "4");
        assert_eq!(eval("round(3.6)"), "4");
        assert!(ctx.render("program: round(3.14159, 2)").is_err());
        assert_eq!(eval("mod(10, 3)"), "1");
        assert_eq!(eval("mod(-1, 5)"), "4");
        assert!(ctx.render("program: min(5, 2, 9, -1)").is_err());
        assert!(ctx.render("program: max(5, 2, 9, -1)").is_err());

        // Non-ASCII Qt date format string must never panic on UTF-8 char boundaries.
        assert_eq!(
            eval("format_date('2025-06-15', 'yyyy年MM月dd日')"),
            "2025年06月15日"
        );

        // Template date search matches default "dd MMM yyyy" formatted dates,
        // and self-referential template searches terminate safely without stack overflow.
        assert_eq!(
            matching(r##"template:"program: field('pubdate')"#@#:d:>2020-01-01"##),
            vec![id2]
        );
        saved::update(
            &lib,
            "loop",
            Some(r##"template:"program: book_count('search:loop', '0')"#@#:n:>0"##),
        )
        .unwrap();
        let opened_loop = Library::open(&lib).unwrap();
        let loop_search = opened_loop.search_checked("search:loop").unwrap();
        let loop_hits: Vec<i64> = opened_loop
            .books
            .iter()
            .filter(|b| loop_search.matches(b))
            .map(|b| b.id)
            .collect();
        assert!(loop_hits.is_empty());
    }
}

#[test]
fn calibre_links_and_conversion_settings_survive_copy_and_link_recovery() {
    let (dir, src) = new_library();
    let (_dst_dir, dst) = new_library();
    for root in [&src, &dst] {
        custom::create(root, "shelf", "Shelf", "text", true, json!({})).unwrap();
    }
    let id = add_txt(
        &src,
        dir.path(),
        "source.txt",
        "text",
        import(
            "Test",
            &["Doe, Jane"],
            &[
                ("tags", "Maps, Other"),
                ("series", "World"),
                ("publisher", "Press"),
                ("#shelf", "Box 1, Box 2"),
            ],
        ),
    );
    let db = rusqlite::Connection::open(src.join("metadata.db")).unwrap();
    db.create_scalar_function(
        "title_sort",
        1,
        rusqlite::functions::FunctionFlags::SQLITE_UTF8,
        |ctx| ctx.get::<String>(0),
    )
    .unwrap();
    db.execute_batch(
        "UPDATE authors SET link='https://example.org/author', sort='J. Doe';
        UPDATE publishers SET link='https://example.org/press';
        UPDATE series SET link='https://example.org/series';
        UPDATE tags SET link='https://example.org/maps' WHERE name='Maps';
        UPDATE custom_column_1 SET link='https://example.org/box', value='Box A, B' WHERE value='Box 1';
        INSERT INTO conversion_options(book, format, data) VALUES(1, 'PIPE', x'0080ff');",
    )
    .unwrap();
    drop(db);
    backup_metadata(&src, true).unwrap();
    let expected = json!({
        "authors":{"Doe, Jane":"https://example.org/author"},
        "publisher":{"Press":"https://example.org/press"},
        "series":{"World":"https://example.org/series"},
        "tags":{"Maps":"https://example.org/maps"},
        "#shelf":{"Box A, B":"https://example.org/box"}
    });
    let links = |root: &Path, id| {
        let xml = String::from_utf8(backup_opf(root, id).unwrap()).unwrap();
        let doc = roxmltree::Document::parse(&xml).unwrap();
        let maps: Vec<_> = doc
            .descendants()
            .filter(|n| n.attribute("name") == Some("calibre:link_maps"))
            .collect();
        assert_eq!(maps.len(), 1);
        serde_json::from_str::<Value>(maps[0].attribute("content").unwrap()).unwrap()
    };
    assert_eq!(links(&src, id), expected);
    let report = bindery_catalogue::bulk::copy_to_library(&src, &dst, &[id], false).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let copied = Library::open(&dst).unwrap().books[0].id;
    assert_eq!(links(&dst, copied), expected);
    let db = rusqlite::Connection::open(dst.join("metadata.db")).unwrap();
    assert_eq!(
        db.query_row(
            "SELECT hex(data) FROM conversion_options WHERE book=? AND format='PIPE'",
            [copied],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "0080FF"
    );
    assert_eq!(
        db.query_row("SELECT sort FROM authors WHERE name='Doe| Jane'", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "J. Doe"
    );
    drop(db);
    let report = recovery::restore(&src).unwrap();
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert_eq!(links(&src, id), expected);
    edit(&src, id, &fields(&[("tags", "Other")]), None).unwrap();
    assert!(links(&src, id).get("tags").is_none());
}

#[test]
fn failed_library_move_leaves_no_partial_destination_and_can_be_retried() {
    let (dir, src) = new_library();
    let (_dst_dir, dst) = new_library();
    let id = add_txt(
        &src,
        dir.path(),
        "source.txt",
        "source",
        import("Two formats", &["Writer"], &[]),
    );
    let second = dir.path().join("second.md");
    fs::write(&second, "second").unwrap();
    attach_format(&src, id, &second, false).unwrap();
    let lib = Library::open(&src).unwrap();
    let book = &lib.books[0];
    let uuid = metadata(&src, id).unwrap()["uuid"].clone();
    assert!(uuid.is_string());
    let extras = src.join(&book.directory).join("supplements");
    fs::create_dir(&extras).unwrap();
    fs::write(extras.join("chapter.txt"), "appendix").unwrap();
    let file = book.file(&src, &book.formats[1]).unwrap();
    fs::remove_file(&file).unwrap();
    let report = bindery_catalogue::bulk::copy_to_library(&src, &dst, &[id], true).unwrap();
    assert_eq!(report.errors.len(), 1);
    assert_eq!((report.copied_books, report.deleted_books), (0, 0));
    assert!(Library::open(&dst).unwrap().books.is_empty());
    assert!(metadata(&src, id).is_ok());
    fs::write(file, "source").unwrap();
    // Simulate a late failure after one of the two formats has been staged.
    let db = rusqlite::Connection::open(dst.join("metadata.db")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_second BEFORE INSERT ON data
        WHEN EXISTS(SELECT 1 FROM data WHERE book=NEW.book)
        BEGIN SELECT RAISE(ABORT, 'second format failed'); END;",
    )
    .unwrap();
    let failed = bindery_catalogue::bulk::copy_to_library(&src, &dst, &[id], true).unwrap();
    assert!(failed.errors[0].contains("second format failed"));
    assert_eq!((failed.copied_books, failed.deleted_books), (0, 0));
    assert!(check::library(&dst).unwrap().is_empty());
    assert!(Library::open(&dst).unwrap().books.is_empty());
    db.execute_batch("DROP TRIGGER reject_second").unwrap();
    let report = bindery_catalogue::bulk::copy_to_library(&src, &dst, &[id], true).unwrap();
    assert_eq!((report.copied_books, report.deleted_books), (1, 1));
    let result = Library::open(&dst).unwrap();
    assert_eq!(result.books.len(), 1);
    assert_eq!(metadata(&dst, result.books[0].id).unwrap()["uuid"], uuid);
    assert_eq!(
        fs::read_to_string(
            dst.join(&result.books[0].directory)
                .join("supplements/chapter.txt")
        )
        .unwrap(),
        "appendix"
    );
    assert_eq!(result.books[0].formats.len(), 2);
}

#[test]
fn missing_books_and_formats_are_errors_during_embed_and_merge() {
    let (dir, root) = new_library();
    let epub = Path::new(env!("CARGO_MANIFEST_DIR")).join("../formats/tests/fixtures/harbour.epub");
    let (target, _) = bindery_catalogue::import_file(&root, &epub).unwrap();
    let source = add_txt(
        &root,
        dir.path(),
        "notes.txt",
        "notes",
        import("Second", &["Author"], &[]),
    );
    attach_format(&root, source, &epub, false).unwrap();
    let lib = Library::open(&root).unwrap();
    let first = lib.books.iter().find(|b| b.id == target).unwrap();
    fs::remove_file(first.file(&root, &first.formats[0]).unwrap()).unwrap();

    let report = bindery_catalogue::bulk::embed_metadata(&root, &[target, source, -1]).unwrap();
    assert_eq!(report.updated_formats, 1);
    assert_eq!(report.skipped_formats, 1); // TXT has no writer.
    assert_eq!(report.errors.len(), 2);
    assert!(report.errors.iter().any(|e| e.contains("Missing EPUB")));
    assert!(
        bindery_catalogue::bulk::merge_books_with_mode(
            &root,
            target,
            &[source],
            bindery_catalogue::bulk::MergeMode::DeleteOthers,
        )
        .is_err()
    );
    assert!(metadata(&root, source).is_ok());
    assert!(!removed(&root).unwrap().contains(&source));
}

#[test]
fn merge_rejects_missing_formats_and_preserves_conflicting_supplements() {
    let (dir, root) = new_library();
    let target = add_txt(
        &root,
        dir.path(),
        "a.txt",
        "first",
        import("One", &["Writer"], &[]),
    );
    let source = add_txt(
        &root,
        dir.path(),
        "b.md",
        "second",
        import("Two", &["Writer"], &[("tags", "New")]),
    );
    let lib = Library::open(&root).unwrap();
    let first = lib.books.iter().find(|b| b.id == target).unwrap();
    let second = lib.books.iter().find(|b| b.id == source).unwrap();
    let dst = root.join(&first.directory);
    let src = root.join(&second.directory);
    for (base, contents) in [(&dst, "old"), (&src, "new")] {
        fs::create_dir_all(base.join("data")).unwrap();
        fs::write(base.join("data/info.txt"), contents).unwrap();
        fs::write(base.join("notes.json"), contents).unwrap();
    }
    let path = second.file(&root, &second.formats[0]).unwrap();
    fs::remove_file(&path).unwrap();
    let merge = || {
        bindery_catalogue::bulk::merge_books_with_mode(
            &root,
            target,
            &[source],
            bindery_catalogue::bulk::MergeMode::DeleteOthers,
        )
    };
    assert!(merge().is_err());
    assert!(metadata(&root, source).is_ok());
    assert_eq!(metadata(&root, target).unwrap()["tags"], json!([]));
    fs::write(path, "second").unwrap();
    let db = rusqlite::Connection::open(root.join("metadata.db")).unwrap();
    db.execute_batch("CREATE TRIGGER reject_merge BEFORE INSERT ON data BEGIN SELECT RAISE(ABORT, 'reject merge'); END;").unwrap();
    assert!(merge().unwrap_err().to_string().contains("reject merge"));
    assert!(metadata(&root, source).is_ok());
    assert_eq!(metadata(&root, target).unwrap()["tags"], json!([]));
    assert!(!dst.join("merge conflict").exists());
    db.execute_batch("DROP TRIGGER reject_merge").unwrap();
    let result = merge().unwrap();
    assert_eq!(result.removed_books, 1);
    assert_eq!(result.added_formats, 1);
    for path in ["data/info.txt", "notes.json"] {
        assert_eq!(fs::read_to_string(dst.join(path)).unwrap(), "old");
    }
    for path in ["data/merge conflict/info.txt", "merge conflict/notes.json"] {
        assert_eq!(fs::read_to_string(dst.join(path)).unwrap(), "new");
    }
}

#[test]
fn copy_respects_existing_category_links_and_incompatible_custom_columns() {
    let (a, src) = new_library();
    let (b, dst) = new_library();
    for (root, dir, kind, title) in [
        (&src, &a, "text", "Source"),
        (&dst, &b, "series", "Existing"),
    ] {
        custom::create(root, "zone", "Zone", kind, false, json!({})).unwrap();
        add_txt(
            root,
            dir.path(),
            "test.txt",
            "chapter",
            import(title, &["Author"], &[("#zone", "Alpha")]),
        );
    }
    let db = rusqlite::Connection::open(src.join("metadata.db")).unwrap();
    db.execute_batch(
        "UPDATE authors SET link='source';
        UPDATE custom_column_1 SET link='source-zone'",
    )
    .unwrap();
    drop(db);
    let db = rusqlite::Connection::open(dst.join("metadata.db")).unwrap();
    db.execute("UPDATE authors SET link='keep'", []).unwrap();
    let report = bindery_catalogue::bulk::copy_to_library(&src, &dst, &[1], false).unwrap();
    assert_eq!(report.copied_books, 1, "{:?}", report.errors);
    let url = |sql| db.query_row(sql, [], |r| r.get::<_, String>(0)).unwrap();
    assert_eq!(url("SELECT link FROM authors WHERE name='Author'"), "keep");
    assert_eq!(
        url("SELECT link FROM custom_column_1 WHERE value='Alpha'"),
        ""
    );
    assert_ne!(
        metadata(&src, 1).unwrap()["uuid"],
        metadata(&dst, 2).unwrap()["uuid"]
    );
}

#[test]
fn save_to_disk_checks_template_destination_and_requested_formats() {
    let (dir, lib) = new_library();
    add_txt(
        &lib,
        dir.path(),
        "first.txt",
        "payload",
        import("First", &["One"], &[]),
    );
    let opened = Library::open(&lib).unwrap();
    let book = &opened.books[0];
    let mut options = export::Options {
        template: "Library/Unexpected".into(),
        ..Default::default()
    };
    let saved = options.save_book(&lib, book, dir.path());
    assert!(
        !lib.join("Unexpected.txt").exists(),
        "template wrote into the managed library"
    );
    assert!(saved.is_err());
    options.template = "{title}".into();
    options.formats = "epub".into();
    let out = dir.path().join("export");
    // Calibre 9.21 parity: Save-to-Disk writes sidecars (OPF/cover/extra files) BEFORE
    // checking matching formats, then still reports missing requested formats.
    assert!(options.save_book(&lib, book, &out).is_err());
    assert!(out.join("First.opf").exists());
}

#[test]
fn save_to_disk_failure_preserves_previous_files_and_companions() {
    let (dir, lib) = new_library();
    let id = add_txt(
        &lib,
        dir.path(),
        "first.txt",
        "changed text",
        import("First", &["One"], &[]),
    );
    let md = dir.path().join("second.md");
    fs::write(&md, "new markdown").unwrap();
    attach_format(&lib, id, &md, false).unwrap();
    let opened = Library::open(&lib).unwrap();
    let book = &opened.books[0];
    let out = dir.path().join("saved");
    fs::create_dir(&out).unwrap();
    let options = export::Options {
        template: "{title}".into(),
        ..Default::default()
    };
    for ext in ["txt", "md", "opf"] {
        fs::write(out.join(format!("First.{ext}")), "previous").unwrap();
    }
    fs::remove_file(book.file(&lib, book.formats.last().unwrap()).unwrap()).unwrap();
    assert!(options.save_book(&lib, book, &out).is_err());
    for ext in ["opf", "txt", "md"] {
        assert_eq!(
            fs::read_to_string(out.join(format!("First.{ext}"))).unwrap(),
            "previous",
            "{ext}"
        );
    }
}

#[test]
fn save_to_disk_batch_rejects_clashes_and_continues() {
    let (dir, lib) = new_library();
    for (file, title, author) in [
        ("a.txt", "Same", "One"),
        ("b.txt", "Same", "Two"),
        ("c.txt", "Other", "Three"),
    ] {
        add_txt(
            &lib,
            dir.path(),
            file,
            author,
            import(title, &[author], &[]),
        );
    }
    let mut books = Library::open(&lib).unwrap().books;
    books.sort_by_key(|b| b.id);
    let options = export::Options {
        template: "{title}".into(),
        ..Default::default()
    };
    let out = dir.path().join("saved");
    let report = options.save_books(&lib, &books, &out);
    assert_eq!(report.saved, 2);
    assert_eq!(report.errors.len(), 1);
    assert!(report.errors[0].contains("#2"));
    assert_eq!(fs::read_to_string(out.join("Same.txt")).unwrap(), "One");
    assert_eq!(fs::read_to_string(out.join("Other.txt")).unwrap(), "Three");
    assert!(
        fs::read_to_string(out.join("Same.opf"))
            .unwrap()
            .contains("One")
    );
}

#[test]
fn synced_format_lookup_preserves_ambiguous_files_and_ignores_appledouble() {
    let (dir, lib) = new_library();
    let id = add_txt(
        &lib,
        dir.path(),
        "book.txt",
        "novel",
        import("Notes", &["Writer"], &[]),
    );
    let opened = Library::open(&lib).unwrap();
    let book = &opened.books[0];
    let registered = book.file(&lib, &book.formats[0]).unwrap();
    let synced = registered.with_file_name("synced.TXT");
    fs::rename(&registered, &synced).unwrap();
    let resource = registered.with_file_name("._synced.txt");
    fs::write(&resource, "resource fork").unwrap();
    assert_eq!(book.file(&lib, &book.formats[0]).unwrap(), synced);

    let extra = registered.with_file_name("draft.txt");
    fs::write(&extra, "draft").unwrap();
    assert!(remove_format(&lib, id, "TXT").is_err());
    assert_eq!(fs::read(&extra).unwrap(), b"draft");
    assert_eq!(fs::read(&synced).unwrap(), b"novel");
    fs::remove_file(extra).unwrap();
    fs::File::options()
        .write(true)
        .open(&resource)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000))
        .unwrap();
    recovery::restore(&lib).unwrap();
    let recovered = Library::open(&lib).unwrap();
    assert_eq!(recovered.books[0].formats[0].stem, "synced");
    remove_format(&lib, id, "TXT").unwrap();
    assert!(!synced.exists());
    assert_eq!(fs::read(&resource).unwrap(), b"resource fork");
    restore_format(&lib, id, "TXT").unwrap();
    let restored = Library::open(&lib).unwrap();
    let book = &restored.books[0];
    assert_eq!(
        fs::read(book.file(&lib, &book.formats[0]).unwrap()).unwrap(),
        b"novel"
    );
    fs::write(lib.join(".DS_Store"), []).unwrap();
    fs::write(
        resource
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("Desktop.ini"),
        [],
    )
    .unwrap();
    assert!(check::library(&lib).unwrap().is_empty());
}

#[test]
fn edits_and_replacements_follow_the_same_synced_file_as_the_catalogue() {
    let (dir, lib) = new_library();
    let id = add_txt(
        &lib,
        dir.path(),
        "in.txt",
        "first",
        import("Before", &["Author"], &[]),
    );
    let opened = Library::open(&lib).unwrap();
    let book = &opened.books[0];
    let registered = book.file(&lib, &book.formats[0]).unwrap();
    let synced = registered.with_file_name("synced.TXT");
    fs::rename(&registered, &synced).unwrap();
    let supplement = registered.with_file_name("After - Author.txt");
    fs::write(&supplement, "unrelated").unwrap();
    let update = || edit(&lib, id, &fields(&[("title", "After")]), None);
    assert!(update().is_err());
    assert_eq!(metadata(&lib, id).unwrap()["title"], "Before");
    let replacement = dir.path().join("replacement.txt");
    fs::write(&replacement, "new text").unwrap();
    assert!(attach_format(&lib, id, &replacement, true).is_err());
    assert_eq!(fs::read(&synced).unwrap(), b"first");
    assert_eq!(fs::read(&supplement).unwrap(), b"unrelated");

    fs::remove_file(supplement).unwrap();
    update().unwrap();
    let opened = Library::open(&lib).unwrap();
    let book = &opened.books[0];
    let canonical = lib.join(&book.directory).join("After - Author.txt");
    assert_eq!(fs::read(&canonical).unwrap(), b"first");
    let renamed = canonical.with_file_name("another.TXT");
    fs::rename(&canonical, &renamed).unwrap();
    attach_format(&lib, id, &replacement, true).unwrap();
    assert_eq!(fs::read(canonical).unwrap(), b"new text");
    assert!(!renamed.exists());
    assert!(check::library(&lib).unwrap().is_empty());
}

#[test]
fn attaching_new_format_refuses_to_overwrite_an_unregistered_supplement() {
    let (dir, lib) = new_library();
    let id = add_txt(
        &lib,
        dir.path(),
        "original.txt",
        "text",
        import("Notes", &["Writer"], &[]),
    );
    let opened = Library::open(&lib).unwrap();
    let book = &opened.books[0];
    let extra = book
        .file(&lib, &book.formats[0])
        .unwrap()
        .with_extension("md");
    fs::write(&extra, "unregistered notes").unwrap();
    let incoming = dir.path().join("book.md");
    fs::write(&incoming, "different book").unwrap();
    let result = attach_format(&lib, id, &incoming, false);
    assert_eq!(fs::read_to_string(extra).unwrap(), "unregistered notes");
    assert!(result.is_err());
    assert_eq!(metadata(&lib, id).unwrap()["formats"], json!(["TXT"]));
}

#[test]
fn save_to_disk_checks_data_paths_before_publishing_any_files() {
    let (dir, lib) = new_library();
    for title in ["First", "Second"] {
        let id = add_txt(
            &lib,
            dir.path(),
            &format!("{title}.txt"),
            title,
            import(title, &["One"], &[]),
        );
        data_files::BookData::open(&lib, id)
            .unwrap()
            .add("notes/map.txt", title.as_bytes(), false)
            .unwrap();
    }
    let mut books = Library::open(&lib).unwrap().books;
    books.sort_by_key(|b| b.id);
    let options = export::Options {
        template: "{title}".into(),
        ..Default::default()
    };
    let out = dir.path().join("saved");
    let report = options.save_books(&lib, &books, &out);
    assert_eq!(report.saved, 1);
    assert_eq!(report.errors.len(), 1);
    assert_eq!(
        fs::read_to_string(out.join("data/notes/map.txt")).unwrap(),
        "First"
    );
    assert!(!out.join("Second.opf").exists());
    assert!(!out.join("Second.txt").exists());

    #[cfg(unix)]
    {
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&lib, elsewhere.join("data")).unwrap();
        assert!(options.save_book(&lib, &books[0], &elsewhere).is_err());
        assert!(!elsewhere.join("First.txt").exists());
        assert!(!lib.join("notes/map.txt").exists());
    }
}

#[test]
fn kfx_zip_format_survives_add_export_trash_recovery_and_check() {
    let (dir, root) = new_library();
    let payload = b"PK\x03\x04dummy-kfx-zip-bytes";
    let source = dir.path().join("Bundle.KFX-ZIP");
    fs::write(&source, payload).unwrap();
    let id = add(&root, &source, &import("Bundle Title", &["Writer"], &[])).unwrap();
    let lib = Library::open(&root).unwrap();
    let book = &lib.books[0];
    assert_eq!(book.formats[0].name, "KFX-ZIP");

    let options = export::Options {
        template: "{title}".into(),
        ..Default::default()
    };
    let out = dir.path().join("export");
    options.save_book(&root, book, &out).unwrap();
    assert_eq!(fs::read(out.join("Bundle Title.kfx-zip")).unwrap(), payload);

    remove_format(&root, id, "KFX-ZIP").unwrap();
    assert!(
        removed_formats(&root)
            .unwrap()
            .iter()
            .any(|(book, ext)| *book == id && ext.eq_ignore_ascii_case("kfx-zip"))
    );
    restore_format(&root, id, "KFX-ZIP").unwrap();
    recovery::restore(&root).unwrap();
    let recovered = Library::open(&root).unwrap();
    let book = &recovered.books[0];
    assert_eq!(book.formats[0].name, "KFX-ZIP");
    assert_eq!(
        fs::read(book.file(&root, &book.formats[0]).unwrap()).unwrap(),
        payload
    );

    let extra = book.directory.join("unregistered.KFX-ZIP");
    fs::write(root.join(&extra), payload).unwrap();
    let report = check::library(&root).unwrap();
    assert!(
        report
            .get("extra_formats")
            .is_some_and(|entries| entries.iter().any(|(_, file)| Path::new(file) == extra)),
        "{report:?}"
    );
}

#[test]
fn copy_to_library_preserves_undefined_pubdate_and_bulk_title_sort_skips_und() {
    if run_with_isolated_config(
        "copy_to_library_preserves_undefined_pubdate_and_bulk_title_sort_skips_und",
        "BINDERY_COPY_BULK_SORT_CHILD",
    ) {
        return;
    }
    let (dir, src) = new_library();
    let (_dst_dir, dst) = new_library();
    let id = add_txt(
        &src,
        dir.path(),
        "book.txt",
        "body",
        import(
            "Le Petit Prince",
            &["Antoine"],
            &[("pubdate", ""), ("languages", "und, fra")],
        ),
    );
    assert_eq!(
        metadata(&src, id).unwrap()["pubdate"],
        bindery_catalogue::UNDEFINED_DATE
    );

    // Copying a book with an undefined pubdate must preserve UNDEFINED_DATE (not CURRENT_TIMESTAMP).
    let report = bindery_catalogue::bulk::copy_to_library(&src, &dst, &[id], false).unwrap();
    assert_eq!(report.copied_books, 1);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let copied_id = Library::open(&dst).unwrap().books[0].id;
    assert_eq!(
        metadata(&dst, copied_id).unwrap()["pubdate"],
        bindery_catalogue::UNDEFINED_DATE
    );

    // Bulk auto_title_sort skips "und" and uses the first real language ("fra").
    edit(&src, id, &fields(&[("title_sort", "Wrong")]), None).unwrap();
    let bulk_rep = bindery_catalogue::bulk::apply(
        &src,
        &[id],
        &bindery_catalogue::bulk::BulkEdit {
            languages: Some("und, French".into()),
            auto_title_sort: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(bulk_rep.updated, 1);
    assert_eq!(
        metadata(&src, id).unwrap()["title_sort"],
        "Petit Prince, Le"
    );
}

#[test]
fn saving_an_attachment_cannot_change_the_library_through_a_file_or_link() {
    let (dir, lib) = new_library();
    let id = add_txt(
        &lib,
        dir.path(),
        "book.txt",
        "book",
        import("First", &["One"], &[]),
    );
    let opened = Library::open(&lib).unwrap();
    let book = &opened.books[0];
    let original = book.file(&lib, &book.formats[0]).unwrap();
    let data = data_files::BookData::open(&lib, id).unwrap();
    data.add("notes.txt", &b"notes"[..], false).unwrap();
    assert!(data.save("notes.txt", &original, true).is_err());
    assert_eq!(fs::read(&original).unwrap(), b"book");
    let link = dir.path().join("outside.txt");
    fs::hard_link(&original, &link).unwrap();
    data.save("notes.txt", &link, true).unwrap();
    assert_eq!(fs::read(&link).unwrap(), b"notes");
    assert_eq!(fs::read(&original).unwrap(), b"book");

    #[cfg(unix)]
    {
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&original, &link).unwrap();
        assert!(data.save("notes.txt", &link, true).is_err());
        assert_eq!(fs::read(&original).unwrap(), b"book");
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(&lib, &alias).unwrap();
        assert!(
            data.save("notes.txt", &alias.join("leak.txt"), true)
                .is_err()
        );
        assert!(!lib.join("leak.txt").exists());
    }
}

#[test]
fn grouped_search_terms_composite_date_and_book_values_timestamp_and_modified() {
    let (dir, lib) = new_library();
    custom::create(
        &lib,
        "pub_comp",
        "Published Composite",
        "composite",
        false,
        json!({"composite_template": "{pubdate}", "composite_sort": "date"}),
    )
    .unwrap();
    let id1 = add_txt(
        &lib,
        dir.path(),
        "b1.txt",
        "one",
        import(
            "Dune",
            &["Frank Herbert"],
            &[
                ("publisher", "Chilton"),
                ("pubdate", "1965-08-01"),
                ("timestamp", "2025-02-03 10:00:00+00:00"),
            ],
        ),
    );
    let id2 = add_txt(
        &lib,
        dir.path(),
        "b2.txt",
        "two",
        import("Undated", &["Ada"], &[("pubdate", "")]),
    );
    {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        db.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES('grouped_search_terms', ?)",
            [json!({"People": ["Authors", "Publisher"]}).to_string()],
        )
        .unwrap();
        db.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES('grouped_search_make_user_categories', ?)",
            [json!(["People"]).to_string()],
        )
        .unwrap();
    }

    let opened = Library::open(&lib).unwrap();

    // (#14) Mixed-case grouped_search_terms keys and member columns resolve case-insensitively.
    assert_eq!(matching_ids(&opened, "people:Herbert"), vec![id1]);
    assert_eq!(matching_ids(&opened, "People:Chilton"), vec![id1]);
    assert_eq!(matching_ids(&opened, "@people:Herbert"), vec![id1]);

    // (#15) Date-sorted composites use template_date parsing for presence and comparisons.
    assert_eq!(matching_ids(&opened, "#pub_comp:true"), vec![id1]);
    assert_eq!(matching_ids(&opened, "#pub_comp:false"), vec![id2]);
    assert_eq!(matching_ids(&opened, "#pub_comp:>1960"), vec![id1]);
    assert_eq!(matching_ids(&opened, "#pub_comp:<1970"), vec![id1]);
    assert!(matching_ids(&opened, "#pub_comp:>2000").is_empty());

    // (#32) book_values handles last_modified (case-insensitively) and timestamp.
    let m1 = metadata(&lib, id1).unwrap();
    let stored = template::Stored::for_library(&lib).unwrap();
    let lookup = |_: &str| -> bindery_catalogue::Result<String> { Ok(String::new()) };
    let ctx = template::Context {
        metadata: &m1,
        stored: Some(&stored),
        field: &lookup,
    };
    let lm = ctx
        .render("program: book_values('Last_Modified', 'title:Dune', ',', 0)")
        .unwrap();
    assert!(!lm.is_empty());
    assert_eq!(
        lm,
        ctx.render("program: book_values('last_modified', 'title:Dune', ',', 0)")
            .unwrap()
    );
    let ts = ctx
        .render("program: book_values('timestamp', 'title:Dune', ',', 0)")
        .unwrap();
    assert!(ts.contains("2025-02-03"), "{ts}");
}

#[test]
fn stored_composite_snapshot_does_not_poison_template_search_snapshot() {
    if run_with_isolated_config(
        "stored_composite_snapshot_does_not_poison_template_search_snapshot",
        "BINDERY_COMPOSITE_SNAPSHOT_CHILD",
    ) {
        return;
    }
    let cfg = bindery_catalogue::preferences::config_dir().unwrap();
    fs::create_dir_all(&cfg).unwrap();
    fs::write(
        cfg.join("tweaks.json"),
        r#"{"allow_template_database_functions_in_composites": true}"#,
    )
    .unwrap();

    let (dir, lib) = new_library();
    custom::create(
        &lib,
        "badge",
        "Badge",
        "composite",
        false,
        json!({"composite_template": "{title}-BADGE"}),
    )
    .unwrap();
    custom::create(
        &lib,
        "peer_count",
        "Peer Count",
        "composite",
        false,
        json!({"composite_template": "program: book_count('author:Ada', 0)"}),
    )
    .unwrap();
    let id = add_txt(
        &lib,
        dir.path(),
        "a.txt",
        "body",
        import("Alpha", &["Ada"], &[]),
    );

    let opened = Library::open(&lib).unwrap();
    assert_eq!(
        opened.books[0].extra.get("#peer_count"),
        Some(&vec!["1".to_owned()])
    );
    assert_eq!(
        matching_ids(
            &opened,
            r##"template:"program: book_values('#badge', 'author:Ada', ',', 0)#@#:t:=Alpha-BADGE""##,
        ),
        vec![id]
    );
}

#[test]
fn audit_fixes_archive_restore_annotations_bulk_moves_plugboards_title_sort_and_bibtex() {
    use bindery_catalogue::{annotations, attach_format_archived, bulk, catalog, wireless_sync};
    use chrono::Utc;

    let (dir, lib_a) = new_library();
    let (_dir_b, lib_b) = new_library();

    // 1. attach_format_archived archives replaced format to trash; restore_format swaps live format safely.
    let v1 = dir.path().join("v1.txt");
    let v2 = dir.path().join("v2.txt");
    fs::write(&v1, "version-1").unwrap();
    fs::write(&v2, "version-2").unwrap();
    let id_a = add(&lib_a, &v1, &import("Alpha", &["Writer"], &[])).unwrap();
    attach_format_archived(&lib_a, id_a, &v2, true).unwrap();
    assert!(
        removed_formats(&lib_a)
            .unwrap()
            .contains(&(id_a, "TXT".into()))
    );
    let live_path = Library::open(&lib_a).unwrap().books[0]
        .file(&lib_a, &Library::open(&lib_a).unwrap().books[0].formats[0])
        .unwrap();
    assert_eq!(fs::read_to_string(&live_path).unwrap(), "version-2");
    // Restoring v1 while v2 is live swaps v2 into trash instead of destroying v2!
    restore_format(&lib_a, id_a, "TXT").unwrap();
    assert_eq!(fs::read_to_string(&live_path).unwrap(), "version-1");
    assert!(
        removed_formats(&lib_a)
            .unwrap()
            .contains(&(id_a, "TXT".into()))
    );
    restore_format(&lib_a, id_a, "TXT").unwrap();
    assert_eq!(fs::read_to_string(&live_path).unwrap(), "version-2");

    // 2. Reimporting unchanged Kindle clippings preserves Bindery-edited notes & respects tombstones.
    let clip = dir.path().join("My Clippings.txt");
    fs::write(
        &clip,
        "Alpha (Writer)\n- Your Highlight on Location 10-12 | Added on Monday, January 1, 2024 10:00:00 AM\n\nFirst passage\n==========\n",
    )
    .unwrap();
    assert_eq!(
        annotations::import_from_file_scoped(&lib_a, Some(id_a), "TXT", &clip)
            .unwrap()
            .0,
        1
    );
    let ann_id = annotations::list(&lib_a, Some(id_a), None, None).unwrap()[0].id;
    annotations::update_note(&lib_a, ann_id, "My saved Bindery note", None).unwrap();
    // Reimporting unchanged clippings must NOT wipe the saved note.
    annotations::import_from_file_scoped(&lib_a, Some(id_a), "TXT", &clip).unwrap();
    let after_reimport = annotations::list(&lib_a, Some(id_a), None, None).unwrap();
    assert_eq!(after_reimport.len(), 1);
    assert_eq!(after_reimport[0].notes, "My saved Bindery note");
    // Deleting creates a tombstone; reimporting unchanged clippings must NOT resurrect it.
    annotations::delete(&lib_a, ann_id).unwrap();
    annotations::import_from_file_scoped(&lib_a, Some(id_a), "TXT", &clip).unwrap();
    assert!(
        annotations::list(&lib_a, Some(id_a), None, None)
            .unwrap()
            .is_empty()
    );

    // 3. All-books Calibre backup preserves both books & identically named bookmarks;
    //    whole-library Markdown includes both book titles; multi-book Kindle clippings route properly.
    let id_b = add(&lib_a, &v2, &import("Beta", &["Second Author"], &[])).unwrap();
    annotations::add(
        &lib_a,
        &annotations::NewAnnotation {
            book_id: id_a,
            format: "TXT".into(),
            annot_type: "bookmark".into(),
            title: "Chapter 1".into(),
            notes: "Note on Alpha".into(),
            ..Default::default()
        },
    )
    .unwrap();
    annotations::add(
        &lib_a,
        &annotations::NewAnnotation {
            book_id: id_b,
            format: "TXT".into(),
            annot_type: "bookmark".into(),
            title: "Chapter 1".into(),
            notes: "Note on Beta".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let all_items = annotations::list(&lib_a, None, None, None).unwrap();
    let backup = annotations::export_calibre_json_for_items(&all_items).unwrap();
    let all_md = annotations::export_markdown_for_items(false, &all_items);
    assert!(all_md.contains("## Alpha"), "{all_md}");
    assert!(all_md.contains("## Beta"), "{all_md}");

    let (_dir_c, lib_c) = new_library();
    let c_a = add(&lib_c, &v1, &import("Alpha", &["Writer"], &[])).unwrap();
    let c_b = add(&lib_c, &v2, &import("Beta", &["Second Author"], &[])).unwrap();
    let (imp_count, unmatched) =
        annotations::import_calibre_json_scoped(&lib_c, Some(c_a), "TXT", &backup).unwrap();
    assert_eq!((imp_count, unmatched), (2, 0));
    let anns_ca = annotations::list(&lib_c, Some(c_a), None, None).unwrap();
    let anns_cb = annotations::list(&lib_c, Some(c_b), None, None).unwrap();
    assert_eq!(anns_ca.len(), 1);
    assert_eq!(anns_cb.len(), 1);
    assert_eq!(anns_ca[0].notes, "Note on Alpha");
    assert_eq!(anns_cb[0].notes, "Note on Beta");

    // Multi-book Kindle clippings file routes each highlight to its matching book.
    let multi_clip = dir.path().join("multi.txt");
    fs::write(
        &multi_clip,
        "Alpha (Writer)\n- Your Highlight on Location 1 | Added on Monday, January 1, 2024\n\nAlpha quote\n==========\n\
         Beta (Second Author)\n- Your Highlight on Location 2 | Added on Monday, January 1, 2024\n\nBeta quote\n==========\n",
    )
    .unwrap();
    assert_eq!(
        annotations::import_from_file_scoped(&lib_c, Some(c_a), "TXT", &multi_clip)
            .unwrap()
            .0,
        2
    );
    assert!(
        annotations::list(&lib_c, Some(c_a), None, None)
            .unwrap()
            .iter()
            .any(|a| a.highlighted_text == "Alpha quote")
    );
    assert!(
        annotations::list(&lib_c, Some(c_b), None, None)
            .unwrap()
            .iter()
            .any(|a| a.highlighted_text == "Beta quote")
    );

    // 4. Bulk preview_search_replace_for_edit matches bulk::apply when Basic tab mutates S&R source.
    let spec = bulk::BulkEdit {
        series: Some("Series 3".into()),
        search_replace_steps: vec![bulk::SearchReplaceStep {
            field: "series".into(),
            destination: Some("title".into()),
            mode: bulk::ReplaceMode::Replace,
            search: "Series 3".into(),
            replace: "Lost Kingdom".into(),
            regex: false,
            case_sensitive: false,
            ..Default::default()
        }],
        ..Default::default()
    };
    let prev = bulk::preview_search_replace_for_edit(&lib_c, &[c_a, c_b], &spec, 6).unwrap();
    assert_eq!(prev[0].2, "Lost Kingdom");
    assert_eq!(prev[1].2, "Lost Kingdom");

    // 5. Move -> restore -> move never duplicates UUIDs; moves & merges copy last_read_positions,
    //    book_storage, books_plugin_data, and conversion_options.
    {
        let db = rusqlite::Connection::open(lib_a.join("metadata.db")).unwrap();
        db.execute(
            "INSERT INTO last_read_positions(book, format, user, device, cfi, epoch, pos_frac) VALUES (?1, 'TXT', 'local', 'tablet', '/2/4', 100.0, 0.55)",
            [id_a],
        )
        .unwrap();
        db.execute(
            "INSERT INTO book_storage(book, format, user_type, user, timestamp, data) VALUES (?1, 'TXT', 'local', 'local', 100.0, '{\"k\":1}')",
            [id_a],
        )
        .unwrap();
        db.execute(
            "INSERT INTO books_plugin_data(book, name, val) VALUES (?1, 'my_plugin', '{\"v\":2}')",
            [id_a],
        )
        .unwrap();
    }
    let m1 = bulk::copy_to_library(&lib_a, &lib_b, &[id_a], true).unwrap();
    assert!(m1.errors.is_empty());
    let dst_books_1 = Library::open(&lib_b).unwrap().books;
    assert_eq!(dst_books_1.len(), 1);
    let dst_id_1 = dst_books_1[0].id;
    {
        let db = rusqlite::Connection::open(lib_b.join("metadata.db")).unwrap();
        let pos: f64 = db
            .query_row(
                "SELECT pos_frac FROM last_read_positions WHERE book=?1",
                [dst_id_1],
                |r| r.get(0),
            )
            .unwrap();
        assert!((pos - 0.55).abs() < 1e-6);
        let bs: String = db
            .query_row(
                "SELECT data FROM book_storage WHERE book=?1",
                [dst_id_1],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(bs, "{\"k\":1}");
        let pd: String = db
            .query_row(
                "SELECT val FROM books_plugin_data WHERE book=?1",
                [dst_id_1],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(pd, "{\"v\":2}");
    }
    restore_book(&lib_a, id_a).unwrap();
    edit(&lib_a, id_a, &fields(&[("title", "Alpha Revised")]), None).unwrap();
    let m2 = bulk::copy_to_library(&lib_a, &lib_b, &[id_a], true).unwrap();
    assert!(m2.errors.is_empty());
    let dst_books_2 = Library::open(&lib_b).unwrap().books;
    assert_eq!(dst_books_2.len(), 2);
    let u1 = metadata(&lib_b, dst_books_2[0].id).unwrap()["uuid"].clone();
    let u2 = metadata(&lib_b, dst_books_2[1].id).unwrap()["uuid"].clone();
    assert_ne!(u1, u2, "second move must not duplicate UUID in destination");

    // Wireless sync disambiguates legacy duplicate UUIDs instead of updating the wrong book.
    custom::create(&lib_b, "read", "Read", "bool", false, json!({})).unwrap();
    let dup_uuid = u1.as_str().unwrap().to_owned();
    let b1_id = dst_books_2[0].id;
    let b2_id = dst_books_2[1].id;
    {
        let db = rusqlite::Connection::open(lib_b.join("metadata.db")).unwrap();
        db.create_scalar_function(
            "title_sort",
            1,
            rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
            |ctx| ctx.get::<String>(0),
        )
        .unwrap();
        db.execute(
            "UPDATE books SET uuid=?1 WHERE id=?2",
            rusqlite::params![dup_uuid, b2_id],
        )
        .unwrap();
    }
    let dev_opts = json!({ "isReadSyncCol": "#read" });
    let decisions = wireless_sync::synchronize_inventory(
        &lib_b,
        None,
        &dev_opts,
        &[json!({
            "uuid": dup_uuid,
            "application_id": b2_id,
            "title": "Alpha Revised",
            "_is_read_": true,
            "_sync_type_": 2,
            "user_metadata": {}
        })],
        Utc::now(),
    )
    .unwrap();
    assert_eq!(decisions[0].id, Some(b2_id));
    assert_eq!(metadata(&lib_b, b1_id).unwrap()["#read"], Value::Null);
    assert_eq!(metadata(&lib_b, b2_id).unwrap()["#read"], Value::Bool(true));

    // 6. merge_books & bulk::apply (languages with auto_title_sort: false) preserve custom title_sort
    //    AND merge_books copies last_read_positions.
    edit(
        &lib_b,
        b2_id,
        &fields(&[
            ("title", "The Great Gatsby"),
            ("title_sort", "001 Gatsby"),
            ("languages", "eng"),
        ]),
        None,
    )
    .unwrap();
    bulk::apply(
        &lib_b,
        &[b2_id],
        &bulk::BulkEdit {
            languages: Some("fra".into()),
            auto_title_sort: false,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(metadata(&lib_b, b2_id).unwrap()["title_sort"], "001 Gatsby");
    bulk::merge_books_with_mode(&lib_b, b2_id, &[b1_id], bulk::MergeMode::DeleteOthers).unwrap();
    assert_eq!(metadata(&lib_b, b2_id).unwrap()["title_sort"], "001 Gatsby");
    {
        let db = rusqlite::Connection::open(lib_b.join("metadata.db")).unwrap();
        let merged_pos: f64 = db
            .query_row(
                "SELECT pos_frac FROM last_read_positions WHERE book=?1",
                [b2_id],
                |r| r.get(0),
            )
            .unwrap();
        assert!((merged_pos - 0.55).abs() < 1e-6);
    }

    // 7. Plugboard targeting rating embeds numeric rating on Save to Disk instead of wiping it.
    let epub_src =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../formats/tests/fixtures/harbour.epub");
    let epub_id = add(&lib_b, &epub_src, &Import::default()).unwrap();
    {
        let db = rusqlite::Connection::open(lib_b.join("metadata.db")).unwrap();
        let pb = json!({ "epub": { "save_to_disk": [["5", "rating"]] } });
        db.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES('plugboards', ?1)",
            [pb.to_string()],
        )
        .unwrap();
    }
    let export_dir = dir.path().join("exported_pb");
    fs::create_dir_all(&export_dir).unwrap();
    let lib_snap = Library::open(&lib_b).unwrap();
    let epub_book = lib_snap.books.iter().find(|b| b.id == epub_id).unwrap();
    bindery_catalogue::export::Options {
        update: true,
        single_dir: true,
        ..Default::default()
    }
    .save_book(&lib_b, epub_book, &export_dir)
    .unwrap();
    let exported_epub = fs::read_dir(&export_dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| p.extension() == Some("epub".as_ref()))
        .unwrap();
    // Calibre OPF stores ratings on the 0–10 half-star scale (5 stars = 10.0).
    assert_eq!(
        bindery_formats::read_metadata(&exported_epub)
            .unwrap()
            .rating,
        Some(10.0)
    );

    // 8. BibTeX catalog escapes quotes as {"} matching stock Calibre 9.19.
    edit(
        &lib_b,
        epub_id,
        &fields(&[("title", "Say \"Hello\"")]),
        None,
    )
    .unwrap();
    let bib_path = dir.path().join("catalog.bib");
    catalog::generate(
        &lib_b,
        &[epub_id],
        &bib_path,
        "Catalog",
        "title,authors",
        "id",
    )
    .unwrap();
    let bib = fs::read_to_string(&bib_path).unwrap();
    assert!(bib.contains(r#"Say {"}Hello{"}"#), "{bib}");
    assert!(!bib.contains(r#"{\\"}"#), "{bib}");

    // 9. template::validate accepts valid templates and rejects empty/invalid/python templates.
    assert!(template::validate("{series} {series_index}").is_ok());
    assert!(template::validate("program: strcat('a', 'b')").is_ok());
    assert!(template::validate("").is_err());
    assert!(template::validate("   ").is_err());
    assert!(template::validate("python: return 'x'").is_err());
    assert!(template::validate("{unclosed").is_err());
    assert!(template::validate("{title:0>9999s}").is_err());
}

#[test]
fn working_tree_fixes_template_globals_annotations_plugboard_bulk_and_wireless() {
    use bindery_catalogue::{annotations, bulk, conversion, plugboard, wireless_sync};
    use chrono::Utc;

    // 1. template::Context::render_with_globals exposes Kobo/device globals cleanly.
    let meta = json!({"title": "Dune"});
    let lookup = |k: &str| Ok(meta[k].as_str().unwrap_or_default().to_owned());
    let ctx = template::Context {
        metadata: &meta,
        stored: None,
        field: &lookup,
    };
    let globals = BTreeMap::from([
        ("serial_number".into(), "N418123456".into()),
        ("firmware_version".into(), "4.38.23038".into()),
        ("display_firmware_version".into(), "4.38".into()),
        ("dbversion".into(), "174".into()),
    ]);
    assert_eq!(
        ctx.render_with_globals(
            "program: strcat(globals(serial_number), '|', globals(firmware_version), '|', globals(dbversion))",
            &globals
        )
        .unwrap(),
        "N418123456|4.38.23038|174"
    );
    assert_eq!(
        ctx.render_with_globals(
            "{title:program: globals(display_firmware_version)}",
            &globals
        )
        .unwrap(),
        "4.38"
    );

    // 2. Annotations: timeless local edits preserved, timestamped re-import strictly idempotent,
    //    searchable_text uses \n\x1f\n for highlights and title-only for bookmarks,
    //    duplicate UUID disambiguation, default_format preference, strict author matching.
    let (dir, lib) = new_library();
    let f_epub = dir.path().join("book.epub");
    let f_txt = dir.path().join("book.txt");
    fs::write(&f_epub, "epub").unwrap();
    fs::write(&f_txt, "txt").unwrap();
    let id1 = add(&lib, &f_txt, &import("Dune", &["Frank Herbert"], &[])).unwrap();
    let id2 = add(&lib, &f_txt, &import("Dune", &["An Author"], &[])).unwrap();

    // Timeless annotation: local note & color must not be overwritten by timeless re-import,
    // while empty local note gets filled by incoming timeless note.
    let timeless = annotations::NewAnnotation {
        book_id: id1,
        format: "EPUB".into(),
        annot_type: "highlight".into(),
        highlighted_text: "Fear is the mind-killer".into(),
        color: "yellow".into(),
        annot_id: Some("timeless-1".into()),
        ..Default::default()
    };
    assert_eq!(
        annotations::import_extracted_batch(&lib, vec![timeless.clone()]).unwrap(),
        1
    );
    let mut timeless_with_note = timeless;
    timeless_with_note.notes = "Added from reader".into();
    assert_eq!(
        annotations::import_extracted_batch(&lib, vec![timeless_with_note.clone()]).unwrap(),
        1
    );
    let saved_id = annotations::list(&lib, Some(id1), None, None).unwrap()[0].id;
    annotations::update_note(&lib, saved_id, "Local Bindery edit", Some("purple")).unwrap();
    assert_eq!(
        annotations::import_extracted_batch(&lib, vec![timeless_with_note]).unwrap(),
        0
    );
    let after = annotations::list(&lib, Some(id1), None, None).unwrap();
    assert_eq!(after[0].notes, "Local Bindery edit");
    assert_eq!(after[0].color, "purple");

    // Check searchable_text uses "\n\x1f\n" for highlights and title-only for bookmarks.
    let bm = annotations::add(
        &lib,
        &annotations::NewAnnotation {
            book_id: id1,
            format: "EPUB".into(),
            annot_type: "bookmark".into(),
            title: "Chapter One".into(),
            notes: "Secret bookmark note".into(),
            ..Default::default()
        },
    )
    .unwrap();
    {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        let hl_search: String = db
            .query_row(
                "SELECT searchable_text FROM annotations WHERE id=?1",
                [saved_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            hl_search,
            "Fear is the mind-killer\n\x1f\nLocal Bindery edit"
        );
        let bm_search: String = db
            .query_row(
                "SELECT searchable_text FROM annotations WHERE id=?1",
                [bm.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(bm_search, "Chapter One\n\x1f\nSecret bookmark note");
    }

    // Identical timestamped clipping re-import is strictly idempotent (0 written, 0 dirtied).
    let ts_item = annotations::NewAnnotation {
        book_id: id1,
        format: "AZW3".into(),
        annot_type: "highlight".into(),
        highlighted_text: "Spice extends life".into(),
        notes: "Note".into(),
        annot_id: Some("ts-1".into()),
        timestamp: Some(1_700_000_000.0),
        ..Default::default()
    };
    assert_eq!(
        annotations::import_extracted_batch(&lib, vec![ts_item.clone()]).unwrap(),
        1
    );
    {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        db.execute("DELETE FROM annotations_dirtied", []).unwrap();
    }
    assert_eq!(
        annotations::import_extracted_batch(&lib, vec![ts_item]).unwrap(),
        0
    );
    {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        let dirtied: i64 = db
            .query_row("SELECT COUNT(*) FROM annotations_dirtied", [], |r| r.get(0))
            .unwrap();
        assert_eq!(dirtied, 0);
    }

    // import_calibre_json_scoped prefers explicit default_format on target book and disambiguates
    // duplicate UUIDs via title (leaving truly ambiguous duplicate UUID unmatched).
    let single_json = json!({
        "version": 1,
        "type": "calibre_annotation_collection",
        "annotations": [
            {"type": "highlight", "uuid": "fmt-pref-1", "highlighted_text": "Explicit format check"},
            {"type": "highlight", "uuid": "empty-skip", "highlighted_text": "", "book_title": "Other Book"}
        ]
    })
    .to_string();
    let (imp, unm) =
        annotations::import_calibre_json_scoped(&lib, Some(id1), "KEPUB", &single_json).unwrap();
    assert_eq!((imp, unm), (1, 0));
    let imported_ann = annotations::list(&lib, Some(id1), Some("KEPUB"), None).unwrap();
    assert_eq!(imported_ann.len(), 1);
    assert_eq!(imported_ann[0].highlighted_text, "Explicit format check");

    let shared_uuid = metadata(&lib, id1).unwrap()["uuid"]
        .as_str()
        .unwrap()
        .to_owned();
    let id3 = add(
        &lib,
        &f_txt,
        &import("Dune Messiah", &["Frank Herbert"], &[]),
    )
    .unwrap();
    {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        db.create_scalar_function(
            "title_sort",
            -1,
            rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
            |ctx| ctx.get::<String>(0),
        )
        .unwrap();
        db.execute(
            "UPDATE books SET uuid=?1 WHERE id=?2",
            rusqlite::params![shared_uuid, id3],
        )
        .unwrap();
    }
    let dup_uuid_json = json!([
        {"type": "highlight", "uuid": "dup-u-1", "highlighted_text": "Messiah quote", "book_uuid": shared_uuid, "book_title": "Dune Messiah"},
        {"type": "highlight", "uuid": "dup-u-2", "highlighted_text": "Ambiguous quote", "book_uuid": shared_uuid},
        {"type": "highlight", "uuid": "dup-u-3", "highlighted_text": "Unrelated quote", "book_uuid": shared_uuid, "book_title": "Unknown Edition"}
    ])
    .to_string();
    let (imp2, unm2) =
        annotations::import_calibre_json_scoped(&lib, None, "TXT", &dup_uuid_json).unwrap();
    assert_eq!((imp2, unm2), (1, 2));
    assert!(
        annotations::list(&lib, Some(id3), None, None)
            .unwrap()
            .iter()
            .any(|a| a.highlighted_text == "Messiah quote")
    );

    // Kindle clippings author matching: "an" must NOT false-match "Frank Herbert",
    // while "Herbert, Frank" matches "Frank Herbert".
    let clip_path = dir.path().join("clip.txt");
    fs::write(
        &clip_path,
        "Dune (an)\n- Your Highlight on Location 1 | Added on Monday, January 1, 2024\n\nMatches An Author only\n==========\n\
         Dune (Herbert, Frank)\n- Your Highlight on Location 2 | Added on Monday, January 1, 2024\n\nMatches Frank Herbert only\n==========\n",
    )
    .unwrap();
    let (k_imp, k_unm) =
        annotations::import_from_file_scoped(&lib, None, "TXT", &clip_path).unwrap();
    assert_eq!((k_imp, k_unm), (2, 0));
    assert!(
        annotations::list(&lib, Some(id1), None, None)
            .unwrap()
            .iter()
            .any(|a| a.highlighted_text == "Matches Frank Herbert only")
    );
    assert!(
        !annotations::list(&lib, Some(id1), None, None)
            .unwrap()
            .iter()
            .any(|a| a.highlighted_text == "Matches An Author only")
    );
    assert!(
        annotations::list(&lib, Some(id2), None, None)
            .unwrap()
            .iter()
            .any(|a| a.highlighted_text == "Matches An Author only")
    );

    // 3. Plugboard & conversion clamping + per-op error substitution (P22).
    let boards = json!({
        "epub": {
            "any device": [
                [" 3.5 ", "series_index"],
                ["9.0", "rating"],
                ["program: invalid((", "publisher"],
                ["{title} OK", "title"]
            ]
        }
    });
    let dune = json!({"title": "Dune"});
    let applied = plugboard::apply_with_stored(&dune, &boards, "epub", "any device", None).unwrap();
    assert_eq!(applied["series_index"], json!(3.5));
    assert_eq!(applied["rating"], json!(5.0));
    assert_eq!(applied["publisher"], "PLUGBOARD TEMPLATE ERROR");
    assert_eq!(applied["title"], "Dune OK");

    let nan_boards = json!({"epub": {"any device": [["NaN", "series_index"]]}});
    let applied_nan =
        plugboard::apply_with_stored(&dune, &nan_boards, "epub", "any device", None).unwrap();
    assert!(applied_nan["series_index"].is_null());

    // conversion::embed_export clamps rating > 5 to 10.0 on the 0..=10 scale.
    let epub_fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../formats/tests/fixtures/harbour.epub");
    let epub_out = dir.path().join("clamped.epub");
    fs::copy(&epub_fixture, &epub_out).unwrap();
    conversion::embed_export(
        &json!({
            "title": "Clamped",
            "authors": ["Ada"],
            "rating": 9.0,
            "series": "S",
            "series_index": " 2.5 ",
            "identifiers": {},
            "user_metadata": {}
        }),
        &epub_out,
        None,
    )
    .unwrap();
    let embedded_mi = bindery_formats::read_metadata(&epub_out).unwrap();
    assert_eq!(embedded_mi.rating, Some(10.0));
    assert_eq!(embedded_mi.series_index, Some(2.5));

    // 4. Bulk auto_title_sort / auto_author_sort do not overwrite S&R results, and
    //    copy_book_auxiliary_rows handles non-TEXT SQLite values cleanly.
    let id4 = add(&lib, &f_txt, &import("The Beta", &["Ada Lovelace"], &[])).unwrap();
    bulk::apply(
        &lib,
        &[id4],
        &bulk::BulkEdit {
            auto_title_sort: true,
            auto_author_sort: true,
            search_replace_steps: vec![bulk::SearchReplaceStep {
                field: "title".into(),
                destination: Some("title_sort".into()),
                mode: bulk::ReplaceMode::Replace,
                search: "The Beta".into(),
                replace: "Custom SR Sort".into(),
                regex: false,
                case_sensitive: true,
                ..Default::default()
            }],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(metadata(&lib, id4).unwrap()["title_sort"], "Custom SR Sort");

    {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        db.execute(
            "INSERT INTO books_plugin_data(book, name, val) VALUES (?1, 'int_val', 42)",
            [id4],
        )
        .unwrap();
    }
    let (_dst_dir, dst_lib) = new_library();
    let cp = bulk::copy_to_library(&lib, &dst_lib, &[id4], false).unwrap();
    assert_eq!(cp.copied_books, 1);
    assert!(cp.errors.is_empty(), "{:?}", cp.errors);

    // 5. Wireless sync disambiguates duplicate UUIDs with Unicode case-folding.
    let (_ws_dir, ws_lib) = new_library();
    custom::create(&ws_lib, "read", "Read", "bool", false, json!({})).unwrap();
    let w1 = add(&ws_lib, &f_txt, &import("Étoile", &["Author"], &[])).unwrap();
    let w2 = add(&ws_lib, &f_txt, &import("Soleil", &["Author"], &[])).unwrap();
    let ws_uuid = metadata(&ws_lib, w1).unwrap()["uuid"]
        .as_str()
        .unwrap()
        .to_owned();
    {
        let db = rusqlite::Connection::open(ws_lib.join("metadata.db")).unwrap();
        db.create_scalar_function(
            "title_sort",
            -1,
            rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
            |ctx| ctx.get::<String>(0),
        )
        .unwrap();
        db.execute(
            "UPDATE books SET uuid=?1 WHERE id=?2",
            rusqlite::params![ws_uuid, w2],
        )
        .unwrap();
    }
    let decs = wireless_sync::synchronize_inventory(
        &ws_lib,
        None,
        &json!({"isReadSyncCol": "#read"}),
        &[json!({
            "uuid": ws_uuid,
            "title": "éTOILE",
            "_is_read_": true,
            "_sync_type_": 2,
            "user_metadata": {}
        })],
        Utc::now(),
    )
    .unwrap();
    assert_eq!(decs[0].id, Some(w1));
    assert_eq!(metadata(&ws_lib, w1).unwrap()["#read"], Value::Bool(true));
    assert!(metadata(&ws_lib, w2).unwrap()["#read"].is_null());
}

#[test]
fn calibre_919_parity_orphans_languages_composite_pages_fts_calnotes_csv_and_bulk() {
    use bindery_catalogue::{bulk, catalog, check, scan_pages};

    let (dir, lib) = new_library();
    let src = dir.path().join("sample.txt");
    fs::write(&src, "A".repeat(2500)).unwrap();

    custom::create(&lib, "shelf", "Shelf", "text", false, json!({})).unwrap();
    custom::create(&lib, "stars", "Stars", "rating", false, json!({})).unwrap();
    custom::create(
        &lib,
        "editors",
        "Editors",
        "text",
        true,
        json!({"is_names": true}),
    )
    .unwrap();
    custom::create(&lib, "read_on", "Read On", "datetime", false, json!({})).unwrap();
    custom::create(
        &lib,
        "pub_display",
        "Pub Display",
        "composite",
        false,
        json!({"composite_template": "{pubdate}"}),
    )
    .unwrap();

    let id1 = add(
        &lib,
        &src,
        &import(
            "The Great Book",
            &["Frank Herbert", "Brian Herbert"],
            &[
                ("tags", "OrphanTag, KeepTag"),
                ("series", "OrphanSeries"),
                ("series_index", "2.5"),
                ("publisher", "OrphanPress"),
                ("rating", "4"),
                ("languages", "eng"),
                ("pubdate", "1965-08-01"),
                (
                    "comments",
                    "<p><b>Bold</b> and <i>italic</i></p><ul><li>First</li></ul>",
                ),
                ("#shelf", "OrphanShelf"),
                ("#stars", "8"),
                ("#editors", "Alice & Bob"),
                ("#read_on", "2024-06-15"),
            ],
        ),
    )
    .unwrap();

    // P13: Composite {pubdate} defaults to Calibre's "MMM yyyy" display format.
    assert_eq!(metadata(&lib, id1).unwrap()["#pub_display"], "Aug 1965");

    // P12: Direct edit of languages alone does NOT overwrite books.sort.
    edit(
        &lib,
        id1,
        &fields(&[("title_sort", "My Custom Sort")]),
        None,
    )
    .unwrap();
    edit(&lib, id1, &fields(&[("languages", "fra")]), None).unwrap();
    assert_eq!(metadata(&lib, id1).unwrap()["title_sort"], "My Custom Sort");

    // P18: CSV catalog halves custom #rating, joins is_names with " & ", formats custom datetime
    //      suppressing UNDEFINED_DATE, and converts HTML comments to clean Markdown.
    let csv_path = dir.path().join("cat.csv");
    catalog::generate(
        &lib,
        &[id1],
        &csv_path,
        "Cat",
        "title,comments,#stars,#editors,#read_on",
        "id",
    )
    .unwrap();
    let csv = fs::read_to_string(&csv_path).unwrap();
    assert!(csv.contains("**Bold** and *italic*"), "{csv}");
    assert!(csv.contains("- First"), "{csv}");
    assert!(csv.contains("\"4\""), "custom rating halved in CSV: {csv}");
    assert!(
        csv.contains("\"Alice & Bob\""),
        "is_names joined with & in CSV: {csv}"
    );
    assert!(
        csv.contains("2024-06-15"),
        "custom datetime formatted in CSV: {csv}"
    );

    // P10: Replacing/clearing links prunes orphaned dictionary rows.
    edit(
        &lib,
        id1,
        &fields(&[
            ("tags", "KeepTag"),
            ("series", ""),
            ("publisher", ""),
            ("rating", "0"),
            ("#shelf", ""),
        ]),
        None,
    )
    .unwrap();
    {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        for (table, col, val) in [
            ("tags", "name", "OrphanTag"),
            ("series", "name", "OrphanSeries"),
            ("publishers", "name", "OrphanPress"),
            ("custom_column_1", "value", "OrphanShelf"),
        ] {
            let count: i64 = db
                .query_row(
                    &format!("SELECT COUNT(*) FROM {table} WHERE {col}=?1"),
                    [val],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(count, 0, "orphan row left in {table} for {val}");
        }
        let ratings_count: i64 = db
            .query_row("SELECT COUNT(*) FROM ratings", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ratings_count, 0);
    }

    // P15: pages:0, pages:<0, pages:-1 work alongside pages:true/false/<10, plus scan_pages.
    let id2 = add(&lib, &src, &import("Unscanned", &["Ada"], &[])).unwrap();
    let id3 = add(&lib, &src, &import("Corrupt", &["Ada"], &[])).unwrap();
    {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        db.execute(
            "UPDATE books_pages_link SET pages = 0, needs_scan = 1 WHERE book = ?1",
            [id2],
        )
        .unwrap();
        db.execute(
            "UPDATE books_pages_link SET pages = -1, needs_scan = 0 WHERE book = ?1",
            [id3],
        )
        .unwrap();
    }
    let opened = Library::open(&lib).unwrap();
    assert_eq!(matching_ids(&opened, "pages:<0"), vec![id3]);
    assert_eq!(matching_ids(&opened, "pages:-1"), vec![id3]);
    assert!(matching_ids(&opened, "pages:0").contains(&id2));
    assert!(!matching_ids(&opened, "pages:<10").contains(&id2));
    assert!(!matching_ids(&opened, "pages:<10").contains(&id3));

    assert!(scan_pages(&lib, &[id2]).unwrap() == 1);
    let after_scan = metadata(&lib, id2).unwrap();
    assert_eq!(after_scan["pages"], 1);
    {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        let algo: i64 = db
            .query_row(
                "SELECT algorithm FROM books_pages_link WHERE book = ?1",
                [id2],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(algo, 4);
    }

    // P29: swap_title_author escapes '&' in title so it stays a single author.
    let id_amp = add(
        &lib,
        &src,
        &import("Pride & Prejudice", &["Jane Austen"], &[]),
    )
    .unwrap();
    bulk::apply(
        &lib,
        &[id_amp],
        &bulk::BulkEdit {
            swap_title_author: true,
            ..Default::default()
        },
    )
    .unwrap();
    let swapped = metadata(&lib, id_amp).unwrap();
    assert_eq!(swapped["title"], "Jane Austen");
    assert_eq!(swapped["authors"], json!(["Pride & Prejudice"]));

    // P30: Bulk S&R supports Python \1 / \g<name> backrefs and per-item multi-value iteration.
    bulk::apply(
        &lib,
        &[id1],
        &bulk::BulkEdit {
            search_replace_steps: vec![bulk::SearchReplaceStep {
                field: "authors".into(),
                destination: None,
                mode: bulk::ReplaceMode::Replace,
                search: r"^(?P<first>\S+) (?P<last>\S+)$".into(),
                replace: r"\g<last>, \1".into(),
                regex: true,
                case_sensitive: true,
                ..Default::default()
            }],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        metadata(&lib, id1).unwrap()["authors"],
        json!(["Herbert, Frank", "Herbert, Brian"])
    );

    // P31: auto_number_series with series_start: None starts from DB next_series_index.
    edit(
        &lib,
        id1,
        &fields(&[("series", "Chronicle"), ("series_index", "2.5")]),
        None,
    )
    .unwrap();
    bulk::apply(
        &lib,
        &[id2, id3],
        &bulk::BulkEdit {
            series: Some("Chronicle".into()),
            auto_number_series: true,
            series_start: None,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(metadata(&lib, id2).unwrap()["series_index"], 3.0);
    assert_eq!(metadata(&lib, id3).unwrap()["series_index"], 4.0);

    // Interop: check.rs recognizes azw1, lrf, lrx, tpz as extra_formats (not extra_files).
    let book_dir = lib.join(metadata(&lib, id1).unwrap()["path"].as_str().unwrap());
    for ext in ["azw1", "lrf", "lrx", "tpz"] {
        fs::write(book_dir.join(format!("extra.{ext}")), b"data").unwrap();
    }
    let chk = check::library(&lib).unwrap();
    assert_eq!(chk.get("extra_formats").map(Vec::len), Some(4), "{chk:?}");
    assert!(!chk.contains_key("extra_files"), "{chk:?}");
    for ext in ["azw1", "lrf", "lrx", "tpz"] {
        fs::remove_file(book_dir.join(format!("extra.{ext}"))).unwrap();
    }

    // Interop: full-text-search.db enqueues affected (book, format) into dirtied_formats
    // without executing direct `DELETE FROM books_text` (which fails under stock Calibre's
    // `books_fts_delete_trg` when the custom `calibre` FTS5 tokenizer is absent).
    let fts_path = lib.join("full-text-search.db");
    {
        let fts = rusqlite::Connection::open(&fts_path).unwrap();
        fts.execute_batch(
            "CREATE TABLE books_text(id INTEGER PRIMARY KEY, book INTEGER NOT NULL, format TEXT NOT NULL COLLATE NOCASE, format_hash TEXT, searchable_text TEXT);
             CREATE TRIGGER books_fts_delete_trg BEFORE DELETE ON books_text BEGIN
                 SELECT RAISE(ABORT, 'no such tokenizer: calibre');
             END;
             CREATE TABLE dirtied_formats(book INTEGER NOT NULL, format TEXT NOT NULL, UNIQUE(book, format));",
        )
        .unwrap();
        fts.execute(
            "INSERT INTO books_text(book, format, format_hash, searchable_text) VALUES (?1, 'txt', 'h1', 'stale'), (?2, 'epub', 'h2', 'stale2')",
            rusqlite::params![id2, id3],
        )
        .unwrap();
    }
    let fresh = dir.path().join("fresh.txt");
    fs::write(&fresh, "updated text").unwrap();
    attach_format(&lib, id2, &fresh, true).unwrap();
    remove(&lib, id3).unwrap();
    {
        let fts = rusqlite::Connection::open(&fts_path).unwrap();
        let mut stmt = fts
            .prepare("SELECT book, format FROM dirtied_formats ORDER BY book, format")
            .unwrap();
        let dirtied: Vec<(i64, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            dirtied,
            vec![(id2, "TXT".to_owned()), (id3, "EPUB".to_owned())]
        );
    }

    // Interop: .calnotes/notes.db powers has_note: search and GPM has_note()/get_note().
    let notes_dir = lib.join(".calnotes");
    fs::create_dir_all(&notes_dir).unwrap();
    let herbert_id: i64 = {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        db.query_row(
            "SELECT id FROM authors WHERE name = 'Herbert| Frank'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    {
        let ndb = rusqlite::Connection::open(notes_dir.join("notes.db")).unwrap();
        ndb.execute_batch(
            "CREATE TABLE notes(id INTEGER PRIMARY KEY, item INTEGER NOT NULL, colname TEXT NOT NULL, doc TEXT NOT NULL, searchable_text TEXT NOT NULL DEFAULT '', ctime REAL NOT NULL DEFAULT 0, mtime REAL NOT NULL DEFAULT 0, UNIQUE(item, colname));",
        )
        .unwrap();
        ndb.execute(
            "INSERT INTO notes(item, colname, doc, searchable_text) VALUES (?1, 'authors', '<p>Sci-fi legend</p>', 'Sci-fi legend')",
            [herbert_id],
        )
        .unwrap();
    }
    let with_notes = Library::open(&lib).unwrap();
    assert_eq!(matching_ids(&with_notes, "has_note:true"), vec![id1]);
    assert!(!matching_ids(&with_notes, "has_note:false").contains(&id1));
    assert_eq!(matching_ids(&with_notes, "has_note:authors"), vec![id1]);
    assert_eq!(
        matching_ids(&with_notes, "has_note:author:Herbert"),
        vec![id1]
    );
    assert!(matching_ids(&with_notes, "has_note:tags").is_empty());
}

#[test]
fn calibre_919_adding_books_prefs_read_import_in_isolated_config() {
    if run_with_isolated_config(
        "calibre_919_adding_books_prefs_read_import_in_isolated_config",
        "BINDERY_P32_READ_IMPORT_CHILD",
    ) {
        return;
    }

    let cfg = bindery_catalogue::preferences::config_dir().unwrap();
    fs::create_dir_all(&cfg).unwrap();
    fs::write(
        cfg.join("global.py.json"),
        json!({
            "read_file_metadata": false,
            "filename_pattern": r"(?P<author>[^-]+) - (?P<title>.+)",
            "swap_author_names": true,
            "new_book_tags": ["Inbox", "ToRead"]
        })
        .to_string(),
    )
    .unwrap();

    let dir = tempfile::tempdir().unwrap();
    let epub_fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../formats/tests/fixtures/harbour.epub");
    let named = dir.path().join("Herbert, Frank - Dune.epub");
    fs::copy(&epub_fixture, &named).unwrap();

    let (mi, warning) = bindery_catalogue::read_import(&named);
    assert!(warning.is_none());
    assert_eq!(mi.title, "Dune");
    assert_eq!(mi.authors, vec!["Frank Herbert"]);
    assert_eq!(
        mi.fields.get("tags").map(String::as_str),
        Some("Inbox, ToRead")
    );
}

#[test]
fn calibre_919_gpm_template_parity_and_new_functions() {
    if run_with_isolated_config(
        "calibre_919_gpm_template_parity_and_new_functions",
        "BINDERY_CALIBRE_919_GPM_CHILD",
    ) {
        return;
    }
    let (dir, lib) = new_library();
    let src = dir.path().join("dune.txt");
    fs::write(&src, "The spice must flow.").unwrap();
    custom::create(
        &lib,
        "editors",
        "Editors",
        "text",
        true,
        json!({"is_names": true}),
    )
    .unwrap();
    let id = add(
        &lib,
        &src,
        &import(
            "Dune",
            &["Frank Herbert"],
            &[("pubdate", "1965-08-01"), ("#editors", "Alice & Bob")],
        ),
    )
    .unwrap();
    data_files::BookData::open(&lib, id)
        .unwrap()
        .add("maps/arrakis.txt", &b"map"[..], false)
        .unwrap();
    data_files::BookData::open(&lib, id)
        .unwrap()
        .add("notes.md", &b"note"[..], false)
        .unwrap();
    {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        db.execute(
            "INSERT INTO last_read_positions(book, format, user, device, cfi, epoch, pos_frac) VALUES (?1, 'TXT', 'local', 'dev', '/2/4', 100.0, 0.55)",
            [id],
        )
        .unwrap();
        let auth_id: i64 = db
            .query_row(
                "SELECT id FROM authors WHERE name='Frank Herbert'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        fs::create_dir_all(lib.join(".calnotes")).unwrap();
        let ndb = rusqlite::Connection::open(lib.join(".calnotes/notes.db")).unwrap();
        ndb.execute_batch(
            "CREATE TABLE notes(id INTEGER PRIMARY KEY, item INTEGER NOT NULL, colname TEXT NOT NULL, doc TEXT NOT NULL, searchable_text TEXT NOT NULL DEFAULT '', ctime REAL NOT NULL DEFAULT 0, mtime REAL NOT NULL DEFAULT 0, UNIQUE(item, colname));",
        )
        .unwrap();
        ndb.execute(
            "INSERT INTO notes(item, colname, doc, searchable_text) VALUES (?1, 'authors', '<p>Author bio</p>', 'Author bio')",
            [auth_id],
        )
        .unwrap();
    }

    let meta = bindery_catalogue::metadata_with_definitions(&lib, id, true).unwrap();
    let stored = template::Stored::for_library(&lib).unwrap();
    let lookup = |k: &str| Ok(meta[k].as_str().unwrap_or_default().to_owned());
    let ctx = template::Context {
        metadata: &meta,
        stored: Some(&stored),
        field: &lookup,
    };
    let eval = |prog: &str| ctx.render(&format!("program: {prog}")).unwrap();

    // P17 fixes:
    assert_eq!(eval("annotation_count()"), "");
    assert_eq!(
        eval("identifier_in_list('isbn:123, doi:abc', 'isbn')"),
        "isbn:123"
    );
    assert_eq!(eval("identifier_in_list('isbn:123', 'ISBN')"), "");
    assert_eq!(
        eval("list_contains('aa, bb', ',', 'a', 'FOUND', 'MISS')"),
        "FOUND"
    );
    assert_eq!(eval("format_date('not-a-date', 'yyyy')"), "BAD DATE");
    assert_eq!(
        eval("format_date('1970-01-02T00:00:00+00:00', 'to_number')"),
        "86400.0"
    );
    assert!(
        ctx.render("program: format_date_field('title', 'yyyy')")
            .is_err()
    );
    assert_eq!(eval("mod(10.7, 3)"), "1");
    assert_eq!(eval("round(2.5)"), "2");
    assert_eq!(eval("round(3.5)"), "4");
    assert!(ctx.render("program: rating_to_stars('6', '1')").is_err());
    assert!(ctx.render("program: rating_to_stars('-1', '1')").is_err());
    assert_eq!(eval("rating_to_stars('4.5', 'true')"), "★★★★");
    assert_eq!(
        eval("swap_around_articles('The Expanse', '')"),
        "Expanse; The"
    );
    assert_eq!(
        eval("swap_around_articles('The Zebra; A Bear', ';')"),
        "Bear; A;Zebra; The"
    );
    assert_eq!(
        eval("re_group('abc', '(a)(b)', '[[$:uppercase()]]', '$')"),
        "Abc"
    );
    assert_eq!(eval("list_re('a, b', ',', 'a', 'x, y, x')"), "x, y");
    assert_eq!(eval("list_re('Foo, foo', ',', 'foo', 'bar')"), "bar");
    assert_eq!(eval("list_re('Foo, bar', ',', 'foo', 'baz')"), "baz");
    assert_eq!(eval("list_re('Foo, foo', ',', 'foo', '')"), "Foo");
    assert_eq!(
        eval("list_re_group('Foo, foo', ',', '.', '(.*)', 'program: $')"),
        "Foo"
    );
    assert_eq!(eval("list_sort('a,b,c', 'desc', ',')"), "c, b, a");
    assert_eq!(
        eval("titlecase('a guide to iPhone and NASA for a PhD: the story (en) roe v. wade')"),
        "A Guide to iPhone and NASA for a PhD: The Story (En) Roe v. Wade"
    );
    assert_eq!(eval("raw_field('#editors')"), "Alice & Bob");

    // 19 new non-GUI GPM functions:
    assert_eq!(
        eval("str_in_list('Sci-Fi, Classic', ',', 'classic', 'YES', 'NO')"),
        "YES"
    );
    assert_eq!(eval("str_in_list('Sci-Fi', ',', 'sci', 'YES', 'NO')"), "NO");
    assert_eq!(
        eval("list_join(' | ', 'a, b', ',', 'b; c', ';')"),
        "a | b | c"
    );
    assert_eq!(eval("list_count_matching('a1, b2, a3', '^a', ',')"), "2");
    assert_eq!(eval("count_matching('a1, b2, a3', '^a', ',')"), "2");
    assert_eq!(
        eval("strcat_max(8, 'Hi', ', ', 'Ada', ', ', 'Lovelace')"),
        "Hi, Ada"
    );
    assert_eq!(eval("strcmpcase('a', 'A', 'lt', 'eq', 'gt')"), "gt");
    assert_eq!(eval("strcmpcase('A', 'a', 'lt', 'eq', 'gt')"), "lt");
    assert_eq!(eval("strcmpcase('a', 'B', 'lt', 'eq', 'gt')"), "lt");
    assert_eq!(eval("strcmpcase('Ab', 'aB', 'lt', 'eq', 'gt')"), "lt");
    assert_eq!(
        eval("format_duration('176420', '[w][d][h][M][s]')"),
        "2d 1h 0m 20s"
    );
    assert_eq!(
        eval("format_duration('176420', '[w][d][h][M][s]', 'h')"),
        "49h 0m 20s"
    );
    assert_eq!(
        eval("format_duration('90', '[h: hours | hour ][m: min ][s: sec]')"),
        "1 min 30 sec"
    );
    assert_eq!(
        eval("format_duration('3661', '[h: hours | hour ][m: mins | min ][s: secs | sec]')"),
        "1 hour 1 min 1 sec"
    );
    assert_eq!(eval("has_extra_files()"), "2");
    assert_eq!(eval("has_extra_files('\\.md$')"), "1");
    assert_eq!(eval("extra_file_names(', ')"), "maps/arrakis.txt, notes.md");
    assert_eq!(eval("formats_sizes()"), "TXT:20");
    assert!(!eval("current_library_name()").is_empty());
    assert!(eval("current_library_path()").contains(&eval("current_library_name()")));
    assert_eq!(
        eval(&format!("reading_progress({id}, '', 'percent_number')")),
        "55"
    );
    assert_eq!(
        eval(&format!("reading_progress({id}, '', 'percent')")),
        "55%"
    );
    assert_eq!(
        eval("encode_for_url('hello world/a&b', '1')"),
        "hello%20world%2Fa%26b"
    );
    assert_eq!(eval("encode_for_url('hello world', '0')"), "hello+world");
    assert!(
        ctx.render("program: encode_for_url('hello world')")
            .is_err()
    );
    assert!(
        ctx.render("program: encode_for_url('hello world', '2')")
            .is_err()
    );
    assert_eq!(
        eval("query_string('q', 'sci fi', '0', 'page', '2', '1')"),
        "q=sci+fi&page=2"
    );
    assert_eq!(
        eval("make_url('https://example.com/search', 'q', 'dune')"),
        "https://example.com/search?q=dune"
    );
    assert_eq!(eval("has_note('authors', 'Frank Herbert')"), "1");
    assert_eq!(eval("has_note('authors', 'Unknown')"), "");
    assert_eq!(
        eval("get_note('authors', 'Frank Herbert', '0')"),
        "<div><p>Author bio</p></div>"
    );
    assert_eq!(
        eval("get_note('authors', 'Frank Herbert', '1')"),
        "Author bio"
    );
}

#[test]
fn calibre_921_gpm_builtins_behaviors_and_algorithm4_page_counts() {
    let (dir, lib) = new_library();

    // 1. Algorithm 4 page counting: 4,400-byte TXT -> 2 pages, 3-image CBZ -> 3 pages, algorithm=4.
    let txt4400 = dir.path().join("long.txt");
    fs::write(&txt4400, "a".repeat(4400)).unwrap();
    let id_txt = add(
        &lib,
        &txt4400,
        &Import {
            title: "LongText".into(),
            authors: vec!["Ada".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let small_txt = dir.path().join("eleven.txt");
    fs::write(&small_txt, "hello world").unwrap(); // 11 bytes
    let cover_bytes = {
        let img = image::RgbaImage::from_pixel(16, 24, image::Rgba([20, 90, 180, 255]));
        let mut buf = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .to_rgb8()
            .write_to(&mut buf, image::ImageFormat::Jpeg)
            .unwrap();
        buf.into_inner()
    };
    let id_cover = add(
        &lib,
        &small_txt,
        &Import {
            title: "HasCover".into(),
            authors: vec!["Ada".into()],
            cover: Some(cover_bytes),
            ..Default::default()
        },
    )
    .unwrap();
    let id_empty = add_checked(
        &lib,
        None,
        &Import {
            title: "EmptyBook".into(),
            authors: vec!["Bob".into()],
            ..Default::default()
        },
        true,
    )
    .unwrap()
    .unwrap();

    // Create a minimal 3-image CBZ (uncompressed ZIP store entries) to test native CBZ page count.
    let cbz_path = dir.path().join("comic.cbz");
    {
        let mut buf = Vec::new();
        let files: &[(&str, &[u8])] = &[
            ("001.jpg", b"\xff\xd8\xff\xd9"),
            ("002.png", b"\x89PNG\r\n\x1a\n"),
            ("003.jpg", b"\xff\xd8\xff\xd9"),
            ("ComicInfo.xml", b"<ComicInfo/>"),
        ];
        let mut central = Vec::new();
        for (name, data) in files {
            let offset = buf.len() as u32;
            let name_b = name.as_bytes();
            buf.extend_from_slice(&0x04034b50u32.to_le_bytes());
            buf.extend_from_slice(&20u16.to_le_bytes());
            buf.extend_from_slice(&0u16.to_le_bytes());
            buf.extend_from_slice(&0u16.to_le_bytes());
            buf.extend_from_slice(&0u16.to_le_bytes());
            buf.extend_from_slice(&0u16.to_le_bytes());
            buf.extend_from_slice(&0u32.to_le_bytes());
            buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
            buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
            buf.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
            buf.extend_from_slice(&0u16.to_le_bytes());
            buf.extend_from_slice(name_b);
            buf.extend_from_slice(data);

            central.extend_from_slice(&0x02014b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name_b);
        }
        let cd_offset = buf.len() as u32;
        let cd_size = central.len() as u32;
        buf.extend_from_slice(&central);
        buf.extend_from_slice(&0x06054b50u32.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&(files.len() as u16).to_le_bytes());
        buf.extend_from_slice(&(files.len() as u16).to_le_bytes());
        buf.extend_from_slice(&cd_size.to_le_bytes());
        buf.extend_from_slice(&cd_offset.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        fs::write(&cbz_path, &buf).unwrap();
    }
    let id_cbz = add(
        &lib,
        &cbz_path,
        &Import {
            title: "Comic".into(),
            authors: vec!["Artist".into()],
            ..Default::default()
        },
    )
    .unwrap();

    // Also convert `id_txt` to PDF and verify native PDF page count with algorithm = 4.
    let pdf_path = dir.path().join("converted.pdf");
    bindery_catalogue::conversion::convert(&lib, id_txt, &txt4400, &pdf_path).unwrap();
    let expected_pdf_pages = bindery_formats::pdf_or_cbz_page_count(&pdf_path).unwrap() as i64;
    assert!(expected_pdf_pages >= 1);
    let id_pdf = add(
        &lib,
        &pdf_path,
        &Import {
            title: "PdfBook".into(),
            authors: vec!["Author".into()],
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(
        bindery_catalogue::scan_pages(&lib, &[id_txt, id_cbz, id_pdf]).unwrap(),
        3
    );
    assert_eq!(metadata(&lib, id_txt).unwrap()["pages"], 2);
    assert_eq!(metadata(&lib, id_cbz).unwrap()["pages"], 3);
    assert_eq!(metadata(&lib, id_pdf).unwrap()["pages"], expected_pdf_pages);
    {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        for bid in [id_txt, id_cbz, id_pdf] {
            let algo: i64 = db
                .query_row(
                    "SELECT algorithm FROM books_pages_link WHERE book = ?1",
                    [bid],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(algo, 4);
        }
    }

    // Add extra file on id_cover for extra_file_size & extra_file_modtime tests.
    data_files::BookData::open(&lib, id_cover)
        .unwrap()
        .add("extra.txt", std::io::Cursor::new(b"1234567890"), false)
        .unwrap();

    // Seed stored template to verify lazy `arguments()` default evaluation.
    {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        db.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES ('user_template_functions', ?)",
            [serde_json::json!([[
                "lazy_arg_fn",
                "",
                1,
                "program: arguments(a=divide(1, 0)); a"
            ]])
            .to_string()],
        )
        .unwrap();
    }

    let meta = metadata(&lib, id_cover).unwrap();
    let stored = template::Stored::for_library(&lib).unwrap();
    let lookup = |k: &str| Ok(meta[k].as_str().unwrap_or_default().to_owned());
    let ctx = template::Context {
        metadata: &meta,
        stored: Some(&stored),
        field: &lookup,
    };
    let eval = |prog: &str| ctx.render(&format!("program: {prog}")).unwrap();

    // #7 re_group explicit empty template drops capture group vs omitted keeps gv.
    assert_eq!(eval("re_group('abc', '(a)(b)(c)', '', 'X')"), "Xc");
    assert_eq!(eval("re_group('Foo', '(.*)', '')"), "");
    assert_eq!(eval("re_group('abc', '(a)(b)(c)', 'X')"), "Xbc");

    // #15 subitems 4-arg custom separator & empty separator rejection.
    assert_eq!(eval("subitems('A/B/C, D/E', 0, 2, '/')"), "A/B, D/E");
    assert_eq!(eval("subitems('A > B > C', 1, 0, ' > ')"), "B > C");
    assert_eq!(eval("subitems('A//B/C', 0, 2, '/')"), "A//B/C");
    assert!(ctx.render("program: subitems('A.B.C', 0, 1, '')").is_err());

    // #26 7 new Calibre 9.21 GPM builtins.
    assert_eq!(eval(r#"search_escape('a"b\c')"#), r#"a\"b\\c"#);
    assert_eq!(eval("range(1.5, 4.9)"), "1, 2, 3");
    assert_eq!(eval("range(5)"), "0, 1, 2, 3, 4");
    assert_eq!(eval("range(5, 1, -2)"), "5, 3");
    assert!(ctx.render("program: range(0, 5, 1, 3)").is_err());
    assert!(ctx.render("program: range(1, 5, 0)").is_err());
    assert_eq!(eval("extra_file_size('extra.txt')"), "10");
    assert_eq!(eval("extra_file_size('nope.txt')"), "-1");
    assert_eq!(eval("extra_file_modtime('nope.txt', '')"), "-1");
    assert_eq!(eval("extra_file_modtime('nope.txt', 'yyyy')"), "-1");
    assert!(
        eval("extra_file_modtime('extra.txt', '')")
            .parse::<f64>()
            .is_ok_and(|t| t > 1_000_000_000.0)
    );
    assert_eq!(eval("extra_file_modtime('extra.txt', 'yyyy')").len(), 4);
    assert_eq!(
        eval("make_url_extended('file', '', '/tmp/a.txt', 'k', 'v')"),
        "file:///tmp/a.txt?k=v"
    );
    assert_eq!(
        eval("make_url_extended('https', 'example.com', 'a/b', 'q', 'hello world')"),
        "https://example.com/a/b?q=hello+world"
    );
    assert_eq!(
        eval("make_url_extended('https', 'example.com', '/p', 'raw=1')"),
        "https://example.com/p?raw=1"
    );
    assert!(
        ctx.render("program: make_url_extended('file', 'localhost', '/tmp/a.txt')")
            .is_err()
    );
    assert_eq!(eval("width_from_pages('1500.0')"), "1.0");
    assert_eq!(eval("width_from_pages('0')"), "0.0");
    assert_eq!(eval("width_from_pages('1500.5')"), "0.3");
    assert_eq!(eval("width_from_pages('-10')"), "0.3");
    assert!(
        (eval("width_from_pages('100')").parse::<f64>().unwrap() - 0.1139284024446387).abs()
            < 1e-12
    );
    assert_eq!(eval("print('hello', 'world')"), "hello");
    assert_eq!(eval("print()"), "");

    // #27 all 6 GPM behavioral fixes.
    // 1. format_duration
    assert_eq!(eval("format_duration('', '[h][m][s]')"), "0s");
    assert_eq!(
        eval("format_duration('3605', '[h:h ][m:m ][s:s]')"),
        "1h 0m 5s"
    );
    assert_eq!(
        eval("format_duration('-65', 'Duration: [h:h ][m:m ][s:s]')"),
        "Duration: -1m 5s"
    );
    assert_eq!(
        eval("format_duration('-3605', 'Duration: [h:h ][m:m ][s:s]')"),
        "Duration: -1h 0m 5s"
    );
    assert_eq!(
        eval("format_duration('3600', '[h: hours | hour ]') & 'remaining'"),
        "1 hour remaining"
    );
    assert_eq!(eval("format_duration('0.5', '[s]')"), "0s");
    assert_eq!(eval("format_duration('1.5', '[s]')"), "2s");
    assert_eq!(eval("format_duration('2.5', '[s]')"), "2s");
    assert_eq!(eval("format_duration('-0.5', '[s]')"), "0s");
    assert_eq!(eval("format_duration('-1.5', '[s]')"), "-2s");
    assert!(ctx.render("program: format_duration('60', '[x]')").is_err());
    assert!(
        ctx.render("program: format_duration('60', '[h:a|b|c|d]')")
            .is_err()
    );
    // 2. lazy arguments / globals defaults
    assert_eq!(
        eval("set_globals(x='ok'); globals(x=divide(1, 0)); x"),
        "ok"
    );
    assert_eq!(eval("lazy_arg_fn('passed')"), "passed");
    assert!(ctx.render("program: lazy_arg_fn()").is_err());
    // 3. format_number
    assert_eq!(eval("format_number('1234567', '{:,}')"), "1,234,567");
    assert_eq!(eval("format_number('1234.5', '{:g}')"), "1234.5");
    assert_eq!(eval("format_number('1234.5', '{:.2e}')"), "1.23e+03");
    assert_eq!(eval("format_number('1234.5', '{:.2E}')"), "1.23E+03");
    assert_eq!(eval("format_number('0.00012345', '{:.3g}')"), "0.000123");
    assert_eq!(eval("format_number('1234567', '{:.3g}')"), "1.23e+06");
    // 4. book_values('cover' | 'size', ...)
    assert_eq!(
        eval(&format!(
            "book_values('cover', 'id:={id_cover} or id:={id_empty}', ',', 0)"
        )),
        "0,1"
    );
    assert_eq!(
        eval(&format!(
            "book_values('size', 'id:={id_cover} or id:={id_empty}', ',', 0)"
        )),
        "0,11"
    );
    // 5. language_strings full ISO 639-3 table
    assert_eq!(
        eval("language_strings('yid, zul, nep, amh, und, xxx', '0')"),
        "Yiddish, Zulu, Nepali (macrolanguage), Amharic, Undetermined, xxx"
    );
    // 6. swap_around_comma trimmed
    assert_eq!(eval("swap_around_comma('Smith, ')"), "Smith");
    assert_eq!(eval("swap_around_comma(', John')"), "John");
    assert_eq!(eval("swap_around_comma('  Smith  ')"), "Smith");
}

#[test]
fn gpm_range_ceiling_date_arithmetic_query_string_make_url_extended_and_fractional_part() {
    let meta = serde_json::json!({"title": "Test", "authors": ["Ada"]});
    let lookup = |k: &str| Ok(meta[k].as_str().unwrap_or_default().to_owned());
    let ctx = template::Context {
        metadata: &meta,
        stored: None,
        field: &lookup,
    };
    let eval = |prog: &str| ctx.render(&format!("program: {prog}")).unwrap();

    // Bug #1: range() hard ceiling prevents OOM/capacity-overflow panic and bounds string length.
    assert!(
        ctx.render("program: range(0, 1000000000000, 1, 1000000000000)")
            .is_err()
    );
    assert!(
        ctx.render("program: for i in range(0, 1000000000000, 1, 1000000000000): break rof")
            .is_err()
    );
    assert!(
        ctx.render("program: range(1000000000000000000, 1000000000000100000, 1, 100000)")
            .is_err()
    );
    let ok_range = eval("range(0, 2000, 1, 2000)");
    assert!(ok_range.starts_with("0, 1, 2,") && ok_range.ends_with(", 1999"));

    // Bug #3: date_arithmetic concatenated tokens, 'm' = minutes, 'y' = 365 days.
    assert_eq!(
        eval("date_arithmetic('2024-01-15T12:00:00+00:00', '1s3d-1m')"),
        local_iso("2024-01-18T11:59:01+00:00")
    );
    assert_eq!(
        eval("date_arithmetic('2024-01-15T12:00:00+00:00', '1s3d-1m', '')"),
        local_iso("2024-01-18T11:59:01+00:00")
    );
    assert_eq!(
        eval("date_arithmetic('2024-01-15T12:00:00+00:00', '30m')"),
        local_iso("2024-01-15T12:30:00+00:00")
    );
    assert_eq!(
        eval("date_arithmetic('2024-01-15T12:00:00+00:00', '1y', 'yyyy-MM-dd')"),
        &local_iso("2025-01-14T12:00:00+00:00")[..10]
    );
    assert_eq!(
        eval("date_arithmetic('2024-01-15T12:00:00+00:00', '1w-2d+3h', 'iso')"),
        local_iso("2024-01-20T15:00:00+00:00")
    );
    for bad in ["1x", "1d 2h", "+1m, +5d", "1D", "sY2025"] {
        assert!(
            ctx.render(&format!(
                "program: date_arithmetic('2024-01-15T12:00:00+00:00', '{bad}')"
            ))
            .is_err(),
            "{bad}"
        );
    }

    // Bug #4: query_string takes 3-arg (name, value, how_to_encode) triads.
    assert_eq!(
        eval("query_string('q', 'hello world', '0')"),
        "q=hello+world"
    );
    assert_eq!(
        eval("query_string('q', 'hello world', '1')"),
        "q=hello%20world"
    );
    assert_eq!(
        eval("query_string('q', 'hello world', '2')"),
        "q=hello world"
    );
    assert_eq!(
        eval("query_string('encoded', 'Hendrik Bäßler', '0', 'unencoded', 'Hendrik Bäßler', '2')"),
        "encoded=Hendrik+B%C3%A4%C3%9Fler&unencoded=Hendrik Bäßler"
    );
    assert!(ctx.render("program: query_string()").is_err());
    assert!(ctx.render("program: query_string('q', 'hello')").is_err());
    assert!(
        ctx.render("program: query_string('q', 'hello', '0', 'extra')")
            .is_err()
    );
    assert!(
        ctx.render("program: query_string('q', 'hello', '3')")
            .is_err()
    );

    // Bug #5: make_url_extended preserves `://` when authority is empty.
    assert_eq!(
        eval("make_url_extended('calibre', '', 'show-book/MyLib/42', '')"),
        "calibre://show-book/MyLib/42"
    );
    assert_eq!(
        eval("make_url_extended('calibre', '', '/show-book/MyLib/42', '')"),
        "calibre://show-book/MyLib/42"
    );
    assert_eq!(
        eval("make_url_extended('calibre', '', 'search/MyLib', 'q', 'dune')"),
        "calibre://search/MyLib?q=dune"
    );
    assert_eq!(
        eval("make_url_extended('file', '', '/tmp/a.txt', 'k', 'v')"),
        "file:///tmp/a.txt?k=v"
    );
    assert_eq!(
        eval("make_url_extended('https', 'example.com', '', '')"),
        "https://example.com/"
    );

    // Calibre uses the signed fractional part of the binary float.
    assert_eq!(eval("fractional_part('3.14')"), "0.14000000000000012");
    assert_eq!(eval("fractional_part('-2')"), "-0.0");
    assert_eq!(eval("fractional_part('3')"), "0.0");
    assert_eq!(eval("fractional_part('0.00001')"), "1e-05");
    assert_eq!(eval("fractional_part('0.000015')"), "1.5e-05");
    assert_eq!(eval("fractional_part('-0.000015')"), "-1.5e-05");
    assert_eq!(eval("fractional_part('1.5e20')"), "0.0");
}

#[test]
fn library_annotation_count_composites_and_template_search_include_empty_searchable_text() {
    if run_with_isolated_config(
        "library_annotation_count_composites_and_template_search_include_empty_searchable_text",
        "BINDERY_ANNOT_COUNT_COMP_CHILD",
    ) {
        return;
    }
    let (dir, lib) = new_library();
    custom::create(
        &lib,
        "ac_field",
        "Annot Count Field",
        "composite",
        false,
        serde_json::json!({"composite_template": "{annotation_count}"}),
    )
    .unwrap();
    custom::create(
        &lib,
        "ac_fn",
        "Annot Count Fn",
        "composite",
        false,
        serde_json::json!({"composite_template": "program: annotation_count()"}),
    )
    .unwrap();
    let src = dir.path().join("book.txt");
    fs::write(&src, b"body").unwrap();
    let id = add(
        &lib,
        &src,
        &Import {
            title: "Annotated Book".into(),
            authors: vec!["Author".into()],
            ..Default::default()
        },
    )
    .unwrap();
    {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        db.execute_batch(&format!(
            "INSERT INTO annotations(book, format, user_type, user, timestamp, annot_id, annot_type, annot_data, searchable_text) VALUES
                ({id}, 'EPUB', 'local', 'viewer', 1.0, 'a1', 'highlight', '{{\"type\":\"highlight\"}}', ''),
                ({id}, 'EPUB', 'local', 'viewer', 2.0, 'a2', 'bookmark', '{{\"type\":\"bookmark\"}}', ''),
                ({id}, 'EPUB', 'local', 'viewer', 3.0, 'a3', 'highlight', '{{\"type\":\"highlight\"}}', ''),
                ({id}, 'EPUB', 'local', 'viewer', 4.0, 'a4', 'highlight', '{{\"type\":\"highlight\",\"removed\":true}}', 'removed');"
        ))
        .unwrap();
    }
    assert_eq!(metadata(&lib, id).unwrap()["annotation_count"], 3);
    let opened = Library::open(&lib).unwrap();
    let book = opened.books.iter().find(|b| b.id == id).unwrap();
    assert_eq!(book.extra.get("#ac_field"), Some(&vec!["3".to_owned()]));
    assert_eq!(book.extra.get("#ac_fn"), Some(&vec!["3".to_owned()]));
    assert!(
        opened
            .search("template:\"{annotation_count}#@#:n:>0\"")
            .matches(book)
    );
    assert!(
        opened
            .search("template:\"program: annotation_count()#@#:n:=3\"")
            .matches(book)
    );
}

#[test]
fn composite_db_builtins_see_uncommitted_write_transactions_in_metadata_opf() {
    if run_with_isolated_config(
        "composite_db_builtins_see_uncommitted_write_transactions_in_metadata_opf",
        "BINDERY_OPF_UNCOMMITTED_DB_CHILD",
    ) {
        return;
    }
    let (dir, lib) = new_library();
    custom::create(
        &lib,
        "fsizes",
        "Format Sizes",
        "composite",
        false,
        serde_json::json!({"composite_template": "program: formats_sizes()"}),
    )
    .unwrap();
    custom::create(
        &lib,
        "rprog",
        "Reading Progress",
        "composite",
        false,
        serde_json::json!({"composite_template": "program: reading_progress($id, '', 'percent_number')"}),
    )
    .unwrap();
    custom::create(
        &lib,
        "anote",
        "Author Note",
        "composite",
        false,
        serde_json::json!({"composite_template": "program: has_note('authors', '')"}),
    )
    .unwrap();
    custom::create(
        &lib,
        "anotetext",
        "Author Note Text",
        "composite",
        false,
        serde_json::json!({"composite_template": "program: get_note('authors', 'Ada Lovelace', '1')"}),
    )
    .unwrap();

    let txt = dir.path().join("sample.txt");
    fs::write(&txt, b"0123456789abcdef\n").unwrap(); // 17 bytes
    let id = add(
        &lib,
        &txt,
        &Import {
            title: "Analytical Engine".into(),
            authors: vec!["Charles Babbage".into()],
            ..Default::default()
        },
    )
    .unwrap();

    let read_opf_custom = |book_id: i64, key: &str| -> String {
        let meta = metadata(&lib, book_id).unwrap();
        let rel = meta["path"].as_str().unwrap();
        let opf = fs::read_to_string(lib.join(rel).join("metadata.opf")).unwrap();
        let doc = roxmltree::Document::parse(&opf).unwrap();
        let name = format!("calibre:user_metadata:{key}");
        let content = doc
            .descendants()
            .find(|n| n.tag_name().name() == "meta" && n.attribute("name") == Some(name.as_str()))
            .and_then(|n| n.attribute("content"))
            .unwrap();
        let val: serde_json::Value = serde_json::from_str(content).unwrap();
        val["#value#"].as_str().unwrap_or_default().to_owned()
    };

    assert_eq!(read_opf_custom(id, "#fsizes"), "TXT:17");

    let md = dir.path().join("notes.md");
    fs::write(&md, b"hello").unwrap(); // 5 bytes
    attach_format(&lib, id, &md, false).unwrap();
    assert_eq!(read_opf_custom(id, "#fsizes"), "TXT:17,MD:5");

    // Seed last_read_positions and a category note for "Ada Lovelace" (not yet linked to this book).
    let ada_id: i64 = {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        db.execute(
            "INSERT INTO last_read_positions(book, format, user, device, cfi, epoch, pos_frac) VALUES (?1, 'TXT', 'local', 'local', 'epubcfi(/2)', 100.0, 0.42)",
            [id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO authors(name, sort) VALUES ('Ada Lovelace', 'Lovelace, Ada')",
            [],
        )
        .unwrap();
        db.last_insert_rowid()
    };
    let notes_dir = lib.join(".calnotes");
    fs::create_dir_all(&notes_dir).unwrap();
    {
        let notes_db = rusqlite::Connection::open(notes_dir.join("notes.db")).unwrap();
        notes_db
            .execute_batch(
                "CREATE TABLE notes(id INTEGER PRIMARY KEY, colname TEXT, item INTEGER, doc TEXT, searchable_text TEXT);",
            )
            .unwrap();
        notes_db
            .execute(
                "INSERT INTO notes(colname, item, doc, searchable_text) VALUES ('authors', ?1, '<p>Pioneer</p>', 'Pioneer')",
                [ada_id],
            )
            .unwrap();
    }

    // Link Ada Lovelace in an edit transaction: opf::save must see uncommitted author link,
    // reading progress, and category note without opening a stale second connection.
    edit(
        &lib,
        id,
        &BTreeMap::from([("authors".into(), "Ada Lovelace".into())]),
        None,
    )
    .unwrap();
    assert_eq!(read_opf_custom(id, "#rprog"), "42");
    assert_eq!(read_opf_custom(id, "#anote"), "Ada Lovelace");
    assert_eq!(read_opf_custom(id, "#anotetext"), "Pioneer");
}

#[test]
fn notify_calibre_fts_runs_on_merge_copy_and_restore_book() {
    if run_with_isolated_config(
        "notify_calibre_fts_runs_on_merge_copy_and_restore_book",
        "BINDERY_FTS_MERGE_COPY_RESTORE_CHILD",
    ) {
        return;
    }
    let init_fts = |root: &Path| {
        let fts = rusqlite::Connection::open(root.join("full-text-search.db")).unwrap();
        fts.execute_batch(
            "CREATE TABLE books_text(id INTEGER PRIMARY KEY, book INTEGER NOT NULL, format TEXT NOT NULL COLLATE NOCASE, format_hash TEXT, searchable_text TEXT);
             CREATE TABLE dirtied_formats(book INTEGER NOT NULL, format TEXT NOT NULL, UNIQUE(book, format));",
        )
        .unwrap();
    };
    let read_dirtied = |root: &Path| -> Vec<(i64, String)> {
        let fts = rusqlite::Connection::open(root.join("full-text-search.db")).unwrap();
        let mut stmt = fts
            .prepare("SELECT book, format FROM dirtied_formats ORDER BY book, format")
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    let clear_dirtied = |root: &Path| {
        let fts = rusqlite::Connection::open(root.join("full-text-search.db")).unwrap();
        fts.execute("DELETE FROM dirtied_formats", []).unwrap();
    };

    let (dir, src_lib) = new_library();
    let dst_lib = dir.path().join("dst_lib");
    create(&dst_lib).unwrap();
    init_fts(&src_lib);
    init_fts(&dst_lib);

    let f_txt = dir.path().join("a.txt");
    let f_md = dir.path().join("b.md");
    fs::write(&f_txt, b"first text").unwrap();
    fs::write(&f_md, b"second markdown").unwrap();

    let id1 = add(
        &src_lib,
        &f_txt,
        &Import {
            title: "Target".into(),
            authors: vec!["Author".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let id2 = add(
        &src_lib,
        &f_md,
        &Import {
            title: "Source".into(),
            authors: vec!["Author".into()],
            ..Default::default()
        },
    )
    .unwrap();

    // 1. merge_books_with_mode enqueues newly attached formats on target.
    clear_dirtied(&src_lib);
    let merged = bindery_catalogue::bulk::merge_books_with_mode(
        &src_lib,
        id1,
        &[id2],
        bindery_catalogue::bulk::MergeMode::DeleteOthers,
    )
    .unwrap();
    assert_eq!(merged.added_formats, 1);
    assert_eq!(read_dirtied(&src_lib), vec![(id1, "MD".into())]);

    // 2. copy_to_library enqueues all copied formats in destination library.
    clear_dirtied(&dst_lib);
    let copied =
        bindery_catalogue::bulk::copy_to_library(&src_lib, &dst_lib, &[id1], false).unwrap();
    assert_eq!(copied.copied_books, 1);
    assert!(copied.errors.is_empty(), "{:?}", copied.errors);
    let dst_opened = Library::open(&dst_lib).unwrap();
    let dst_id = dst_opened.books[0].id;
    assert_eq!(
        read_dirtied(&dst_lib),
        vec![(dst_id, "MD".into()), (dst_id, "TXT".into())]
    );

    // 3a. restore_book (snapshot path) enqueues all restored formats.
    remove(&src_lib, id1).unwrap();
    clear_dirtied(&src_lib);
    restore_book(&src_lib, id1).unwrap();
    assert_eq!(
        read_dirtied(&src_lib),
        vec![(id1, "MD".into()), (id1, "TXT".into())]
    );

    // 3b. restore_book (fallback restore_trash_entry path without rune_trash) enqueues formats.
    remove(&src_lib, id1).unwrap();
    {
        let db = rusqlite::Connection::open(src_lib.join("metadata.db")).unwrap();
        db.execute("DELETE FROM rune_trash WHERE id = ?1", [id1])
            .unwrap();
    }
    clear_dirtied(&src_lib);
    restore_book(&src_lib, id1).unwrap();
    assert_eq!(
        read_dirtied(&src_lib),
        vec![(id1, "MD".into()), (id1, "TXT".into())]
    );
}

#[test]
fn virtual_parent_user_categories_work_with_default_and_custom_separators() {
    if run_with_isolated_config(
        "virtual_parent_user_categories_work_with_default_and_custom_separators",
        "BINDERY_VIRTUAL_USER_CATS_CHILD",
    ) {
        return;
    }
    let (dir, lib) = new_library();
    let src = dir.path().join("book.txt");
    fs::write(&src, b"body").unwrap();
    let id_scifi = add(
        &lib,
        &src,
        &Import {
            title: "Dune".into(),
            authors: vec!["Frank Herbert".into()],
            fields: BTreeMap::from([("tags".into(), "SciFi".into())]),
            ..Default::default()
        },
    )
    .unwrap();
    let id_other = add(
        &lib,
        &src,
        &Import {
            title: "History".into(),
            authors: vec!["Herodotus".into()],
            fields: BTreeMap::from([("tags".into(), "History".into())]),
            ..Default::default()
        },
    )
    .unwrap();

    // Default "." separator: virtual parent "Fiction" with only "Fiction.SciFi".
    {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        db.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES ('categories_using_hierarchy', '[\"user_categories\"]')",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES ('user_categories', '{\"Fiction.SciFi\": [[\"SciFi\", \"tags\", 0]]}')",
            [],
        )
        .unwrap();
    }
    let opened = Library::open(&lib).unwrap();
    assert_eq!(matching_ids(&opened, "@Fiction:.true"), vec![id_scifi]);
    assert_eq!(matching_ids(&opened, "\"@Fiction\":.true"), vec![id_scifi]);
    assert_eq!(matching_ids(&opened, "@Fiction:.false"), vec![id_other]);
    assert_eq!(matching_ids(&opened, "\"@Fiction\":.false"), vec![id_other]);
    assert!(matching_ids(&opened, "@Fiction:true").is_empty());

    // Custom "/" separator: virtual parent "Books" with only "Books/SciFi".
    {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        db.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES ('categories_hierarchy_separators', '{\"user_categories\": \"/\"}')",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES ('user_categories', '{\"Books/SciFi\": [[\"SciFi\", \"tags\", 0]]}')",
            [],
        )
        .unwrap();
    }
    let opened_custom = Library::open(&lib).unwrap();
    assert_eq!(matching_ids(&opened_custom, "@Books:.true"), vec![id_scifi]);
    assert_eq!(
        matching_ids(&opened_custom, "\"@Books\":.true"),
        vec![id_scifi]
    );
    assert_eq!(
        matching_ids(&opened_custom, "@Books:.false"),
        vec![id_other]
    );
    assert_eq!(
        matching_ids(&opened_custom, "\"@Books\":.false"),
        vec![id_other]
    );
}

#[test]
fn annotation_backup_keeps_distinct_users_with_the_same_highlight_id() {
    use bindery_catalogue::annotations as a;
    let (dir, lib) = new_library();
    let id = add_txt(
        &lib,
        dir.path(),
        "a.txt",
        "Text",
        import("River", &["An Author"], &[]),
    );
    let entries = [("local", "viewer"), ("web", "alex"),("web",""),("web","viewer"),("web"," alex ")].map(|(kind, user)| json!({
        "user_type":kind, "user":user, "format":"TXT", "book_id":id,
        "annotation":{"type":"highlight", "uuid":"shared", "highlighted_text":"Text", "notes":user}
    }));
    a::import_calibre_json_scoped(&lib, None, "TXT", &json!(entries).to_string()).unwrap();
    let items = a::list(&lib, None, None, None).unwrap();
    assert_eq!(items.len(), entries.len());
    let backup = a::export_calibre_json_for_items(&items).unwrap();
    let (_other, dest) = new_library();
    let dest_id = add_txt(
        &dest,
        dir.path(),
        "b.txt",
        "Text",
        import("River", &["An Author"], &[]),
    );
    a::import_calibre_json_scoped(&dest, Some(dest_id), "TXT", &backup).unwrap();
    let restored = a::list(&dest, Some(dest_id), None, None).unwrap();
    let mut users: Vec<_> = restored
        .iter()
        .map(|note| {
            assert_eq!(note.raw_data["notes"], note.user);
            (note.user_type.as_str(), note.user.as_str())
        })
        .collect();
    users.sort_unstable();
    assert_eq!(
        users,
        [
            ("local", "viewer"),
            ("web", ""),
            ("web", " alex "),
            ("web", "alex"),
            ("web", "viewer")
        ]
    );
}

#[test]
fn annotation_import_skips_unknown_kindle_titles_and_routes_same_title_by_author() {
    use bindery_catalogue::annotations as a;
    let (dir, lib) = new_library();
    let one = add_txt(
        &lib,
        dir.path(),
        "a.txt",
        "River",
        import("River", &["Anna Blue"], &[]),
    );
    let two = add_txt(
        &lib,
        dir.path(),
        "b.txt",
        "River",
        import("River", &["Bob Green"], &[]),
    );
    let accented = add_txt(
        &lib,
        dir.path(),
        "c.txt",
        "Café",
        import("Café", &["René"], &[]),
    );
    // On a reader, duplicate UUIDs can disambiguate only with enough metadata.
    let mut books = Library::open(&lib).unwrap().books;
    for book in &mut books {
        book.extra.insert("uuid".into(), vec!["SHARED".into()]);
    }
    let index = a::AnnotationBooks::new(&books);
    assert!(index.for_device(Some("shared"), "River", None).is_none());
    assert!(index.for_device(Some("unknown"), "Café", None).is_none());
    assert_eq!(
        index
            .for_device(Some("shared"), "River", Some("Green, Bob"))
            .unwrap()
            .id,
        two
    );
    let file = dir.path().join("My Clippings.txt");
    let clip = |book: &str, word: &str| {
        format!(
            "{book}\n- Your Highlight on Location 12 | Added on Monday, January 1, 2024\n\n{word}\n==========\n"
        )
    };
    fs::write(&file, clip("Cafe\u{301} (Rene\u{301})", "Accented")).unwrap();
    assert_eq!(
        a::import_from_file_scoped(&lib, None, "TXT", &file).unwrap(),
        (1, 0)
    );
    assert_eq!(a::list(&lib, Some(accented), None, None).unwrap().len(), 1);
    fs::write(&file, clip("Unknown (No Author)", "Missing")).unwrap();
    assert_eq!(
        a::import_from_file_scoped(&lib, None, "TXT", &file).unwrap(),
        (0, 1)
    );
    fs::write(
        &file,
        clip("River (Anna Blue)", "Blue") + &clip("River (Bob Green)", "Green"),
    )
    .unwrap();
    assert_eq!(
        a::import_from_file_scoped(&lib, Some(one), "TXT", &file).unwrap(),
        (2, 0)
    );
    for (id, text) in [(one, "Blue"), (two, "Green")] {
        let rows = a::list(&lib, Some(id), None, None).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].highlighted_text, text);
    }
}

#[test]
fn audit_fixes_recovery_notes_links_preferences_and_bulk_parity() {
    use bindery_catalogue::{bulk, links, notes, preferences, recovery};

    // 1. Recovery: rebuilds .calnotes/notes.db from backups, handles WAL/SHM sidecars,
    //    doesn't re-dirty metadata_dirtied, normalizes calibre:timestamp to UTC,
    //    skips non-book (N) folders, and doesn't resurrect deleted custom columns.
    let (dir, lib) = new_library();
    let src = dir.path().join("book.txt");
    fs::write(&src, "hello world").unwrap();
    custom::create(&lib, "keepcol", "Keep", "text", false, json!({})).unwrap();
    custom::create(&lib, "dropcol", "Drop", "text", false, json!({})).unwrap();
    custom::create(&lib, "myrate", "My Rate", "rating", false, json!({})).unwrap();

    let id1 = add(
        &lib,
        &src,
        &import(
            "Alpha",
            &["Author One"],
            &[
                ("tags", "TagA, TagB"),
                ("rating", "4"),
                ("#keepcol", "kept"),
                ("#dropcol", "will_delete"),
                ("#myrate", "8"),
            ],
        ),
    )
    .unwrap();
    links::set(&lib, "tags", "TagB", "https://example.org/tagb").unwrap();
    // Flush dirty OPF sidecar so calibre:link_maps is persisted on disk before simulated crash.
    edit(&lib, id1, &fields(&[("comments", "flushed")]), None).unwrap();

    // Notes & links forbid rating and #rating columns.
    assert!(notes::set(&lib, "rating", "8", "<p>no</p>", None).is_err());
    assert!(notes::set(&lib, "#myrate", "8", "<p>no</p>", None).is_err());
    assert!(links::set(&lib, "rating", "8", "https://example.org").is_err());
    assert!(links::set(&lib, "#myrate", "8", "https://example.org").is_err());

    // Notes: <head>/<title>/<style>/<script> stripped, trailing \n on image-only note,
    // resource link reconciliation on edit, and category rename doesn't corrupt searchable_text.
    notes::set(
        &lib,
        "tags",
        "TagA",
        "<head><title>Hidden</title><style>p{color:red}</style></head><script>alert(1)</script><p>Visible text</p>",
        None,
    )
    .unwrap();
    let note_a = notes::get(&lib, "tags", "TagA").unwrap().unwrap();
    assert_eq!(note_a.plain_text, "TagA\nVisible text");

    // Seed a resource and attach it to TagB, then verify editing removes stale link.
    notes::set(
        &lib,
        "tags",
        "TagB",
        "<img src=\"calres://xxh64/1122334455667788\">",
        None,
    )
    .unwrap();
    let img_note = notes::get(&lib, "tags", "TagB").unwrap().unwrap();
    assert_eq!(img_note.plain_text, "TagB\n");
    {
        let res_dir = lib.join(".calnotes/resources/11");
        fs::create_dir_all(&res_dir).unwrap();
        fs::write(res_dir.join("xxh64-1122334455667788"), b"png").unwrap();
        fs::write(
            res_dir.join("xxh64-1122334455667788.metadata"),
            br#"{"name":"pic.png"}"#,
        )
        .unwrap();
        let ndb = rusqlite::Connection::open(lib.join(".calnotes/notes.db")).unwrap();
        ndb.execute(
            "INSERT INTO resources(hash, name) VALUES ('xxh64:1122334455667788', 'pic.png')",
            [],
        )
        .unwrap();
        let note_id: i64 = ndb
            .query_row("SELECT id FROM notes WHERE colname='tags' AND item=(SELECT id FROM notes WHERE doc LIKE '%1122334455667788%' LIMIT 1)", [], |r| r.get(0))
            .unwrap_or_else(|_| {
                ndb.query_row("SELECT id FROM notes WHERE doc LIKE '%1122334455667788%'", [], |r| r.get(0)).unwrap()
            });
        ndb.execute(
            "INSERT OR IGNORE INTO notes_resources_link(note, resource) VALUES (?1, 'xxh64:1122334455667788')",
            [note_id],
        )
        .unwrap();
    }
    // Edit TagB to remove the image -> stale resource link must be reconciled out.
    notes::set(&lib, "tags", "TagB", "<p>Text only now</p>", None).unwrap();
    {
        let ndb = rusqlite::Connection::open(lib.join(".calnotes/notes.db")).unwrap();
        let link_cnt: i64 = ndb
            .query_row("SELECT COUNT(*) FROM notes_resources_link", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(link_cnt, 0);
    }
    // Re-attach the image on TagB so recovery rebuild also restores the resource link.
    notes::set(
        &lib,
        "tags",
        "TagB",
        "<img src=\"calres://xxh64/1122334455667788\">",
        None,
    )
    .unwrap();

    // Delete #dropcol AFTER id1's OPF was written (id1's OPF still has stale #dropcol).
    custom::delete(&lib, "dropcol").unwrap();
    // Create a non-book folder ending in ` (99)` without metadata.opf.
    fs::create_dir_all(lib.join("Author One/Misc Folder (99)")).unwrap();
    // Rewrite id1's calibre:timestamp to a non-UTC offset so recovery normalizes it to UTC.
    let book_rel = metadata(&lib, id1).unwrap()["path"]
        .as_str()
        .unwrap()
        .to_owned();
    let opf_path = lib.join(&book_rel).join("metadata.opf");
    let opf_xml = fs::read_to_string(&opf_path).unwrap();
    let patched_opf = regex::Regex::new(r#"name="calibre:timestamp" content="[^"]*""#)
        .unwrap()
        .replace(
            &opf_xml,
            r#"name="calibre:timestamp" content="2024-03-10T10:30:00-05:00""#,
        )
        .into_owned();
    fs::write(&opf_path, patched_opf).unwrap();
    // Simulate a crashed library with stale WAL/SHM sidecars AND deleted notes.db.
    fs::write(lib.join("metadata.db-wal"), b"stale wal").unwrap();
    fs::write(lib.join("metadata.db-shm"), b"stale shm").unwrap();
    fs::remove_file(lib.join(".calnotes/notes.db")).unwrap();

    let rec = recovery::restore(&lib).unwrap();
    assert_eq!(rec.books, 1);
    assert!(rec.problems.is_empty(), "{:?}", rec.problems);
    assert!(!lib.join("metadata.db-wal").exists());
    assert!(!lib.join("metadata.db-shm").exists());
    // Restored books are NOT re-dirtied by links::fill_missing.
    {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        let dirtied: i64 = db
            .query_row("SELECT COUNT(*) FROM metadata_dirtied", [], |r| r.get(0))
            .unwrap();
        assert_eq!(dirtied, 0);
        let drop_exists: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM custom_columns WHERE label='dropcol'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(drop_exists, 0);
    }
    let meta1 = metadata(&lib, id1).unwrap();
    assert_eq!(meta1["timestamp"], "2024-03-10 15:30:00+00:00");
    assert_eq!(
        links::get(&lib, "tags", "TagB").unwrap().as_deref(),
        Some("https://example.org/tagb")
    );
    // Rebuilt .calnotes/notes.db re-attached both TagA and TagB notes & resources!
    let rebuilt_b = notes::get(&lib, "tags", "TagB").unwrap().unwrap();
    assert!(rebuilt_b.html.contains("calres://xxh64/1122334455667788"));
    assert_eq!(rebuilt_b.plain_text, "TagB\n");
    // Renaming TagB -> TagRenamed preserves empty body without corrupting searchable_text.
    bulk::rename_category(&lib, "tags", "TagB", Some("TagRenamed")).unwrap();
    let renamed_b = notes::get(&lib, "tags", "TagRenamed").unwrap().unwrap();
    assert_eq!(renamed_b.plain_text, "TagRenamed\n");

    // 2. Preferences: edit_gui migrates gui.py.json (and gui.py) before mutating gui.json.
    let cfg_a = dir.path().join("cfg_a");
    fs::create_dir_all(&cfg_a).unwrap();
    fs::write(cfg_a.join("gui.py.json"), r#"{"legacy_key": "keep"}"#).unwrap();
    preferences::edit_gui(&cfg_a, |m| {
        m.insert("new_key".into(), json!(true));
        Ok(())
    })
    .unwrap();
    let migrated_gui: Value =
        serde_json::from_slice(&fs::read(cfg_a.join("gui.json")).unwrap()).unwrap();
    assert_eq!(migrated_gui["legacy_key"], "keep");
    assert_eq!(migrated_gui["new_key"], true);

    let cfg_b = dir.path().join("cfg_b");
    fs::create_dir_all(&cfg_b).unwrap();
    fs::write(cfg_b.join("gui.py"), "old_setting = 'from_py'\n").unwrap();
    preferences::edit_gui(&cfg_b, |m| {
        m.insert("added".into(), json!(1));
        Ok(())
    })
    .unwrap();
    let migrated_py: Value =
        serde_json::from_slice(&fs::read(cfg_b.join("gui.json")).unwrap()).unwrap();
    assert_eq!(migrated_py["old_setting"], "from_py");
    assert_eq!(migrated_py["added"], 1);

    // 3. Bulk S&R + Category Transform + calibre_titlecase parity.
    // 3a. Literal $5 / $100 / $USD preserved in regex replacements with \1 backrefs.
    let id_sr = add(
        &lib,
        &src,
        &import(
            "Price 10",
            &["Author"],
            &[("rating", "4"), ("identifiers", "isbn:9780140449136")],
        ),
    )
    .unwrap();
    bulk::apply(
        &lib,
        &[id_sr],
        &bulk::BulkEdit {
            search_replace_steps: vec![
                bulk::SearchReplaceStep {
                    field: "title".into(),
                    search: r"Price (\d+)".into(),
                    replace: r"Cost $5 / $\1 $USD".into(),
                    regex: true,
                    ..Default::default()
                },
                // split_result: false strips commas so it stays a single tag.
                bulk::SearchReplaceStep {
                    field: "title".into(),
                    destination: Some("tags".into()),
                    search: r".*".into(),
                    replace: "Alpha, Beta".into(),
                    regex: true,
                    split_result: false,
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    )
    .unwrap();
    let m_sr = metadata(&lib, id_sr).unwrap();
    assert_eq!(m_sr["title"], "Cost $5 / $10 $USD");
    assert_eq!(m_sr["tags"], json!(["Alpha Beta"]));

    // 3b. Reject dst_ident == "*" and missing dst_ident when src_ident is set.
    assert!(
        bulk::apply(
            &lib,
            &[id_sr],
            &bulk::BulkEdit {
                search_replace_steps: vec![bulk::SearchReplaceStep {
                    field: "identifiers".into(),
                    destination: Some("identifiers".into()),
                    search: "978".into(),
                    replace: "979".into(),
                    src_ident: Some("isbn".into()),
                    dst_ident: Some("*".into()),
                    ..Default::default()
                }],
                ..Default::default()
            }
        )
        .is_err()
    );
    assert!(
        bulk::apply(
            &lib,
            &[id_sr],
            &bulk::BulkEdit {
                search_replace_steps: vec![bulk::SearchReplaceStep {
                    field: "identifiers".into(),
                    destination: Some("identifiers".into()),
                    search: "978".into(),
                    replace: "979".into(),
                    src_ident: Some("isbn".into()),
                    dst_ident: None,
                    ..Default::default()
                }],
                ..Default::default()
            }
        )
        .is_err()
    );

    // 3c. Bulk S&R clearing rating -> "" (unrated) and title -> "" ("Unknown"),
    //     and character-match replace_func with empty or non-matching search.
    bulk::apply(
        &lib,
        &[id_sr],
        &bulk::BulkEdit {
            search_replace_steps: vec![
                bulk::SearchReplaceStep {
                    field: "rating".into(),
                    search: r".*".into(),
                    replace: String::new(),
                    regex: true,
                    ..Default::default()
                },
                bulk::SearchReplaceStep {
                    field: "title".into(),
                    search: r".*".into(),
                    replace: String::new(),
                    regex: true,
                    ..Default::default()
                },
                bulk::SearchReplaceStep {
                    field: "title".into(),
                    search: String::new(),
                    replace: String::new(),
                    regex: false,
                    replace_func: Some(bulk::TitleCase::Upper),
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    )
    .unwrap();
    let m_cleared = metadata(&lib, id_sr).unwrap();
    assert_eq!(m_cleared["rating"], 0.0);
    assert_eq!(m_cleared["title"], "UNKNOWN");

    // 3d. Category transform: full-string Matches, NotMatches + Replace, and rule re-entry.
    let transformed = bulk::apply_transform_rules(
        &["scifi-fantasy".into(), "scifi".into(), "a/b".into()],
        &[
            bulk::TransformRule {
                action: bulk::TransformAction::Upper,
                match_type: bulk::TransformMatch::OneOf,
                query: "b".into(),
                replace: String::new(),
            },
            bulk::TransformRule {
                action: bulk::TransformAction::Split,
                match_type: bulk::TransformMatch::Has,
                query: "/".into(),
                replace: "/".into(),
            },
            bulk::TransformRule {
                action: bulk::TransformAction::Replace,
                match_type: bulk::TransformMatch::Matches,
                query: "scifi".into(),
                replace: "SF".into(),
            },
        ],
        bulk::TransformTarget::Tags,
    )
    .unwrap();
    // Start-anchored Matches + unanchored replace_all: "scifi-fantasy" -> "SF-fantasy";
    // "scifi" -> "SF"; "a/b" split -> "a", "B".
    assert_eq!(transformed, vec!["SF-fantasy", "SF", "a", "B"]);

    let not_matched = bulk::apply_transform_rules(
        &["keep".into(), "drop".into()],
        &[bulk::TransformRule {
            action: bulk::TransformAction::Replace,
            match_type: bulk::TransformMatch::NotMatches,
            query: "keep".into(),
            replace: "REPLACED".into(),
        }],
        bulk::TransformTarget::Tags,
    )
    .unwrap();
    assert_eq!(not_matched, vec!["keep", "REPLACED"]);

    // 3e. calibre_titlecase on compounds, dashes, and dotted abbreviations.
    let meta_tc = json!({});
    let lookup_tc = |_: &str| Ok(String::new());
    let tc_ctx = template::Context {
        metadata: &meta_tc,
        stored: None,
        field: &lookup_tc,
    };
    assert_eq!(
        tc_ctx
            .render("program: titlecase('step-by-step guide')")
            .unwrap(),
        "Step-By-Step Guide"
    );
    assert_eq!(
        tc_ctx
            .render("program: titlecase('the end - a beginning')")
            .unwrap(),
        "The End - a Beginning"
    );
    assert_eq!(
        tc_ctx.render("program: titlecase('e.g. a test')").unwrap(),
        "e.g. A Test"
    );
}

#[test]
fn audit_fixes_export_catalog_annotations_plugboard_wireless_check_and_gpm() {
    use bindery_catalogue::{
        annotations, catalog, check, data_files, export, plugboard, wireless_sync,
    };
    use chrono::Utc;

    let (dir, lib) = new_library();
    let src = dir.path().join("My_Great_Book - Jane_Doe (2021).txt");
    fs::write(&src, "content").unwrap();

    // 1. Filename import: `_` -> space and `(?P<published>...)` support + refresh_author_sort empty sort.
    let (id_fn, _) = {
        let id = add(&lib, &src, &import("Initial", &["Jane Doe"], &[])).unwrap();
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        db.execute("UPDATE authors SET sort='' WHERE name='Jane Doe'", [])
            .unwrap();
        drop(db);
        edit(&lib, id, &fields(&[("authors", "Jane Doe")]), None).unwrap();
        assert_eq!(metadata(&lib, id).unwrap()["author_sort"], "Doe, Jane");
        (id, ())
    };
    let _ = id_fn;

    // 2. Export: non-ASCII component shortening, empty custom series index hidden & 2-decimal,
    //    custom series title_sort, custom list separator.
    let custom_meta = json!({
        "title": "漢".repeat(120),
        "languages": ["eng"],
        "user_metadata": {
            "#myser": { "datatype": "series", "#value#": "The Custom Saga", "#extra#": 1.256 },
            "#emptyser": { "datatype": "series", "#value#": "", "#extra#": 1.0 },
            "#semi": {
                "datatype": "text",
                "is_multiple": { "list_to_ui": "; ", "ui_to_list": ";", "cache_to_list": "|" },
                "#value#": ["One", "Two"]
            }
        }
    });
    assert_eq!(
        export::filename_field(&custom_meta, "#myser", 1, "%Y").unwrap(),
        "Custom Saga, The"
    );
    assert_eq!(
        export::filename_field(&custom_meta, "#myser_index", 1, "%Y").unwrap(),
        "1.26"
    );
    assert_eq!(
        export::filename_field(&custom_meta, "#emptyser_index", 1, "%Y").unwrap(),
        ""
    );
    assert_eq!(
        export::filename_field(&custom_meta, "#semi", 1, "%Y").unwrap(),
        "One; Two"
    );
    let long_out = dir.path().join("long_export");
    let dest = export::Destination::new(
        &long_out,
        &custom_meta,
        1,
        &export::Options {
            template: "{title}".into(),
            single_dir: true,
            ..Default::default()
        },
    )
    .unwrap();
    dest.format("txt", |p| Ok(fs::write(p, b"ok")?)).unwrap();
    let exported_name = fs::read_dir(&dest.directory)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .file_name()
        .to_string_lossy()
        .into_owned();
    assert!(
        exported_name.chars().count() > 20,
        "non-ASCII component should not collapse to 1 char: {exported_name}"
    );

    // 3. data_files: allow existing files with ':' on non-Windows.
    #[cfg(not(windows))]
    {
        let rel = metadata(&lib, id_fn).unwrap()["path"]
            .as_str()
            .unwrap()
            .to_owned();
        let data_dir = lib.join(&rel).join("data");
        fs::create_dir_all(&data_dir).unwrap();
        fs::write(data_dir.join("note:1.txt"), b"colon ok").unwrap();
        let bd = data_files::BookData::open(&lib, id_fn).unwrap();
        let saved_colon = dir.path().join("saved_colon.txt");
        bd.save("note:1.txt", &saved_colon, true).unwrap();
        assert_eq!(fs::read(&saved_colon).unwrap(), b"colon ok");
    }

    // 4. Wireless sync: "" in _last_read_date_ / _format_mtime_ treated as cleared/undefined,
    //    and last_modified compared at second precision.
    custom::create(&lib, "read_dt", "Read Date", "datetime", false, json!({})).unwrap();
    let id_ws = add(
        &lib,
        &src,
        &import(
            "WS Book",
            &["Author"],
            &[("#read_dt", "2025-02-01 12:00:00+00:00")],
        ),
    )
    .unwrap();
    {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        db.create_scalar_function(
            "title_sort",
            -1,
            rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
            |ctx| ctx.get::<String>(0),
        )
        .unwrap();
        db.execute(
            "UPDATE books SET last_modified='2025-02-01 12:00:00.654321+00:00' WHERE id=?1",
            [id_ws],
        )
        .unwrap();
    }
    let ws_uuid = metadata(&lib, id_ws).unwrap()["uuid"]
        .as_str()
        .unwrap()
        .to_owned();
    let dec = wireless_sync::synchronize_inventory(
        &lib,
        None,
        &json!({ "isReadDateSyncCol": "#read_dt", "willAskForUpdateBooks": true }),
        &[json!({
            "uuid": ws_uuid,
            "lpath": "WS Book.txt",
            "_format_mtime_": "",
            "_last_read_date_": "",
            "_sync_type_": 2,
            "last_modified": "2025-02-01T12:00:00+00:00",
            "user_metadata": {}
        })],
        Utc::now(),
    )
    .unwrap();
    assert_eq!(dec[0].format.as_deref(), Some("WS Book.txt"));
    assert!(dec[0].metadata_due);

    let dec_same_sec = wireless_sync::synchronize_inventory(
        &lib,
        None,
        &json!({}),
        &[json!({
            "uuid": ws_uuid,
            "last_modified": "2025-02-01T12:00:00+00:00",
        })],
        Utc::now(),
    )
    .unwrap();
    assert!(!dec_same_sec[0].metadata_due);

    // 5. Catalog: BibTeX raw file=, BibTeX custom columns, EPUB custom comments HTML stripping,
    //    CSV authors without && doubling.
    custom::create(&lib, "notes_html", "Notes", "comments", false, json!({})).unwrap();
    custom::create(&lib, "stars2", "Stars", "rating", false, json!({})).unwrap();
    let id_cat = add(
        &lib,
        &src,
        &import(
            "Catalog Book",
            &["Simon & Schuster", "Jane Doe"],
            &[
                ("#notes_html", "<p><b>Clean</b> note</p>"),
                ("#stars2", "8"),
            ],
        ),
    )
    .unwrap();
    let csv_out = dir.path().join("cat.csv");
    catalog::generate(&lib, &[id_cat], &csv_out, "Cat", "authors", "id").unwrap();
    let csv_str = fs::read_to_string(&csv_out).unwrap();
    assert!(
        csv_str.contains("\"Simon & Schuster & Jane Doe\""),
        "{csv_str}"
    );
    assert!(!csv_str.contains("&&"), "{csv_str}");

    let bib_out = dir.path().join("cat.bib");
    catalog::generate(
        &lib,
        &[id_cat],
        &bib_out,
        "Cat",
        "title,formats,#stars2,#notes_html",
        "id",
    )
    .unwrap();
    let bib_str = fs::read_to_string(&bib_out).unwrap();
    assert!(bib_str.contains("custom_stars2 = \"4\""), "{bib_str}");
    assert!(
        bib_str.contains("custom_notes_html = \"Clean note\""),
        "{bib_str}"
    );
    assert!(
        !bib_str.contains(r"\_"),
        "file= path must be raw: {bib_str}"
    );

    let epub_out = dir.path().join("cat.epub");
    catalog::generate(&lib, &[id_cat], &epub_out, "Cat", "title,#notes_html", "id").unwrap();
    let archive = bindery_formats::ebook_rs::EpubArchive::open(&epub_out).unwrap();
    let chap = archive
        .list_files()
        .into_iter()
        .find(|n| n.ends_with(".xhtml") && !n.ends_with("nav.xhtml"))
        .unwrap();
    let xhtml = archive.read_string(&chap).unwrap();
    assert!(
        xhtml.contains("Clean") && !xhtml.contains("&lt;p&gt;"),
        "{xhtml}"
    );

    // 6. Annotations: bookmark notes indexed, no style on bookmark update_note, numeric pos,
    //    case-insensitive bookmark batch, tombstone propagation by timestamp.
    let bm = annotations::add(
        &lib,
        &annotations::NewAnnotation {
            book_id: id_cat,
            format: "EPUB".into(),
            annot_type: "bookmark".into(),
            title: "Ch 1".into(),
            notes: "Bookmark secret".into(),
            location: "0.42".into(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        annotations::search(&lib, "Bookmark secret", false, Some(id_cat))
            .unwrap()
            .len(),
        1
    );
    annotations::update_note(&lib, bm.id, "Updated bm note", Some("green")).unwrap();
    let bm_after = annotations::list(&lib, Some(id_cat), Some("EPUB"), Some("bookmark"))
        .unwrap()
        .pop()
        .unwrap();
    assert!(bm_after.raw_data.get("style").is_none());
    // Numeric pos in raw annot_data is exposed via row_to_annotation.
    {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        db.execute(
            "UPDATE annotations SET annot_data = json_set(annot_data, '$.pos', 0.75) WHERE id = ?1",
            [bm.id],
        )
        .unwrap();
    }
    let bm_num = annotations::list(&lib, Some(id_cat), Some("EPUB"), Some("bookmark"))
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(bm_num.location, "0.75");
    // Case-insensitive "BOOKMARK" in import_extracted_batch.
    assert_eq!(
        annotations::import_extracted_batch(
            &lib,
            vec![annotations::NewAnnotation {
                book_id: id_cat,
                format: "EPUB".into(),
                annot_type: "BOOKMARK".into(),
                title: "Upper BM".into(),
                ..Default::default()
            }],
        )
        .unwrap(),
        1
    );
    // Tombstone propagation by timestamp in import_calibre_json_scoped.
    let hl = annotations::add(
        &lib,
        &annotations::NewAnnotation {
            book_id: id_cat,
            format: "EPUB".into(),
            annot_type: "highlight".into(),
            highlighted_text: "Alive quote".into(),
            annot_id: Some("tomb-uuid-1".into()),
            timestamp: Some(1_700_000_100.0),
            ..Default::default()
        },
    )
    .unwrap();
    // Older tombstone does NOT delete newer highlight.
    let old_tomb = json!({
        "annotations": [{
            "type": "highlight",
            "uuid": hl.annot_id,
            "removed": true,
            "timestamp": "2020-01-01T00:00:00+00:00"
        }]
    });
    annotations::import_calibre_json_scoped(&lib, Some(id_cat), "EPUB", &old_tomb.to_string())
        .unwrap();
    assert_eq!(
        annotations::list(&lib, Some(id_cat), Some("EPUB"), Some("highlight"))
            .unwrap()
            .len(),
        1
    );
    // Newer tombstone DOES delete the highlight.
    let new_tomb = json!({
        "annotations": [{
            "type": "highlight",
            "uuid": hl.annot_id,
            "removed": true,
            "timestamp": "2030-01-01T00:00:00+00:00"
        }]
    });
    annotations::import_calibre_json_scoped(&lib, Some(id_cat), "EPUB", &new_tomb.to_string())
        .unwrap();
    assert!(
        annotations::list(&lib, Some(id_cat), Some("EPUB"), Some("highlight"))
            .unwrap()
            .is_empty()
    );

    // 7. Plugboard: #custom_series_index -> #extra#, non-text custom JSON types, 2-decimal series_index.
    let pb_book = json!({
        "title": "Dune",
        "series": "Saga",
        "series_index": 1.256,
        "user_metadata": {
            "#cser": { "datatype": "series", "#value#": "Custom", "#extra#": 1.0 },
            "#cint": { "datatype": "int", "#value#": null },
            "#cbool": { "datatype": "bool", "#value#": null },
            "#crate": { "datatype": "rating", "#value#": null }
        }
    });
    let boards = json!({
        "epub": {
            "any device": [
                ["{series_index}", "title"],
                ["3.5", "#cser_index"],
                ["42", "#cint"],
                ["Yes", "#cbool"],
                ["4.5", "#crate"]
            ]
        }
    });
    let pb_out =
        plugboard::apply_with_stored(&pb_book, &boards, "epub", "any device", None).unwrap();
    assert_eq!(pb_out["title"], "1.26");
    assert_eq!(pb_out["user_metadata"]["#cser"]["#extra#"], json!(3.5));
    assert_eq!(pb_out["user_metadata"]["#cint"]["#value#"], json!(42));
    assert_eq!(pb_out["user_metadata"]["#cbool"]["#value#"], json!(true));
    assert_eq!(pb_out["user_metadata"]["#crate"]["#value#"], json!(9));

    // 8. check.rs: reject +1/-5 folder IDs and don't triple-report escaping books.path.
    let (_chk_dir, chk_lib) = new_library();
    let chk_id = add(&chk_lib, &src, &import("Escape", &["Author"], &[])).unwrap();
    fs::create_dir_all(chk_lib.join("Author/Signed (+1)")).unwrap();
    fs::create_dir_all(chk_lib.join("Author/Negative (-5)")).unwrap();
    {
        let db = rusqlite::Connection::open(chk_lib.join("metadata.db")).unwrap();
        db.create_scalar_function(
            "title_sort",
            -1,
            rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
            |ctx| ctx.get::<String>(0),
        )
        .unwrap();
        db.execute("UPDATE books SET path='../escape' WHERE id=?1", [chk_id])
            .unwrap();
    }
    let chk_rep = check::library(&chk_lib).unwrap();
    assert_eq!(chk_rep.get("invalid_titles").map(Vec::len), Some(2));
    assert_eq!(chk_rep.get("malformed_paths").map(Vec::len), Some(1));
    assert!(!chk_rep.contains_key("failed_folders"), "{chk_rep:?}");
    assert!(!chk_rep.contains_key("extra_authors"), "{chk_rep:?}");

    // 9. GPM templates: string literals no unescape, $$rating / raw_field('rating'), unary -0 / +"" / -"".
    let rated_meta = json!({ "rating": 4.0 });
    let unrated_meta = json!({ "rating": 0.0 });
    let lookup_r = |_: &str| Ok(String::new());
    let ctx_rated = template::Context {
        metadata: &rated_meta,
        stored: None,
        field: &lookup_r,
    };
    let ctx_unrated = template::Context {
        metadata: &unrated_meta,
        stored: None,
        field: &lookup_r,
    };
    assert_eq!(ctx_rated.render("program: $$rating").unwrap(), "8");
    assert_eq!(
        ctx_rated.render("program: raw_field('rating')").unwrap(),
        "8"
    );
    assert_eq!(ctx_unrated.render("program: $$rating").unwrap(), "None");
    assert_eq!(
        ctx_unrated
            .render("program: raw_field('rating', 'UNRATED')")
            .unwrap(),
        "UNRATED"
    );
    assert_eq!(
        ctx_rated.render(r#"program: 'a\nb\tc\\d'"#).unwrap(),
        r"a\nb\tc\\d"
    );
    assert_eq!(ctx_rated.render("program: -0").unwrap(), "0");
    assert!(ctx_rated.render("program: +''").is_err());
    assert!(ctx_rated.render("program: -''").is_err());
}

#[test]
fn audit_fixes_filename_import_underscores_and_published_group() {
    if run_with_isolated_config(
        "audit_fixes_filename_import_underscores_and_published_group",
        "BINDERY_FILENAME_PUB_CHILD",
    ) {
        return;
    }
    let cfg = bindery_catalogue::preferences::config_dir().unwrap();
    fs::create_dir_all(&cfg).unwrap();
    fs::write(
        cfg.join("global.py.json"),
        serde_json::to_vec(&json!({
            "read_file_metadata": false,
            "filename_pattern": r"(?P<title>.+) - (?P<author>[^_]+) \((?P<published>\d{4})\)"
        }))
        .unwrap(),
    )
    .unwrap();
    let (dir, lib) = new_library();
    let src = dir.path().join("My_Great_Book - Jane_Doe (2021).txt");
    fs::write(&src, "content").unwrap();
    let (id, _) = bindery_catalogue::import_file(&lib, &src).unwrap();
    let m = metadata(&lib, id).unwrap();
    assert_eq!(m["title"], "My Great Book");
    assert_eq!(m["authors"], json!(["Jane Doe"]));
    assert!(
        m["pubdate"]
            .as_str()
            .unwrap_or_default()
            .starts_with("2021-"),
        "{:?}",
        m["pubdate"]
    );
}
