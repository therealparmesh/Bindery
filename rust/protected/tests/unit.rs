use bindery_protected::{kobo, open_book};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};
use zip::{ZipWriter, write::SimpleFileOptions};

fn write_zip(path: &std::path::Path, entries: &[(&str, &[u8])]) {
    let f = fs::File::create(path).unwrap();
    let mut z = ZipWriter::new(f);
    for (name, data) in entries {
        z.start_file(*name, SimpleFileOptions::default()).unwrap();
        z.write_all(data).unwrap();
    }
    z.finish().unwrap();
}

#[test]
fn open_book_rejects_unsupported_extensions_including_excluded_topaz_and_lrf() {
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("key.txt");
    fs::write(&key, b"secret").unwrap();
    for ext in ["tpz", "azw1", "lrf", "txt", "docx"] {
        let book = dir.path().join(format!("book.{ext}"));
        fs::write(&book, b"dummy").unwrap();
        let err = open_book(&book, &key).unwrap_err().to_string();
        assert!(err.contains("does not support"), "{ext}: {err}");
    }
}

#[test]
fn open_book_rejects_missing_key_or_missing_book() {
    let dir = tempfile::tempdir().unwrap();
    let book = dir.path().join("book.epub");
    let key = dir.path().join("missing.key");
    fs::write(&book, b"not a zip").unwrap();
    assert!(open_book(&book, &key).is_err());
    fs::write(&key, b"key").unwrap();
    assert!(open_book(&dir.path().join("nope.epub"), &key).is_err());
}

#[test]
fn open_book_rejects_unencrypted_or_corrupt_epub() {
    let dir = tempfile::tempdir().unwrap();
    let book = dir.path().join("plain.epub");
    let key = dir.path().join("key.der");
    fs::write(&key, b"not-a-der-key").unwrap();
    write_zip(
        &book,
        &[
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", b"<container/>"),
        ],
    );
    let err = open_book(&book, &key).unwrap_err().to_string();
    assert!(err.contains("rights"), "unexpected error: {err}");
}

#[test]
fn open_book_rejects_non_ereader_pdb() {
    let dir = tempfile::tempdir().unwrap();
    let book = dir.path().join("palmdoc.pdb");
    let key = dir.path().join("key.txt");
    let mut pdb = vec![0u8; 96];
    pdb[60..68].copy_from_slice(b"TEXtREAd");
    fs::write(&book, pdb).unwrap();
    fs::write(&key, b"Reader:12345678").unwrap();
    let err = open_book(&book, &key).unwrap_err().to_string();
    assert!(err.contains("eReader"), "unexpected error: {err}");
}

#[test]
fn open_book_rejects_invalid_mobi_header() {
    let dir = tempfile::tempdir().unwrap();
    let book = dir.path().join("bad.mobi");
    let key = dir.path().join("pid.txt");
    fs::write(&book, b"not a mobi file").unwrap();
    fs::write(&key, b"BOOK1234").unwrap();
    assert!(open_book(&book, &key).is_err());
}

#[test]
fn open_book_passes_through_clear_kfx_zip_without_drmion() {
    let dir = tempfile::tempdir().unwrap();
    let book = dir.path().join("clear.kfx-zip");
    let key = dir.path().join("dsn.txt");
    write_zip(&book, &[("meta.txt", b"clear content")]);
    fs::write(&key, b"A1B2C3D4E5F60708").unwrap();
    let unlocked = open_book(&book, &key).unwrap();
    let mut z = zip::ZipArchive::new(fs::File::open(&unlocked).unwrap()).unwrap();
    let mut buf = String::new();
    std::io::Read::read_to_string(&mut z.by_name("meta.txt").unwrap(), &mut buf).unwrap();
    assert_eq!(buf, "clear content");
}

#[test]
fn open_book_rejects_kfx_zip_with_drmion_but_no_voucher() {
    let dir = tempfile::tempdir().unwrap();
    let book = dir.path().join("novoucher.kfx-zip");
    let key = dir.path().join("dsn.txt");
    write_zip(&book, &[("book.kfx", b"\xeaDRMION\xeebody\xe0DRMION\xee")]);
    fs::write(&key, b"A1B2C3D4E5F60708").unwrap();
    let err = open_book(&book, &key).unwrap_err().to_string();
    assert!(err.contains("voucher"), "unexpected error: {err}");
}

