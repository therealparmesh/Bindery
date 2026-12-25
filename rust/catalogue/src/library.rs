//! A consistent read-only snapshot of a calibre library.

use rusqlite::OptionalExtension;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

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
    pub extra: BTreeMap<String, Vec<String>>,
}

impl Book {
    pub fn cover(&self, root: &Path) -> Option<PathBuf> {
        let dir = crate::journal::path_inside(root, &self.directory).ok()?;
        let path = crate::journal::path_inside(&dir, Path::new("cover.jpg")).ok()?;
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
    let dir = crate::journal::path_inside(root, directory).map_err(io::Error::other)?;
    existing_format(&dir, title, format)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("Missing {} file for {}", format.name, title),
        )
    })
}

/// Resolve a format in a validated book directory or its staged copy.
pub(crate) fn existing_format(
    dir: &Path,
    title: &str,
    format: &Format,
) -> io::Result<Option<PathBuf>> {
    let ext = format.name.to_lowercase();
    let file = format!("{}.{ext}", format.stem);
    if Path::new(&file).file_name() != Some(file.as_ref()) || ext.contains(['/', '\\']) {
        return Err(io::Error::other("Invalid format path in catalogue"));
    }
    let path = crate::journal::path_inside(dir, Path::new(&file)).map_err(io::Error::other)?;
    if path.is_file() {
        return Ok(Some(path));
    }
    // A synced copy can differ in case or basename. Never let directory
    // iteration order decide which of several files a removal will trash.
    let mut candidates = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if crate::config::file_manager_metadata(&name)
            || name.eq_ignore_ascii_case("cover.jpg")
            || name.eq_ignore_ascii_case("metadata.opf")
            || !Path::new(&name)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case(&ext))
            || !entry.file_type()?.is_file()
        {
            continue;
        }
        candidates.push(name);
    }
    if candidates.iter().any(|n| n.eq_ignore_ascii_case(&file)) {
        candidates.retain(|n| n.eq_ignore_ascii_case(&file));
    }
    if candidates.len() > 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Multiple {} files for {title}. Restore the expected filename {file}.",
                format.name
            ),
        ));
    }
    Ok(candidates.first().map(|name| dir.join(name)))
}

#[derive(Debug, Clone)]
pub struct CustomColumnSummary {
    pub key: String,
    pub name: String,
    pub kind: String,
    pub multiple: bool,
    pub editable: bool,
    pub separator: String,
    pub enum_values: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Categories {
    pub authors: Vec<(String, usize)>,
    pub series: Vec<(String, usize)>,
    pub tags: Vec<(String, usize)>,
    pub publishers: Vec<(String, usize)>,
    pub formats: Vec<(String, usize)>,
    pub languages: Vec<(String, usize)>,
    pub ratings: Vec<(String, usize)>,
    pub custom: BTreeMap<String, Vec<(String, usize)>>,
}

#[derive(Debug)]
pub struct Library {
    pub root: PathBuf,
    pub books: Vec<Book>,
    search_fields: crate::search::Fields,
    pub saved_searches: crate::saved::Searches,
    pub virtual_libraries: crate::saved::Searches,
    pub custom_columns: Vec<CustomColumnSummary>,
}

impl Library {
    pub fn search(&self, query: &str) -> crate::search::Search {
        self.search_checked(query)
            .unwrap_or(crate::search::Search::None)
    }
    pub fn search_checked(&self, query: &str) -> Result<crate::search::Search, String> {
        crate::search::Search::checked(query, &self.search_fields, &self.saved_searches)
    }

    /// Match stock calibre's `get_next_series_num_for`: `floor(max_index) + 1.0`, or `1.0` if new.
    pub fn next_series_index(&self, series: &str) -> f64 {
        let needle = series.trim().to_lowercase();
        if needle.is_empty() {
            return 1.0;
        }
        let mut max_idx: Option<f64> = None;
        for book in &self.books {
            if let Some(s) = &book.series
                && s.to_lowercase() == needle
            {
                let val = book
                    .extra
                    .get("series_index")
                    .and_then(|v| v.first())
                    .and_then(|s| s.parse::<f64>().ok())
                    .filter(|v| v.is_finite())
                    .unwrap_or(1.0);
                max_idx = Some(max_idx.map_or(val, |cur| cur.max(val)));
            }
        }
        match max_idx {
            Some(m) => m.floor() + 1.0,
            None => 1.0,
        }
    }

