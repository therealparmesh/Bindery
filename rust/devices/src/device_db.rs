//! On-reader catalogues opened with SQLite's read-only flag.
use crate::DeviceBook;
use rusqlite::{Connection, OpenFlags};
use std::{
    collections::BTreeMap,
    io,
    path::{Component, Path},
};

pub(crate) fn local(path: &str) -> bool {
    !path.is_empty()
        && !path.contains('\\')
        && Path::new(path)
            .components()
            .all(|v| matches!(v, Component::Normal(_)))
}

fn connection(root: &Path, path: &str) -> io::Result<Connection> {
    let path = root.join(path).canonicalize()?;
    if !path.starts_with(root) {
        return Err(io::Error::other(
            "Reader database is outside the mounted storage",
        ));
    }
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
        "modified_date"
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
        let Ok(real) = root.join(&path).canonicalize() else {
            continue;
        };
        if !real.starts_with(root) || !real.is_file() {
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
            authors: row
                .get::<_, Option<String>>(2)?
                .as_deref()
                .unwrap_or("Unknown")
                .split('&')
                .map(|s| s.trim().to_string())
                .collect(),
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
    crate::kobo_catalogue::books(
        main,
        root,
        &connection(&main.canonicalize()?, ".kobo/KoboReader.sqlite")?,
        profile,
        card,
        settings,
    )
    .map_err(io::Error::other)
}

pub(crate) fn sony_books(root: &Path) -> io::Result<(Vec<DeviceBook>, i64)> {
    let (mut books, offset) = sony(root, &connection(root, "Sony_Reader/database/books.db")?)
        .map_err(io::Error::other)?;
    books.sort_by(|a, b| a.path.cmp(&b.path));
    Ok((books, offset))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn kobo_and_sony_catalogues() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("test.epub"), b"Reader fixture").unwrap();
        for (model, rel, setup) in [
            (
                "KOBOTOUCH",
                ".kobo/KoboReader.sqlite",
                "CREATE TABLE content(ContentID, BookID, Title, Attribution, MimeType, IsDownloaded); CREATE TABLE ShelfContent(ContentId, ShelfName, _IsDeleted); INSERT INTO content VALUES(123,NULL,'Bad ID',NULL,'application/epub+zip','true'),('file:///mnt/onboard/test.epub',NULL,'Fixture','A & B','application/epub+zip','true'),('other','chapter','Part',NULL,'text/plain','true'),('file:///mnt/sd/test.epub',NULL,'External',NULL,'application/epub+zip','true'); INSERT INTO ShelfContent VALUES('file:///mnt/onboard/test.epub','Paris','false'),('file:///mnt/onboard/test.epub','Rome','true'),
                 ('file:///mnt/onboard/test.epub','Berlin',0),
                 ('file:///mnt/onboard/test.epub','Madrid',1),
                 ('file:///mnt/onboard/test.epub','Missing flag',NULL),
                 (NULL,'Orphan',0),(123,'Numeric id',0),
                 ('file:///mnt/onboard/test.epub',42,0),('file:///mnt/onboard/test.epub',NULL,0);",
            ),
            (
                "PRST1",
                "Sony_Reader/database/books.db",
                "CREATE TABLE books(_id,file_path,title,author); CREATE TABLE collections(content_id,collection_id); CREATE TABLE collection(_id,title); INSERT INTO books VALUES(1,'test.epub','Fixture','A & B'); INSERT INTO collection VALUES(2,'Paris'); INSERT INTO collections VALUES(1,2);",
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
            assert_eq!(records[0].authors, ["A", "B"]);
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
