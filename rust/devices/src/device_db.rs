//! On-reader catalogues opened with SQLite's read-only flag.
use crate::DeviceBook;
use rusqlite::{Connection, OpenFlags};
use std::{
    collections::BTreeMap,
    io,
    path::{Component, Path},
};

fn local(path: &str) -> bool {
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
    Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(io::Error::other)
}

fn groups(db: &Connection, sql: &str) -> rusqlite::Result<BTreeMap<String, Vec<String>>> {
    let mut stmt = db.prepare(sql)?;
    let mut result: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (id, name) = row?;
        result.entry(id).or_default().push(name);
    }
    Ok(result)
}

fn has(db: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?) WHERE name=? COLLATE NOCASE)",
        [table, column],
        |r| r.get(0),
    )
}

fn kobo(root: &Path, db: &Connection, card: bool) -> rusqlite::Result<Vec<DeviceBook>> {
    let mut shelves = if has(db, "ShelfContent", "ShelfName")? {
        groups(
            db,
            "SELECT ContentId, ShelfName FROM ShelfContent WHERE lower(CAST(_IsDeleted AS TEXT)) IN ('false','0') AND ShelfName IS NOT NULL ORDER BY ShelfName",
        )?
    } else {
        BTreeMap::new()
    };
    let mut sql = String::from(
        "SELECT ContentID, Title, Attribution, MimeType FROM content WHERE BookID IS NULL AND ContentID IS NOT NULL",
    );
    if has(db, "content", "IsDownloaded")? {
        sql.push_str(
            " AND (IsDownloaded IS NULL OR lower(CAST(IsDownloaded AS TEXT)) NOT IN ('false','0'))",
        )
    }
    let mut stmt = db.prepare(&sql)?;
    let mut books = Vec::new();
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let id: String = r.get(0)?;
        let mime = r.get::<_, Option<String>>(3)?.unwrap_or_default();
        let prefix = if card { "/mnt/sd/" } else { "/mnt/onboard/" };
        let path = if let Some(p) = id
            .strip_prefix("file://")
            .unwrap_or(&id)
            .strip_prefix(prefix)
        {
            p.into()
        } else if !card && !id.contains('/') && mime == "application/x-kobo-epub+zip" {
            format!(".kobo/kepub/{id}")
        } else {
            continue;
        };
        if !local(&path)
            || !root
                .join(&path)
                .canonicalize()
                .is_ok_and(|p| p.starts_with(root) && p.is_file())
        {
            continue;
        }
        books.push(DeviceBook {
            path,
            title: r
                .get::<_, Option<String>>(1)?
                .unwrap_or_else(|| "Unknown".into()),
            authors: r
                .get::<_, Option<String>>(2)?
                .as_deref()
                .unwrap_or("Unknown")
                .split('&')
                .map(|s| s.trim().to_string())
                .collect(),
            collections: shelves.remove(&id).unwrap_or_default(),
        });
    }
    Ok(books)
}

fn sony(root: &Path, db: &Connection) -> rusqlite::Result<Vec<DeviceBook>> {
    let mut collections = groups(
        db,
        "SELECT books.file_path, collection.title FROM collections JOIN books ON books._id=collections.content_id JOIN collection ON collection._id=collections.collection_id WHERE typeof(collection.title)='text' AND typeof(books.file_path)='text' ORDER BY collection.title",
    )?;
    let mut stmt = db.prepare("SELECT file_path,title,author FROM books WHERE typeof(file_path)='text'")?;
    let mut rows = stmt.query([])?;
    let mut books = Vec::new();
    while let Some(row) = rows.next()? {
        let path: String = row.get(0)?;
        if !local(&path)
            || !root
                .join(&path)
                .canonicalize()
                .is_ok_and(|p| p.starts_with(root) && p.is_file())
        {
            continue;
        }
        books.push(DeviceBook {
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
    Ok(books)
}

pub(crate) fn kobo_card(main: &Path, card: &Path) -> io::Result<Vec<DeviceBook>> {
    kobo(
        card,
        &connection(&main.canonicalize()?, ".kobo/KoboReader.sqlite")?,
        true,
    )
    .map_err(io::Error::other)
}
pub(crate) fn books(root: &Path, model: &str) -> io::Result<Vec<DeviceBook>> {
    let mut books = if model == "PRST1" {
        sony(root, &connection(root, "Sony_Reader/database/books.db")?)
    } else {
        kobo(root, &connection(root, ".kobo/KoboReader.sqlite")?, false)
    }
    .map_err(io::Error::other)?;
    books.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(books)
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
                "CREATE TABLE content(ContentID, BookID, Title, Attribution, MimeType, IsDownloaded); CREATE TABLE ShelfContent(ContentId, ShelfName, _IsDeleted); INSERT INTO content VALUES('file:///mnt/onboard/test.epub',NULL,'Fixture','A & B','application/epub+zip','true'),('other','chapter','Part',NULL,'text/plain','true'),('file:///mnt/sd/test.epub',NULL,'External',NULL,'application/epub+zip','true'); INSERT INTO ShelfContent VALUES('file:///mnt/onboard/test.epub','Paris','false'),('file:///mnt/onboard/test.epub','Rome','true');",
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
            let records = books(&root, model).unwrap();
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].title, "Fixture");
            assert_eq!(records[0].authors, ["A", "B"]);
            assert_eq!(records[0].collections, ["Paris"]);
            assert_eq!(records[0].path, "test.epub");
            assert_eq!(fs::read(path).unwrap(), before);
        }
    }
}