    /// Collect sorted `(value, book_count)` categories across the given book indices (Tag Browser).
    pub fn categories(&self, indices: &[usize]) -> Categories {
        let mut authors = BTreeMap::<String, usize>::new();
        let mut series = BTreeMap::<String, usize>::new();
        let mut tags = BTreeMap::<String, usize>::new();
        let mut publishers = BTreeMap::<String, usize>::new();
        let mut formats = BTreeMap::<String, usize>::new();
        let mut languages = BTreeMap::<String, usize>::new();
        let mut ratings = BTreeMap::<String, usize>::new();
        let mut custom = BTreeMap::<String, BTreeMap<String, usize>>::new();

        for &i in indices {
            let Some(book) = self.books.get(i) else {
                continue;
            };
            for a in &book.authors {
                if !a.is_empty() {
                    *authors.entry(a.clone()).or_default() += 1;
                }
            }
            if let Some(s) = &book.series
                && !s.is_empty()
            {
                *series.entry(s.clone()).or_default() += 1;
            }
            for t in &book.tags {
                if !t.is_empty() {
                    *tags.entry(t.clone()).or_default() += 1;
                }
            }
            if let Some(pubs) = book.extra.get("publisher") {
                for p in pubs {
                    if !p.is_empty() {
                        *publishers.entry(p.clone()).or_default() += 1;
                    }
                }
            }
            for f in &book.formats {
                if !f.name.is_empty() {
                    *formats.entry(f.name.clone()).or_default() += 1;
                }
            }
            if let Some(langs) = book.extra.get("languages") {
                for l in langs {
                    if !l.is_empty() {
                        *languages.entry(l.clone()).or_default() += 1;
                    }
                }
            }
            if let Some(r) = book
                .extra
                .get("rating")
                .and_then(|v| v.first())
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|&v| v > 0.0)
            {
                let stars = (r.round() as usize).clamp(1, 5);
                *ratings.entry(stars.to_string()).or_default() += 1;
            }
            for col in &self.custom_columns {
                if let Some(vals) = book.extra.get(&col.key) {
                    let entry = custom.entry(col.key.clone()).or_default();
                    for v in vals {
                        if !v.is_empty() {
                            *entry.entry(v.clone()).or_default() += 1;
                        }
                    }
                }
            }
        }

        let sort_ci = |map: BTreeMap<String, usize>| -> Vec<(String, usize)> {
            let mut items: Vec<_> = map.into_iter().collect();
            items.sort_by(|(a, _), (b, _)| a.to_lowercase().cmp(&b.to_lowercase()).then(a.cmp(b)));
            items
        };
        let mut rating_items: Vec<_> = ratings.into_iter().collect();
        rating_items.sort_by(|(a, _), (b, _)| b.cmp(a));

        Categories {
            authors: sort_ci(authors),
            series: sort_ci(series),
            tags: sort_ci(tags),
            publishers: sort_ci(publishers),
            formats: sort_ci(formats),
            languages: sort_ci(languages),
            ratings: rating_items,
            custom: custom.into_iter().map(|(k, m)| (k, sort_ci(m))).collect(),
        }
    }

