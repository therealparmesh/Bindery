//! A read-only snapshot of calibre's existing catalogue. All writes use calibredb.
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
    pub formats: Vec<Format>,
    directory: PathBuf,
    search: String,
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
        let path = root.join(&self.directory).join("cover.jpg");
        path.is_file().then_some(path)
    }

    pub fn matches(&self, query: &str) -> bool {
        query
            .split_whitespace()
            .all(|word| self.search.contains(word))
    }

    pub fn file(&self, root: &Path, format: &Format) -> io::Result<PathBuf> {
        let ext = format.name.to_lowercase();
        let file = format!("{}.{ext}", format.stem);
        if !self
            .directory
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
            || Path::new(&file).file_name() != Some(file.as_ref())
            || ext.contains(['/', '\\'])
        {
            return Err(io::Error::other("Invalid format path in catalogue"));
        }
        let dir = root.join(&self.directory);
        let path = dir.join(file);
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
                && entry.path().is_file()
            {
                return Ok(entry.path());
            }
        }
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("Missing {} file for {}", format.name, self.title),
        ))
    }
}

#[derive(Debug)]
pub struct Library {
    pub root: PathBuf,
    pub books: Vec<Book>,
}

impl Library {
    pub fn open(root: &Path) -> Result<Self, String> {
        let root = root.canonicalize().map_err(|e| e.to_string())?;
        let path = root.join("metadata.db");
        if !path.is_file() {
            return Err(format!("No calibre metadata.db in {}", root.display()));
        }
        Self::read(&root, &path).map_err(|e| format!("Could not read {}: {e}", path.display()))
    }

    fn read(root: &Path, path: &Path) -> rusqlite::Result<Self> {
        let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let tx = db.transaction()?;
        let mut books = BTreeMap::new();
        {
            let mut stmt = tx.prepare(
                "SELECT b.id, b.title, b.path, s.name FROM books b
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
                        authors: Vec::new(),
                        tags: Vec::new(),
                        formats: Vec::new(),
                        search: String::new(),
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
        tx.commit()?;
        let mut books: Vec<_> = books.into_values().collect();
        for b in &mut books {
            b.search = format!(
                "{} {} {} {} {}",
                b.title,
                b.authors.join(" "),
                b.tags.join(" "),
                b.series.as_deref().unwrap_or_default(),
                b.formats
                    .iter()
                    .map(|f| f.name.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            )
            .to_lowercase();
        }
        books.sort_by_cached_key(|b| b.title.to_lowercase());
        Ok(Self {
            root: root.to_owned(),
            books,
        })
    }
}
