//! On-reader catalogues opened with SQLite's read-only flag.
use crate::DeviceBook;
use rusqlite::{Connection, OpenFlags};
use std::{
    collections::BTreeMap,
    io,
    path::{Component, Path},
};

pub(crate) fn author_names(authors: &serde_json::Value) -> impl Iterator<Item = &str> {
    authors
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
        .filter(|name| !name.is_empty())
}

// Calibre escapes literal ampersands before joining the names with " & ".
pub(crate) fn formatted_authors(authors: &serde_json::Value) -> String {
    author_names(authors)
        .map(|name| name.replace('&', "&&"))
        .collect::<Vec<_>>()
        .join(" & ")
}

pub(crate) fn local(path: &str) -> bool {
    !path.is_empty()
        && !path.contains('\\')
        && Path::new(path)
            .components()
            .all(|v| matches!(v, Component::Normal(_)))
}

fn connection(root: &Path, path: &str) -> io::Result<Connection> {
    let path = crate::folder::verify_no_symlinks_within(root, &root.join(path)).map_err(|e| {
        if e.kind() == io::ErrorKind::Other {
            io::Error::other("Reader database is outside the mounted storage")
        } else {
            e
        }
    })?;
    crate::folder::open_sqlite(
        &path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(io::Error::other)
}

pub(crate) fn groups(
    db: &Connection,
    sql: &str,
) -> rusqlite::Result<BTreeMap<String, Vec<String>>> {
    let mut stmt = db.prepare(sql)?;
    let mut result: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (id, name) = row?;
        result.entry(id).or_default().push(name);
    }
    Ok(result)
}

pub(crate) fn table_exists(db: &Connection, table: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=? COLLATE NOCASE)",
        [table],
        |r| r.get(0),
    )
}

pub(crate) fn has(db: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?) WHERE name=? COLLATE NOCASE)",
        [table, column],
        |r| r.get(0),
    )
}

fn sony(root: &Path, db: &Connection) -> rusqlite::Result<(Vec<DeviceBook>, i64)> {
    let mut collections = groups(
        db,
        "SELECT books.file_path, collection.title FROM collections JOIN books ON books._id=collections.content_id JOIN collection ON collection._id=collections.collection_id WHERE typeof(collection.title)='text' AND typeof(books.file_path)='text' ORDER BY collection.title",
    )?;
    let modified = if has(db, "books", "modified_date")? {
        // Calibre writes mtime * 1000 as a real, then truncates when reading.
        "CASE WHEN typeof(modified_date) IN ('integer','real') THEN CAST(modified_date AS INTEGER) END"
    } else {
        "NULL"
    };
    let mut stmt = db.prepare(&format!(
        "SELECT file_path,title,author,{modified} FROM books WHERE typeof(file_path)='text'"
    ))?;
    // PRS-T1 firmware can store local wall time as UTC. Use the most
    // common offset, breaking ties in database order just as calibre does.
    let mut offsets = BTreeMap::new();
    let mut rows = stmt.query([])?;
    let mut books = Vec::new();
    while let Some(row) = rows.next()? {
        let path: String = row.get(0)?;
        if !local(&path) {
            continue;
        }
        let Ok(real) = crate::folder::verify_no_symlinks_within(root, &root.join(&path)) else {
            continue;
        };
        if !real.is_file() {
            continue;
        }
        if let Ok(stored) = row.get::<_, i64>(3)
            && let Ok(time) = real.metadata().and_then(|m| m.modified())
            && let Some(delta) =
                stored.checked_sub(chrono::DateTime::<chrono::Utc>::from(time).timestamp_millis())
        {
            let entry = offsets
                .entry(delta)
                .or_insert((0usize, std::cmp::Reverse(books.len())));
            entry.0 += 1;
        }
        books.push(DeviceBook {
            uuid: None,
            application_id: None,
            kobo: None,
            collections: collections.remove(&path).unwrap_or_default(),
            path,
            title: row
                .get::<_, Option<String>>(1)?
                .unwrap_or_else(|| "Unknown".into()),
            authors: bindery_formats::split_authors(
                row.get::<_, Option<String>>(2)?
                    .as_deref()
                    .unwrap_or("Unknown"),
            ),
        });
    }
    let offset = offsets
        .into_iter()
        .max_by_key(|(_, rank)| *rank)
        .map_or(0, |(delta, _)| delta);
    Ok((books, offset))
}