    /// Return sorted unique existing values in this library for autocomplete pickers.
    pub fn completion_values(&self, field: &str) -> Vec<String> {
        let mut unique = std::collections::BTreeSet::<String>::new();
        match field {
            "authors" => {
                for book in &self.books {
                    for a in &book.authors {
                        if !a.is_empty() {
                            unique.insert(a.clone());
                        }
                    }
                }
            }
            "series" => {
                for book in &self.books {
                    if let Some(s) = &book.series
                        && !s.is_empty()
                    {
                        unique.insert(s.clone());
                    }
                }
            }
            "tags" => {
                for book in &self.books {
                    for t in &book.tags {
                        if !t.is_empty() {
                            unique.insert(t.clone());
                        }
                    }
                }
            }
            "publisher" | "languages" => {
                for book in &self.books {
                    if let Some(vals) = book.extra.get(field) {
                        for v in vals {
                            if !v.is_empty() {
                                unique.insert(v.clone());
                            }
                        }
                    }
                }
            }
            k if k.starts_with('#') && self.custom_columns.iter().any(|c| c.key == k) => {
                for book in &self.books {
                    if let Some(vals) = book.extra.get(k) {
                        for v in vals {
                            if !v.is_empty() {
                                unique.insert(v.clone());
                            }
                        }
                    }
                }
            }
            _ => return Vec::new(),
        }
        let mut items: Vec<_> = unique.into_iter().collect();
        items.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()).then(a.cmp(b)));
        items
    }
    pub fn open(root: &Path) -> Result<Self, String> {
        let root = root.canonicalize().map_err(|e| e.to_string())?;
        crate::journal::recover(&root).map_err(|e| e.to_string())?;
        let path = crate::journal::path_inside(&root, Path::new("metadata.db"))
            .map_err(|e| e.to_string())?;
        if !path.is_file() {
            return Err(format!("No calibre metadata.db in {}", root.display()));
        }
        Self::read(&root, true).map_err(|e| format!("Could not read {}: {e}", path.display()))
    }

    pub(crate) fn read(root: &Path, calculate: bool) -> crate::Result<Self> {
        let mut db = crate::connect_read(root)?;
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
            ("size".to_string(),"SELECT book, CAST(MAX(uncompressed_size) AS TEXT) FROM data GROUP BY book".to_string()),
            ("series_index".into(),"SELECT id, CAST(series_index AS TEXT) FROM books".into()),
            ("title_sort".into(),"SELECT id,sort FROM books WHERE sort IS NOT NULL".into()),
            ("uuid".into(),"SELECT id,uuid FROM books WHERE uuid IS NOT NULL".into()),
            ("pages".into(),"SELECT book,cast(pages as text) FROM books_pages_link WHERE pages > 0".into()),
            ("publisher".to_string(),"SELECT l.book,p.name FROM books_publishers_link l JOIN publishers p ON l.publisher=p.id".to_string()),
            ("languages".into(),"SELECT l.book,p.lang_code FROM books_languages_link l JOIN languages p ON l.lang_code=p.id ORDER BY l.item_order".into()),
            ("identifiers".into(),"SELECT book,lower(type) || ':' || val FROM identifiers".into()),
            ("isbn".into(),"SELECT book,val FROM identifiers WHERE type='isbn'".into()),
            ("rating".into(),"SELECT l.book,cast(r.rating/2.0 AS TEXT) FROM books_ratings_link l JOIN ratings r ON l.rating=r.id".into()),
            ("comments".into(),"SELECT book,text FROM comments".into()),
            ("pubdate".into(),"SELECT id,pubdate FROM books WHERE pubdate IS NOT NULL".into()),
            ("date".into(),"SELECT id,timestamp FROM books WHERE timestamp IS NOT NULL".into()),
            ("author_sort".into(),"SELECT id,author_sort FROM books WHERE author_sort IS NOT NULL".into()),
            ("cover".into(),"SELECT id,'yes' FROM books WHERE has_cover=1".into()),
        ];
        if tx
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type='table' AND name='annotations'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .is_some()
        {
            extra.push((
                "annotations".into(),
                format!(
                    "SELECT book, searchable_text FROM annotations WHERE searchable_text <> '' AND {} AND {}",
                    crate::annotations::STANDARD_ANNOT_TYPES_SQL,
                    crate::annotations::ACTIVE_ANNOT_SQL
                ),
            ));
        }
        let columns = crate::custom::columns(&tx)?;
        let mut search_fields = crate::search::Fields::load(&tx, &columns)?;
        for c in &columns {
            if c.kind == "composite" {
                continue;
            }
            if let Some(sql) = c.index_rows_sql() {
                extra.push((format!("{}_index", c.key), sql));
            }
            extra.push((c.key.clone(), c.search_rows_sql()));
        }
        for (key, sql) in extra {
            let mut stmt = tx.prepare(&sql)?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                if let Some(b) = books.get_mut(&row.get::<_, i64>(0)?)
                    && let Some(value) = row.get::<_, Option<String>>(1)?
                    && !value.is_empty()
                {
                    b.extra.entry(key.clone()).or_default().push(value);
                }
            }
        }
        let stored = crate::template::Stored::read(&tx)?;
        search_fields.set_stored(stored.clone());
        let saved_searches = crate::saved::read(&tx)?;
        let virtual_libraries = crate::saved::read_virtual_libraries(&tx)?;
        let custom_columns = columns
            .iter()
            .map(|c| CustomColumnSummary {
                key: c.key.clone(),
                name: c.name.clone(),
                kind: c.kind.clone(),
                multiple: c.multiple,
                editable: c.editable,
                separator: c.separator().to_owned(),
                enum_values: c.display["enum_values"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_owned)
                    .collect(),
            })
            .collect();
        tx.commit()?;
        let mut books: Vec<_> = books.into_values().collect();
        let mut orders = BTreeMap::new();
        for book in &mut books {
            if let Some(series) = &book.series {
                let language = book.extra.get("languages").and_then(|v| v.first()).cloned();
                let order = orders.entry(language.clone()).or_insert_with(|| {
                    crate::title_order::TitleOrder::for_language(language.as_deref())
                });
                book.extra
                    .insert("series_sort".into(), vec![order.sort(series)]);
            }
            if calculate {
                crate::composite::book_fields(book, &columns, &stored);
            }
        }
        books.sort_by_cached_key(|b| b.title.to_lowercase());
        Ok(Self {
            root: root.to_owned(),
            books,
            saved_searches,
            virtual_libraries,
            custom_columns,
            search_fields,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn book_cover_rejects_empty_and_escaping_directories() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        let book_dir = root.join("Author").join("Title (1)");
        fs::create_dir_all(&book_dir).unwrap();
        fs::write(root.join("cover.jpg"), b"root-cover").unwrap();
        fs::write(book_dir.join("cover.jpg"), b"book-cover").unwrap();

        let make = |directory: PathBuf| Book {
            id: 1,
            title: "Title".into(),
            authors: vec!["Author".into()],
            tags: Vec::new(),
            series: None,
            modified: String::new(),
            formats: Vec::new(),
            directory,
            extra: BTreeMap::new(),
        };

        assert!(make(PathBuf::new()).cover(&root).is_none());
        assert!(make(PathBuf::from("../Lib")).cover(&root).is_none());
        assert_eq!(
            make(PathBuf::from("Author/Title (1)")).cover(&root),
            Some(book_dir.join("cover.jpg"))
        );
    }

    #[test]
    fn library_open_lowercases_mixed_case_identifier_types() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        fs::write(&src, b"body").unwrap();
        let id = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Book".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
        )
        .unwrap();

        {
            let db = crate::connect(&root).unwrap();
            db.execute(
                "INSERT INTO identifiers(book, type, val) VALUES (?1, 'DOI', '10.1234/abc'), (?1, 'ISBN', '9780140449136')",
                [id],
            )
            .unwrap();
        }

        let lib = Library::open(&root).unwrap();
        let ids = lib.books[0]
            .extra
            .get("identifiers")
            .expect("identifiers should be populated");
        assert!(ids.iter().any(|v| v == "doi:10.1234/abc"), "{ids:?}");
        assert!(ids.iter().any(|v| v == "isbn:9780140449136"), "{ids:?}");
        assert!(
            !ids.iter()
                .any(|v| v.starts_with("DOI:") || v.starts_with("ISBN:"))
        );
    }
}