#[test]
fn kobo_library_discovers_clear_and_protected_titles_and_exports_clear() {
    let dir = tempfile::tempdir().unwrap();
    let kdir = dir.path().join("Kobo");
    fs::create_dir_all(kdir.join("kepub")).unwrap();
    let conn = rusqlite::Connection::open(kdir.join("Kobo.sqlite")).unwrap();
    conn.execute_batch(
        "CREATE TABLE content(ContentID, Title, Attribution, Series);
         CREATE TABLE content_keys(volumeid, elementid, elementkey);
         INSERT INTO content VALUES ('clear1', 'Open Book', 'Alice', 'Saga');
         INSERT INTO content VALUES ('prot1', 'Locked Book', 'Bob', '');
         INSERT INTO content VALUES ('cloud1', 'Not Downloaded', 'Cara', '');
         INSERT INTO content_keys VALUES ('prot1', 'chapter.xhtml', '087QxYwdxaW58P6c7eo+pg==');",
    )
    .unwrap();
    drop(conn);
    write_zip(
        &kdir.join("kepub/clear1"),
        &[
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", b"<container/>"),
            ("chapter.xhtml", b"<html/>"),
        ],
    );
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let encrypted = STANDARD
        .decode("hct7v1rkrMiUbT/2zHcee0fDMFhb5kruvA9PaD4B54W7MsoNn40U32vE3daqLWRW")
        .unwrap();
    write_zip(
        &kdir.join("kepub/prot1"),
        &[
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", b"<container/>"),
            ("chapter.xhtml", &encrypted),
        ],
    );

    let lib = kobo::Library::open(&kdir).unwrap();
    let books = lib.books().unwrap();
    assert_eq!(books.len(), 2);
    assert!(books.iter().all(|b| b.id != "cloud1"));
    let clear = books.iter().find(|b| b.id == "clear1").unwrap();
    assert!(clear.downloaded && !clear.protected && clear.series == "Saga");
    let prot = books.iter().find(|b| b.id == "prot1").unwrap();
    assert!(prot.downloaded && prot.protected);

    let out = lib.prepare("clear1", None).unwrap();
    assert_eq!(
        fs::read(&out).unwrap(),
        fs::read(kdir.join("kepub/clear1")).unwrap()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&out).unwrap().permissions().mode() & 0o077, 0);
    }
    let key = dir.path().join("fixture.key");
    fs::write(&key, b"another-user-key").unwrap();
    assert!(lib.prepare("prot1", Some(&key)).is_err());
    for encoding in [
        "fixture-user-key",
        "666978747572652d757365722d6b6579",
        "Zml4dHVyZS11c2VyLWtleQ==",
    ] {
        fs::write(&key, encoding).unwrap();
        let output = lib.prepare("prot1", Some(&key)).unwrap();
        let mut archive = zip::ZipArchive::new(fs::File::open(&output).unwrap()).unwrap();
        let mut chapter = String::new();
        archive
            .by_name("chapter.xhtml")
            .unwrap()
            .read_to_string(&mut chapter)
            .unwrap();
        assert_eq!(chapter, "<html><body>Fixture chapter</body></html>");
    }
    // Protected title without key fails cleanly.
    assert!(lib.prepare("prot1", None).is_err());
    // Undownloaded title fails cleanly.
    assert!(lib.prepare("cloud1", None).is_err());
}

#[test]
fn kobo_library_rejects_folder_without_database() {
    let dir = tempfile::tempdir().unwrap();
    assert!(kobo::Library::open(dir.path()).is_err());
}

