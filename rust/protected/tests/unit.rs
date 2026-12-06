use bindery_protected::{kobo, open_book};
use std::{fs, io::Write};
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
         INSERT INTO content_keys VALUES ('prot1', 'chapter.xhtml', 'AAAA');",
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
    write_zip(
        &kdir.join("kepub/prot1"),
        &[
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", b"<container/>"),
            ("chapter.xhtml", b"0123456789abcdef"),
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
    assert!(out.exists());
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
