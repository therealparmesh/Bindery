//! A consistent read-only snapshot of a calibre library.
use rusqlite::{Connection, OpenFlags};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Format {
    pub name: String,
    pub stem: String,
}

#[derive(Debug, Clone)]
pub struct Book {
    pub id: i64,
    pub title: String,
    pub authors: Vec<String>,
    pub tags: Vec<String>,
    pub series: Option<String>,
    pub modified: String,
    pub formats: Vec<Format>,
    pub directory: PathBuf,
    pub(crate) search: String,
    pub extra: BTreeMap<String, Vec<String>>,
}

impl Book {
    pub fn cover(&self, root: &Path) -> Option<PathBuf> {
        if !self
            .directory
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        {
            return None;
        }
        let path = crate::journal::path_inside(root, &self.directory.join("cover.jpg")).ok()?;
        path.is_file().then_some(path)
    }

    pub fn file(&self, root: &Path, format: &Format) -> io::Result<PathBuf> {
        format_file(root, &self.directory, &self.title, format)
    }
}

/// Resolve the registered file or the existing calibre-format fallback within the book folder.
pub fn format_file(
    root: &Path,
    directory: &Path,
    title: &str,
    format: &Format,
) -> io::Result<PathBuf> {
    let ext = format.name.to_lowercase();
    let file = format!("{}.{ext}", format.stem);
    if !directory
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
        || Path::new(&file).file_name() != Some(file.as_ref())
        || ext.contains(['/', '\\'])
    {
        return Err(io::Error::other("Invalid format path in catalogue"));
    }
    let dir = crate::journal::path_inside(root, directory).map_err(io::Error::other)?;
    let path = crate::journal::path_inside(&dir, Path::new(&file)).map_err(io::Error::other)?;
    if path.is_file() {
        return Ok(path);
    }
    // Some synced libraries have a different basename. Match calibre's read-only lookup.
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("._")
            && name.ends_with(&format!(".{ext}"))
            && entry.file_type()?.is_file()
        {
            return Ok(entry.path());
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("Missing {} file for {}", format.name, title),
    ))
}

#[derive(Debug)]
pub struct Library {
    pub root: PathBuf,
    pub books: Vec<Book>,
    pub saved_searches: crate::saved::Searches,
}

impl Library {
    pub fn search(&self, query: &str) -> crate::search::Search {
        crate::search::Search::parse_saved(query, &self.saved_searches)
    }
    pub fn open(root: &Path) -> Result<Self, String> {
        let root = root.canonicalize().map_err(|e| e.to_string())?;
        crate::journal::recover(&root).map_err(|e| e.to_string())?;
        let path = crate::journal::path_inside(&root, Path::new("metadata.db"))
            .map_err(|e| e.to_string())?;
        if !path.is_file() {
            return Err(format!("No calibre metadata.db in {}", root.display()));
        }
        Self::read(&root, &path).map_err(|e| format!("Could not read {}: {e}", path.display()))
    }

    fn read(root: &Path, path: &Path) -> crate::Result<Self> {
        let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let tx = db.transaction()?;
        let mut books = BTreeMap::new();
        {
            let mut stmt = tx.prepare(
                "SELECT b.id, b.title, b.path, s.name, coalesce(strftime('%Y-%m-%dT%H:%M:%SZ', b.last_modified), strftime('%Y-%m-%dT%H:%M:%SZ', b.timestamp), '0001-01-01T00:00:00Z') FROM books b
                LEFT JOIN books_series_link l ON l.book=b.id LEFT JOIN series s ON s.id=l.series",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let id = r.get(0)?;
                books.insert(
                    id,
                    Book {
                        id,
                        title: r.get(1)?,
                        directory: PathBuf::from(r.get::<_, String>(2)?),
                        series: r.get(3)?,
                        modified: r.get(4)?,
                        authors: Vec::new(),
                        tags: Vec::new(),
                        formats: Vec::new(),
                        search: String::new(),
                        extra: BTreeMap::new(),
                    },
                );
            }
        }
        for (sql, authors) in [
            (
                "SELECT l.book, a.name FROM books_authors_link l JOIN authors a ON a.id=l.author ORDER BY l.id",
                true,
            ),
            (
                "SELECT l.book, t.name FROM books_tags_link l JOIN tags t ON t.id=l.tag ORDER BY t.name COLLATE NOCASE",
                false,
            ),
        ] {
            let mut stmt = tx.prepare(sql)?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                if let Some(book) = books.get_mut(&r.get::<_, i64>(0)?) {
                    let value: String = r.get(1)?;
                    if authors {
                        book.authors.push(value.replace('|', ","));
                    } else {
                        book.tags.push(value);
                    }
                }
            }
        }
        {
            let mut stmt =
                tx.prepare("SELECT book, format, name FROM data ORDER BY format COLLATE NOCASE")?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                if let Some(book) = books.get_mut(&r.get::<_, i64>(0)?) {
                    book.formats.push(Format {
                        name: r.get(1)?,
                        stem: r.get(2)?,
                    });
                }
            }
        }
        let mut extra=vec![
            ("publisher".to_string(),"SELECT l.book,p.name FROM books_publishers_link l JOIN publishers p ON l.publisher=p.id".to_string()),
            ("languages".into(),"SELECT l.book,p.lang_code FROM books_languages_link l JOIN languages p ON l.lang_code=p.id ORDER BY l.item_order".into()),
            ("identifiers".into(),"SELECT book,type || ':' || val FROM identifiers".into()),
            ("isbn".into(),"SELECT book,val FROM identifiers WHERE type='isbn'".into()),
            ("rating".into(),"SELECT l.book,cast(r.rating/2.0 AS TEXT) FROM books_ratings_link l JOIN ratings r ON l.rating=r.id".into()),
            ("comments".into(),"SELECT book,text FROM comments".into()),
            ("pubdate".into(),"SELECT id,pubdate FROM books WHERE pubdate IS NOT NULL".into()),
            ("date".into(),"SELECT id,timestamp FROM books WHERE timestamp IS NOT NULL".into()),
            ("author_sort".into(),"SELECT id,author_sort FROM books WHERE author_sort IS NOT NULL".into()),
            ("cover".into(),"SELECT id,'yes' FROM books WHERE has_cover=1".into()),
        ];
        for c in crate::custom::columns(&tx)? {
            let sql = c.search_rows_sql();
            extra.push((c.key, sql));
        }
        for (key, sql) in extra {
            let mut stmt = tx.prepare(&sql)?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                if let Some(b) = books.get_mut(&row.get::<_, i64>(0)?) {
                    let value = row.get::<_, String>(1)?;
                    if !value.is_empty() {
                        b.extra.entry(key.clone()).or_default().push(value);
                    }
                }
            }
        }
        let saved_searches = crate::saved::read(&tx)?;
        tx.commit()?;
        let mut books: Vec<_> = books.into_values().collect();
        for b in &mut books {
            b.search = format!(
                "{} {} {} {} {} {}",
                b.title,
                b.authors.join(" "),
                b.tags.join(" "),
                b.series.as_deref().unwrap_or_default(),
                b.formats
                    .iter()
                    .map(|f| f.name.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
                b.extra
                    .values()
                    .flat_map(|v| v.iter().map(String::as_str))
                    .collect::<Vec<_>>()
                    .join(" ")
            )
            .to_lowercase();
        }
        books.sort_by_cached_key(|b| b.title.to_lowercase());
        Ok(Self {
            root: root.to_owned(),
            books,
            saved_searches,
        })
    }
}