#[test]
fn password_pdf_import_preserves_page_content_and_leaves_original_encrypted() {
    use lopdf::{Document, Object};

    // Independently written by pypdf with one page and a known drawing command.
    let dir = tempfile::tempdir().unwrap();
    let password = dir.path().join("password.txt");
    for name in ["rc4-128", "aes-128", "aes-256"] {
        let source = dir.path().join(format!("{name}.PDF"));
        let original = fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/{name}.pdf")),
        )
        .unwrap();
        fs::write(&source, &original).unwrap();
        fs::write(&password, "wrong password").unwrap();
        assert!(open_book(&source, &password).is_err(), "{name}");
        fs::write(&password, "reader test\r\n").unwrap();
        let output = open_book(&source, &password).unwrap();
        let doc = Document::load(&output).unwrap();
        assert!(!doc.was_encrypted(), "{name}");
        let pages = doc.get_pages();
        assert_eq!(pages.len(), 1, "{name}");
        assert_eq!(
            doc.get_page_content(pages[&1]).trim_ascii_end(),
            b"0 0 m 12 12 l S",
            "{name}"
        );
        let info = doc
            .trailer
            .get(b"Info")
            .and_then(Object::as_reference)
            .unwrap();
        assert_eq!(
            doc.get_dictionary(info)
                .unwrap()
                .get(b"Title")
                .unwrap()
                .as_str()
                .unwrap(),
            b"Bindery import fixture"
        );
        assert_eq!(fs::read(&source).unwrap(), original);
        let temp = output.to_path_buf();
        drop(output);
        assert!(!temp.exists());
    }
}

#[test]
fn rsa_and_passhash_epub_import_checks_credentials_and_preserves_chapter_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("book.epub");
    let samples: &[(&[u8], &[u8])] = &[
        (
            include_bytes!("fixtures/passhash.epub"),
            b"Zml4dHVyZS11c2VyLWtleQ==\n",
        ),
        (
            include_bytes!("fixtures/rsa.epub"),
            include_bytes!("fixtures/test-only-rsa.der"),
        ),
    ];
    for &(original, credential) in samples {
        fs::write(&source, original).unwrap();
        let key = dir.path().join("key.txt");
        fs::write(&key, "MDEyMzQ1Njc4OWFiY2RlZg==").unwrap();
        assert!(open_book(&source, &key).is_err());
        fs::write(&key, credential).unwrap();
        let out = open_book(&source, &key).unwrap();
        let mut zip = zip::ZipArchive::new(fs::File::open(&out).unwrap()).unwrap();
        let mut chapter = String::new();
        zip.by_name("chapter.xhtml")
            .unwrap()
            .read_to_string(&mut chapter)
            .unwrap();
        assert_eq!(chapter, "<html><body>Fixture chapter</body></html>");
        assert!(zip.by_name("META-INF/rights.xml").is_err());
        assert!(zip.by_name("META-INF/encryption.xml").is_err());
        assert_eq!(fs::read(&source).unwrap(), original);
    }
}

#[test]
fn kfx_v1_import_preserves_clear_entries_and_concatenates_pages() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("fixture.kfx-zip");
    let original = include_bytes!("fixtures/voucher-v1.kfx-zip");
    fs::write(&source, original).unwrap();
    let key = dir.path().join("device.txt");
    fs::write(&key, "wrong-device-123").unwrap();
    assert!(open_book(&source, &key).is_err());
    fs::write(&key, "FixtureDevice123").unwrap();
    let output = open_book(&source, &key).unwrap();
    let mut archive = zip::ZipArchive::new(fs::File::open(&output).unwrap()).unwrap();
    for (name, expected) in [
        ("book.kfx", "Fixture first page.\nFixture second page.\n"),
        ("extra.txt", "book companion"),
    ] {
        let mut text = String::new();
        archive
            .by_name(name)
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, expected);
    }
    assert_eq!(fs::read(&source).unwrap(), original);
}

#[test]
fn ebx_pdf_retains_compressed_pages_and_verbatim_public_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("fixture.txt");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/object-stream-ebx.pdf");
    fs::write(&key, "MDEyMzQ1Njc4OWFiY2RlZg==").unwrap();
    assert!(open_book(&source, &key).is_err());
    fs::write(&key, "Zml4dHVyZS11c2VyLWtleQ==").unwrap();
    let output = open_book(&source, &key).unwrap();
    let doc = lopdf::Document::load(output).unwrap();
    let page = doc.get_pages()[&1];
    assert_eq!(
        doc.get_page_content(page).trim_ascii_end(),
        b"0 0 m 12 12 l S"
    );
    let meta_id = doc
        .catalog()
        .unwrap()
        .get(b"Metadata")
        .unwrap()
        .as_reference()
        .unwrap();
    assert_eq!(
        doc.get_object(meta_id)
            .unwrap()
            .as_stream()
            .unwrap()
            .content,
        b"<fixture>/ObjStm /Encrypt</fixture>"
    );
}