pub(crate) fn kobo(
    main: &Path,
    root: &Path,
    profile: &crate::folder::Profile,
    card: bool,
    settings: &serde_json::Value,
) -> io::Result<Vec<DeviceBook>> {
    let main = main.canonicalize()?;
    let root = root.canonicalize()?;
    crate::kobo_catalogue::books(
        &main,
        &root,
        &crate::kobo_db::read(&main)?.db,
        profile,
        card,
        settings,
    )
    .map_err(crate::kobo_db::map_error)
}

pub(crate) fn sony_books(root: &Path) -> io::Result<(Vec<DeviceBook>, i64)> {
    let root = root.canonicalize()?;
    let (mut books, offset) = sony(&root, &connection(&root, "Sony_Reader/database/books.db")?)
        .map_err(io::Error::other)?;
    books.sort_by(|a, b| a.path.cmp(&b.path));
    Ok((books, offset))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn sony_offset_accepts_fractional_milliseconds_written_by_calibre() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = root.join("test.epub");
        fs::write(&path, b"book").unwrap();
        let modified =
            chrono::DateTime::<chrono::Utc>::from(path.metadata().unwrap().modified().unwrap())
                .timestamp_millis();
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE books(_id,file_path,title,author,modified_date INTEGER);
            CREATE TABLE collections(content_id,collection_id); CREATE TABLE collection(_id,title);").unwrap();
        db.execute(
            "INSERT INTO books VALUES(1,'test.epub','Fixture','Ada', ? + 3600000.75)",
            [modified],
        )
        .unwrap();
        assert_eq!(sony(&root, &db).unwrap().1, 3_600_000);
    }

    #[test]
    fn kobo_and_sony_catalogues() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("test.epub"), b"Reader fixture").unwrap();
        for (model, rel, setup) in [
            (
                "KOBOTOUCH",
                ".kobo/KoboReader.sqlite",
                "CREATE TABLE content(ContentID, BookID, Title, Attribution, MimeType, IsDownloaded); CREATE TABLE ShelfContent(ContentId, ShelfName, _IsDeleted); INSERT INTO content VALUES(123,NULL,'Bad ID',NULL,'application/epub+zip','true'),('file:///mnt/onboard/test.epub',NULL,'Fixture','A && Co & B','application/epub+zip','true'),('other','chapter','Part',NULL,'text/plain','true'),('file:///mnt/sd/test.epub',NULL,'External',NULL,'application/epub+zip','true'); INSERT INTO ShelfContent VALUES('file:///mnt/onboard/test.epub','Paris','false'),('file:///mnt/onboard/test.epub','Rome','true'),
                 ('file:///mnt/onboard/test.epub','Berlin',0),
                 ('file:///mnt/onboard/test.epub','Madrid',1),
                 ('file:///mnt/onboard/test.epub','Missing flag',NULL),
                 (NULL,'Orphan',0),(123,'Numeric id',0),
                 ('file:///mnt/onboard/test.epub',42,0),('file:///mnt/onboard/test.epub',NULL,0);",
            ),
            (
                "PRST1",
                "Sony_Reader/database/books.db",
                "CREATE TABLE books(_id,file_path,title,author); CREATE TABLE collections(content_id,collection_id); CREATE TABLE collection(_id,title); INSERT INTO books VALUES(1,'test.epub','Fixture','A && Co & B'); INSERT INTO collection VALUES(2,'Paris'); INSERT INTO collections VALUES(1,2);",
            ),
        ] {
            let path = root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            Connection::open(&path)
                .unwrap()
                .execute_batch(setup)
                .unwrap();
            let before = fs::read(&path).unwrap();
            let records = if model == "PRST1" {
                sony_books(&root).unwrap().0
            } else {
                let p = crate::drivers()
                    .into_iter()
                    .filter_map(|d| d.profile)
                    .find(|p| p.config == model)
                    .unwrap();
                kobo(&root, &root, &p, false, &serde_json::Value::Null).unwrap()
            };
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].title, "Fixture");
            assert_eq!(records[0].authors, ["A & Co", "B"]);
            if model == "KOBOTOUCH" {
                assert_eq!(records[0].collections, ["Berlin", "Paris"]);
            } else {
                assert_eq!(records[0].collections, ["Paris"]);
            }
            assert_eq!(records[0].path, "test.epub");
            assert_eq!(fs::read(path).unwrap(), before);
        }
    }
}