#[test]
fn legacy_reader_imports_preserve_text_with_registered_fixture_keys() {
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("fixture.key");
    let source = dir.path().join("legacy.pdb");
    let pdb = include_bytes!("fixtures/ereader-259.pdb");
    fs::write(&source, pdb).unwrap();
    fs::write(&key, "wrongkey").unwrap();
    assert!(open_book(&source, &key).is_err());
    fs::write(&key, "Reader01").unwrap();
    let output = open_book(&source, &key).unwrap();
    assert_eq!(output.extension().unwrap(), "pmlz");
    let mut archive = zip::ZipArchive::new(fs::File::open(&output).unwrap()).unwrap();
    let mut page = String::new();
    archive
        .by_name("legacy.pml")
        .unwrap()
        .read_to_string(&mut page)
        .unwrap();
    assert_eq!(page, "Legacy reader fixture.\n");
    assert_eq!(fs::read(source).unwrap(), pdb);

    let source = dir.path().join("legacy.mobi");
    let mobi = include_bytes!("fixtures/pid-bound.mobi");
    fs::write(&source, mobi).unwrap();
    fs::write(&key, "WRONGPID").unwrap();
    assert!(open_book(&source, &key).is_err());
    fs::write(&key, "READER01\r\n").unwrap();
    let output = open_book(&source, &key).unwrap();
    assert_eq!(output.extension().unwrap(), "mobi");
    let result = fs::read(output).unwrap();
    let first = u32::from_be_bytes(result[78..82].try_into().unwrap()) as usize;
    let page = u32::from_be_bytes(result[86..90].try_into().unwrap()) as usize;
    assert_eq!(&result[first + 12..first + 14], &[0, 0]);
    assert_eq!(&result[page..], b"Bindery Mobipocket fixture.\n");
    assert_eq!(fs::read(source).unwrap(), mobi);
}

#[cfg(unix)]
#[test]
fn kobo_scan_stays_inside_the_selected_folder() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    fs::create_dir(other.path().join("kepub")).unwrap();
    let db = other.path().join("Kobo.sqlite");
    let connection = rusqlite::Connection::open(&db).unwrap();
    connection
        .execute_batch("CREATE TABLE content(ContentID, Title, Attribution, Series);")
        .unwrap();
    drop(connection);
    symlink(&db, root.path().join("Kobo.sqlite")).unwrap();
    symlink(other.path().join("kepub"), root.path().join("kepub")).unwrap();
    assert!(kobo::Library::open(root.path()).is_err());
    fs::remove_file(root.path().join("Kobo.sqlite")).unwrap();
    fs::copy(db, root.path().join("Kobo.sqlite")).unwrap();
    assert!(kobo::Library::open(root.path()).is_err());
}

#[test]
fn kobo_library_without_a_download_directory_can_be_scanned() {
    let dir = tempfile::tempdir().unwrap();
    let db = rusqlite::Connection::open(dir.path().join("Kobo.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TABLE content(ContentID, Title, Attribution, Series);
                      CREATE TABLE content_keys(volumeid, elementid, elementkey);
                      INSERT INTO content VALUES ('cloud', 'Cloud book', '', NULL);
                      INSERT INTO content_keys VALUES ('cloud', 'chapter.xhtml', 'AAAA');",
    )
    .unwrap();
    let lib = kobo::Library::open(dir.path()).unwrap();
    let books = lib.books().unwrap();
    assert_eq!(books.len(), 1);
    assert!(!books[0].downloaded);
    assert!(lib.prepare("cloud", None).is_err());
    let directory = dir.path().join("kepub");
    assert!(!directory.exists());
    fs::create_dir(&directory).unwrap();
    fs::write(directory.join("cloud"), b"download").unwrap();
    assert!(lib.books().unwrap()[0].downloaded);
}
