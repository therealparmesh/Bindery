//! A consistent read-only snapshot of a calibre library.

use rusqlite::{Connection, OptionalExtension};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Valid Calibre 9.21 category hierarchy separators (`calibre.db.categories.HIERARCHY_SEPARATORS`).
const HIERARCHY_SEPARATORS: &[&str] = &[".", "/", " / ", ">", " > ", "|", " | "];

const PAGE_COUNT_ALGORITHM: i64 = 4;
const CHARS_PER_LINE: usize = 70;
const LINES_PER_PAGE: usize = 36;
const CHARS_PER_PAGE: usize = CHARS_PER_LINE * LINES_PER_PAGE;

pub(crate) fn read_prefs_backup(root: &Path) -> Option<serde_json::Value> {
    let bytes = fs::read(root.join("metadata_db_prefs_backup.json")).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub(crate) fn load_db_pref<T: serde::de::DeserializeOwned>(
    db: &Connection,
    backup: Option<&serde_json::Value>,
    key: &str,
) -> crate::Result<Option<T>> {
    let val: Option<String> = db
        .query_row("SELECT val FROM preferences WHERE key = ?1", [key], |r| {
            r.get(0)
        })
        .optional()?;
    if let Some(raw) = val {
        return Ok(serde_json::from_str(&raw).ok());
    }
    if let Some(entry) = backup.and_then(|b| b.get(key)) {
        return Ok(serde_json::from_value(entry.clone()).ok());
    }
    Ok(None)
}

pub(crate) type UserCategories = BTreeMap<String, Vec<(String, String, u32)>>;

pub(crate) fn load_user_categories(
    db: &Connection,
    backup: Option<&serde_json::Value>,
) -> crate::Result<UserCategories> {
    let raw: Option<serde_json::Value> = load_db_pref(db, backup, "user_categories")?;
    let mut out = BTreeMap::new();
    let Some(serde_json::Value::Object(map)) = raw else {
        return Ok(out);
    };
    for (cat_name, val) in map {
        let Some(entries) = val.as_array() else {
            continue;
        };
        let mut parsed = Vec::with_capacity(entries.len());
        for entry in entries {
            let Some(tuple) = entry.as_array() else {
                continue;
            };
            if tuple.len() < 2 {
                continue;
            }
            let Some(item_val) = tuple[0].as_str() else {
                continue;
            };
            let Some(col_name) = tuple[1].as_str() else {
                continue;
            };
            // Calibre `db/categories.py` ignores element 2's type (legacy libraries can have
            // `null`, float, `-1`, bool, or 2-element tuples); coerce non-uint values to `0`.
            let ign = tuple
                .get(2)
                .and_then(|v| v.as_u64())
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(0);
            parsed.push((item_val.to_owned(), col_name.to_owned(), ign));
        }
        out.insert(cat_name, parsed);
    }
    Ok(out)
}

pub(crate) fn load_hierarchy_separators(
    db: &Connection,
    backup: Option<&serde_json::Value>,
) -> crate::Result<HashMap<String, String>> {
    let using: BTreeSet<String> =
        load_db_pref::<Vec<String>>(db, backup, "categories_using_hierarchy")?
            .unwrap_or_default()
            .into_iter()
            .map(|c| c.to_lowercase())
            .collect();
    let raw: HashMap<String, String> =
        load_db_pref(db, backup, "categories_hierarchy_separators")?.unwrap_or_default();
    Ok(raw
        .into_iter()
        .map(|(k, v)| (k.to_lowercase(), v))
        .filter(|(k, v)| using.contains(k) && HIERARCHY_SEPARATORS.contains(&v.as_str()))
        .collect())
}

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
    pub composite_sort: Option<String>,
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
    /// Exact sort keys used to order `authors` and `is_names` custom columns when
    /// `categories_sort_authors_by_name` is `false` (keyed by field -> display value -> sort key).
    /// Empty for fields sorted by their display value.
    pub sort_keys: BTreeMap<String, HashMap<String, String>>,
}

impl Categories {
    /// Return the exact sort key used when ordering `(field, value)` in this snapshot,
    /// falling back to `value` for fields sorted by display name.
    pub fn sort_key<'a>(&'a self, field: &str, value: &'a str) -> &'a str {
        self.sort_keys
            .get(field)
            .and_then(|map| map.get(value))
            .map_or(value, String::as_str)
    }
}

#[derive(Debug)]
pub struct Library {
    pub root: PathBuf,
    pub books: Vec<Book>,
    search_fields: crate::search::Fields,
    pub saved_searches: crate::saved::Searches,
    pub virtual_libraries: crate::saved::Searches,
    pub custom_columns: Vec<CustomColumnSummary>,
    pub categories_using_hierarchy: Vec<String>,
    pub categories_hierarchy_separators: HashMap<String, String>,
    pub user_categories: BTreeMap<String, Vec<(String, String, u32)>>,
    pub grouped_search_make_user_categories: Vec<String>,
    /// Per-library `tag_browser_dont_collapse` list from `metadata.db` (`db.prefs`).
    /// `None` means the preference is unset for this library (fall back to `gui.json`).
    /// `Some(vec![])` means an explicit empty override in `metadata.db`.
    pub tag_browser_dont_collapse: Option<Vec<String>>,
    author_sorts: HashMap<String, String>,
    pub(crate) is_names_columns: BTreeSet<String>,
    category_custom_columns: BTreeSet<String>,
}

impl Library {
    pub fn search(&self, query: &str) -> crate::search::Search {
        self.search_checked(query)
            .unwrap_or(crate::search::Search::None)
    }
    pub fn search_checked(&self, query: &str) -> Result<crate::search::Search, String> {
        crate::search::Search::checked(query, &self.search_fields, &self.saved_searches)
    }

    /// Return whether a custom column lookup key (e.g. `#genre`) is a Tag Browser category
    /// matching Calibre 9.21's `is_category == True` rule.
    pub fn is_category_column(&self, key: &str) -> bool {
        self.category_custom_columns.contains(key)
    }

    /// Compute the next series index honoring Calibre's `series_index_auto_increment` tweak.
    pub fn next_series_index(&self, series: &str) -> f64 {
        let needle = series.trim().to_lowercase();
        let tweak = crate::metadata::series_index_tweak();
        if needle.is_empty() {
            return crate::metadata::compute_next_series_index(&[], &tweak);
        }
        let mut existing = Vec::new();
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
                existing.push(val);
            }
        }
        crate::metadata::compute_next_series_index(&existing, &tweak)
    }

    /// Return the configured hierarchy separator for `field` (defaulting to `"."`).
    pub fn hierarchy_separator(&self, field: &str) -> &str {
        if !self.is_hierarchical(field) {
            return ".";
        }
        self.categories_hierarchy_separators
            .get(&field.to_lowercase())
            .map_or(".", String::as_str)
    }

    /// Return whether `field` is enabled in `categories_using_hierarchy`.
    /// Calibre always treats `user_categories` as hierarchical on `.`.
    pub fn is_hierarchical(&self, field: &str) -> bool {
        let lower = field.to_lowercase();
        lower == "user_categories"
            || self
                .categories_using_hierarchy
                .iter()
                .any(|c| c.to_lowercase() == lower)
    }

    /// Return whether custom column `key` has `display.is_names = true`.
    pub fn is_names_column(&self, key: &str) -> bool {
        self.is_names_columns.contains(key)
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
                .filter(|&v| v >= 1.0)
            {
                let stars = (r.floor() as usize).clamp(1, 5);
                *ratings.entry(stars.to_string()).or_default() += 1;
            }
            for col in &self.custom_columns {
                if !self.category_custom_columns.contains(&col.key) {
                    continue;
                }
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
        let sort_authors_by_name = crate::preferences::read_tweaks()
            .get("categories_sort_authors_by_name")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let author_order = (!sort_authors_by_name).then(crate::author_order::AuthorOrder::load);
        let mut sort_keys: BTreeMap<String, HashMap<String, String>> = BTreeMap::new();
        let sorted_authors = if let Some(ref rules) = author_order {
            let mut author_map = HashMap::with_capacity(authors.len());
            for name in authors.keys() {
                let sort = self
                    .author_sorts
                    .get(name)
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .unwrap_or_else(|| rules.sort(name));
                author_map.insert(name.clone(), sort);
            }
            let mut items: Vec<_> = authors.into_iter().collect();
            items.sort_by_cached_key(|(name, _)| {
                (
                    author_map[name].to_lowercase(),
                    name.to_lowercase(),
                    name.clone(),
                )
            });
            if !author_map.is_empty() {
                sort_keys.insert("authors".to_owned(), author_map);
            }
            items
        } else {
            sort_ci(authors)
        };
        let mut rating_items: Vec<_> = ratings.into_iter().collect();
        rating_items.sort_by(|(a, _), (b, _)| b.cmp(a));

        let rating_custom_keys: std::collections::HashSet<&str> = self
            .custom_columns
            .iter()
            .filter(|c| c.kind == "rating")
            .map(|c| c.key.as_str())
            .collect();

        let sorted_custom: BTreeMap<String, Vec<(String, usize)>> = custom
            .into_iter()
            .map(|(k, m)| {
                let sorted = if rating_custom_keys.contains(k.as_str()) {
                    let mut items: Vec<_> = m.into_iter().collect();
                    items.sort_by(|(a, _), (b, _)| {
                        b.parse::<i64>()
                            .unwrap_or(0)
                            .cmp(&a.parse::<i64>().unwrap_or(0))
                            .then_with(|| b.cmp(a))
                    });
                    items
                } else if let Some(ref rules) = author_order
                    && self.is_names_columns.contains(&k)
                {
                    let mut col_map = HashMap::with_capacity(m.len());
                    for name in m.keys() {
                        col_map.insert(name.clone(), rules.sort(name));
                    }
                    let mut items: Vec<_> = m.into_iter().collect();
                    items.sort_by_cached_key(|(name, _)| {
                        (
                            col_map[name].to_lowercase(),
                            name.to_lowercase(),
                            name.clone(),
                        )
                    });
                    if !col_map.is_empty() {
                        sort_keys.insert(k.clone(), col_map);
                    }
                    items
                } else {
                    sort_ci(m)
                };
                (k, sorted)
            })
            .collect();

        Categories {
            authors: sorted_authors,
            series: sort_ci(series),
            tags: sort_ci(tags),
            publishers: sort_ci(publishers),
            formats: sort_ci(formats),
            languages: sort_ci(languages),
            ratings: rating_items,
            custom: sorted_custom,
            sort_keys,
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
        let library = Self::read_from_conn(&tx, root, calculate)?;
        tx.commit()?;
        Ok(library)
    }

    pub(crate) fn read_from_conn(
        tx: &rusqlite::Connection,
        root: &Path,
        calculate: bool,
    ) -> crate::Result<Self> {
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
            ("pages".into(),"SELECT book,cast(pages as text) FROM books_pages_link".into()),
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
        if tx.table_exists(None, "annotations")? {
            extra.push((
                "annotations".into(),
                format!(
                    "SELECT book, searchable_text FROM annotations WHERE searchable_text <> '' AND {} AND {}",
                    crate::annotations::STANDARD_ANNOT_TYPES_SQL,
                    crate::annotations::ACTIVE_ANNOT_SQL
                ),
            ));
            extra.push((
                "annotation_count".into(),
                format!(
                    "SELECT book, CAST(COUNT(*) AS TEXT) FROM annotations WHERE {} AND {} GROUP BY book",
                    crate::annotations::STANDARD_ANNOT_TYPES_SQL,
                    crate::annotations::ACTIVE_ANNOT_SQL
                ),
            ));
        }
        let columns = crate::custom::columns(tx)?;
        let mut search_fields = crate::search::Fields::load(tx, &columns)?;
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
        let mut author_sorts = HashMap::new();
        {
            let mut stmt = tx.prepare("SELECT name, sort FROM authors")?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let name: String = r.get(0)?;
                let sort: Option<String> = r.get(1)?;
                if let Some(s) = sort.filter(|s| !s.is_empty()) {
                    author_sorts.insert(name.replace('|', ","), s);
                }
            }
        }
        let backup = read_prefs_backup(root);
        let categories_using_hierarchy: Vec<String> =
            load_db_pref(tx, backup.as_ref(), "categories_using_hierarchy")?.unwrap_or_default();
        let categories_hierarchy_separators = load_hierarchy_separators(tx, backup.as_ref())?;
        let user_categories = load_user_categories(tx, backup.as_ref())?;
        let grouped_search_make_user_categories: Vec<String> =
            load_db_pref(tx, backup.as_ref(), "grouped_search_make_user_categories")?
                .unwrap_or_default();
        let tag_browser_dont_collapse: Option<Vec<String>> =
            load_db_pref::<Vec<serde_json::Value>>(
                tx,
                backup.as_ref(),
                "tag_browser_dont_collapse",
            )?
            .map(|arr| {
                arr.into_iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            });
        let stored = crate::template::Stored::read(tx)?;
        search_fields.set_stored(stored.clone());
        let saved_searches = crate::saved::read_with_backup(tx, backup.as_ref())?;
        let virtual_libraries =
            crate::saved::read_virtual_libraries_with_backup(tx, backup.as_ref())?;
        let is_names_columns: BTreeSet<String> = columns
            .iter()
            .filter(|c| c.display["is_names"] == true)
            .map(|c| c.key.clone())
            .collect();
        let category_custom_columns: BTreeSet<String> = columns
            .iter()
            .filter(|c| {
                matches!(
                    c.kind.as_str(),
                    "text" | "series" | "enumeration" | "rating"
                ) || (c.kind == "composite" && c.display["make_category"] == true)
            })
            .map(|c| c.key.clone())
            .collect();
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
                composite_sort: c.display["composite_sort"].as_str().map(str::to_owned),
            })
            .collect();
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
        }
        if calculate {
            let batch_stored = stored.for_batch();
            crate::composite::book_fields_batch(&mut books, &columns, &batch_stored, Some(tx));
        }
        books.sort_by_cached_key(|b| b.title.to_lowercase());
        Ok(Self {
            root: root.to_owned(),
            books,
            saved_searches,
            virtual_libraries,
            custom_columns,
            categories_using_hierarchy,
            categories_hierarchy_separators,
            user_categories,
            grouped_search_make_user_categories,
            tag_browser_dont_collapse,
            author_sorts,
            is_names_columns,
            category_custom_columns,
            search_fields,
        })
    }
}

fn collapsed_char_count(s: &str) -> usize {
    let mut count = 0usize;
    let mut in_ws = false;
    let mut started = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if started {
                in_ws = true;
            }
        } else {
            if in_ws {
                count += 1;
                in_ws = false;
            }
            started = true;
            count += 1;
        }
    }
    count
}

fn estimate_pages_algorithm_4(path: &Path, format: &str) -> i64 {
    let ext = format.to_ascii_lowercase();
    if matches!(ext.as_str(), "pdf" | "cbz") {
        return match bindery_formats::pdf_or_cbz_page_count(path) {
            Some(n) => n as i64,
            None => -1,
        };
    }
    let Ok(text) = bindery_formats::searchable_text(path) else {
        return -1;
    };
    if matches!(ext.as_str(), "txt" | "text" | "md" | "markdown" | "textile") {
        let chars = collapsed_char_count(&text);
        return if chars == 0 {
            0
        } else {
            chars.div_ceil(CHARS_PER_PAGE).max(1) as i64
        };
    }
    let mut total_lines = 0usize;
    let mut total_chars = 0usize;
    for line in text.lines() {
        let chars = collapsed_char_count(line);
        if chars > 0 {
            total_chars += chars;
            total_lines += chars.div_ceil(CHARS_PER_LINE);
        }
    }
    if total_chars == 0 {
        0
    } else {
        total_lines.div_ceil(LINES_PER_PAGE).max(1) as i64
    }
}

fn write_page_scan_updates(
    root: &Path,
    updates: &[(i64, i64, String, i64)],
) -> crate::Result<usize> {
    crate::annotations::with_write_tx(root, |tx| {
        let mut exists_stmt = tx.prepare("SELECT EXISTS(SELECT 1 FROM books WHERE id = ?1)")?;
        let mut upsert_stmt = tx.prepare(
            "INSERT INTO books_pages_link(book, pages, algorithm, format, format_size, timestamp, needs_scan)
             VALUES(?1, ?2, ?3, ?4, ?5, strftime('%Y-%m-%d %H:%M:%f+00:00', 'now'), 0)
             ON CONFLICT(book) DO UPDATE SET
                 pages = excluded.pages,
                 algorithm = excluded.algorithm,
                 format = excluded.format,
                 format_size = excluded.format_size,
                 timestamp = excluded.timestamp,
                 needs_scan = 0",
        )?;
        let mut updated = 0usize;
        for (book_id, pages, format, format_size) in updates {
            let exists: bool = exists_stmt.query_row([book_id], |r| r.get(0))?;
            if !exists {
                continue;
            }
            updated += upsert_stmt.execute(rusqlite::params![
                book_id,
                pages,
                PAGE_COUNT_ALGORITHM,
                format,
                format_size
            ])?;
        }
        Ok(updated)
    })
}

/// Estimate and store page counts in `books_pages_link` for the requested book IDs
/// (or every book marked `needs_scan = 1` when `ids` is empty).
pub fn scan_pages(root: &Path, ids: &[i64]) -> crate::Result<usize> {
    let root = root.canonicalize()?;
    crate::journal::recover(&root)?;
    let input_order = crate::preferences::input_format_order();

    struct Candidate {
        format: String,
        format_size: i64,
        path: PathBuf,
    }
    struct Target {
        book_id: i64,
        candidates: Vec<Candidate>,
    }

    let targets: Vec<Target> = {
        let db = crate::connect_read(&root)?;
        let target_ids: Vec<i64> = if ids.is_empty() {
            let mut stmt =
                db.prepare("SELECT book FROM books_pages_link WHERE needs_scan = 1 ORDER BY book")?;
            stmt.query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?
        } else {
            ids.to_vec()
        };
        if target_ids.is_empty() {
            return Ok(0);
        }
        let mut book_stmt = db.prepare("SELECT title, path FROM books WHERE id = ?1")?;
        let mut fmt_stmt =
            db.prepare("SELECT format, name, uncompressed_size FROM data WHERE book = ?1")?;
        let mut out = Vec::with_capacity(target_ids.len());
        for book_id in target_ids {
            let Some((title, dir)) = book_stmt
                .query_row([book_id], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .optional()?
            else {
                continue;
            };
            let mut formats: Vec<(String, String, i64)> = fmt_stmt
                .query_map([book_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?;
            formats.sort_by_key(|(fmt, _, _)| {
                input_order
                    .iter()
                    .position(|p| p.eq_ignore_ascii_case(fmt))
                    .unwrap_or(usize::MAX)
            });
            let candidates = formats
                .into_iter()
                .filter_map(|(name, stem, size)| {
                    let fmt = Format {
                        name: name.clone(),
                        stem,
                    };
                    format_file(&root, Path::new(&dir), &title, &fmt)
                        .ok()
                        .map(|path| Candidate {
                            format: name,
                            format_size: size,
                            path,
                        })
                })
                .collect();
            out.push(Target {
                book_id,
                candidates,
            });
        }
        out
    };

    if targets.is_empty() {
        return Ok(0);
    }

    let mut updates: Vec<(i64, i64, String, i64)> = Vec::with_capacity(targets.len());
    for target in targets {
        if target.candidates.is_empty() {
            updates.push((target.book_id, 0, String::new(), 0));
            continue;
        }
        let mut chosen = (-1i64, String::new(), 0i64);
        for candidate in target.candidates {
            let pages = estimate_pages_algorithm_4(&candidate.path, &candidate.format);
            chosen = (pages, candidate.format, candidate.format_size);
            if pages >= 0 {
                break;
            }
        }
        updates.push((target.book_id, chosen.0, chosen.1, chosen.2));
    }

    write_page_scan_updates(&root, &updates)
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

    #[test]
    fn categories_sort_authors_by_sort_and_respects_tweak_and_loads_db_prefs() {
        if !crate::run_with_isolated_config(
            "library::tests::categories_sort_authors_by_sort_and_respects_tweak_and_loads_db_prefs",
            "BINDERY_LIB_CATS_CHILD",
        ) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        crate::custom::create(
            &root,
            "editors",
            "Editors",
            "text",
            true,
            serde_json::json!({"is_names": true}),
        )
        .unwrap();
        let src = dir.path().join("book.txt");
        fs::write(&src, b"body").unwrap();
        let id1 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Book 1".into(),
                authors: vec!["Zoe Adams".into()],
                fields: BTreeMap::from([("#editors".into(), "Zoe Adams".into())]),
                ..Default::default()
            },
        )
        .unwrap();
        let id2 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Book 2".into(),
                authors: vec!["Alan Zebra".into()],
                fields: BTreeMap::from([("#editors".into(), "Alan Zebra".into())]),
                ..Default::default()
            },
        )
        .unwrap();
        assert_ne!(id1, id2);

        // Seed preferences in metadata.db (no backup JSON) AND verify DB beats stale backup JSON.
        {
            let db = crate::connect(&root).unwrap();
            db.execute(
                "INSERT OR REPLACE INTO preferences(key, val) VALUES ('categories_using_hierarchy', '[\"tags\"]')",
                [],
            )
            .unwrap();
            db.execute(
                "INSERT OR REPLACE INTO preferences(key, val) VALUES ('categories_hierarchy_separators', '{\"tags\": \"/\", \"bad\": \"???\"}')",
                [],
            )
            .unwrap();
            db.execute(
                "INSERT OR REPLACE INTO preferences(key, val) VALUES ('user_categories', '{\"Favs\": [[\"SciFi\", \"tags\", 0]]}')",
                [],
            )
            .unwrap();
        }
        // Backup JSON has a stale value for `user_categories` (must lose to DB) and a fallback
        // for `grouped_search_make_user_categories` (absent in DB -> must fall back).
        fs::write(
            root.join("metadata_db_prefs_backup.json"),
            r#"{"user_categories":{"Stale":[]},"grouped_search_make_user_categories":["AllPeople"]}"#,
        )
        .unwrap();

        let lib = Library::open(&root).unwrap();
        assert!(lib.is_hierarchical("tags"));
        assert!(!lib.is_hierarchical("series"));
        assert_eq!(lib.hierarchy_separator("tags"), "/");
        assert_eq!(lib.hierarchy_separator("series"), ".");
        assert!(!lib.categories_hierarchy_separators.contains_key("bad"));
        assert!(lib.user_categories.contains_key("Favs"));
        assert!(!lib.user_categories.contains_key("Stale"));
        assert_eq!(
            lib.grouped_search_make_user_categories,
            vec!["AllPeople".to_owned()]
        );
        assert_eq!(lib.tag_browser_dont_collapse, None);

        // Verify per-library `tag_browser_dont_collapse` (both non-empty and explicit `[]` beating backup).
        {
            let db = crate::connect(&root).unwrap();
            db.execute(
                "INSERT OR REPLACE INTO preferences(key, val) VALUES ('tag_browser_dont_collapse', '[\"tags\", \"publishers\"]')",
                [],
            )
            .unwrap();
        }
        let lib_with_dc = Library::open(&root).unwrap();
        assert_eq!(
            lib_with_dc.tag_browser_dont_collapse,
            Some(vec!["tags".into(), "publishers".into()])
        );
        {
            let db = crate::connect(&root).unwrap();
            db.execute(
                "INSERT OR REPLACE INTO preferences(key, val) VALUES ('tag_browser_dont_collapse', '[]')",
                [],
            )
            .unwrap();
        }
        fs::write(
            root.join("metadata_db_prefs_backup.json"),
            r#"{"tag_browser_dont_collapse":["tags"]}"#,
        )
        .unwrap();
        let lib_empty_dc = Library::open(&root).unwrap();
        assert_eq!(lib_empty_dc.tag_browser_dont_collapse, Some(vec![]));

        let all: Vec<usize> = (0..lib.books.len()).collect();
        // Default: sort by author_sort ("Adams, Zoe" before "Zebra, Alan").
        let cats_default = lib.categories(&all);
        let author_names: Vec<&str> = cats_default
            .authors
            .iter()
            .map(|(n, _)| n.as_str())
            .collect();
        assert_eq!(author_names, vec!["Zoe Adams", "Alan Zebra"]);
        assert_eq!(cats_default.sort_key("authors", "Zoe Adams"), "Adams, Zoe");
        assert_eq!(
            cats_default.sort_key("authors", "Alan Zebra"),
            "Zebra, Alan"
        );
        let editor_names: Vec<&str> = cats_default
            .custom
            .get("#editors")
            .unwrap()
            .iter()
            .map(|(n, _)| n.as_str())
            .collect();
        assert_eq!(editor_names, vec!["Zoe Adams", "Alan Zebra"]);
        assert_eq!(cats_default.sort_key("#editors", "Zoe Adams"), "Adams, Zoe");
        assert_eq!(
            cats_default.sort_key("#editors", "Alan Zebra"),
            "Zebra, Alan"
        );
        // Non-name categories fall back to display value.
        assert_eq!(cats_default.sort_key("tags", "SciFi"), "SciFi");

        // With `categories_sort_authors_by_name = true`: sort by display name ("Alan Zebra" before "Zoe Adams").
        let cfg = crate::preferences::config_dir().unwrap();
        fs::create_dir_all(&cfg).unwrap();
        fs::write(
            cfg.join("tweaks.json"),
            r#"{"categories_sort_authors_by_name": true}"#,
        )
        .unwrap();
        let cats_by_name = lib.categories(&all);
        let author_names_by_name: Vec<&str> = cats_by_name
            .authors
            .iter()
            .map(|(n, _)| n.as_str())
            .collect();
        assert_eq!(author_names_by_name, vec!["Alan Zebra", "Zoe Adams"]);
        assert_eq!(cats_by_name.sort_key("authors", "Zoe Adams"), "Zoe Adams");
        assert!(cats_by_name.sort_keys.is_empty());
        let editor_names_by_name: Vec<&str> = cats_by_name
            .custom
            .get("#editors")
            .unwrap()
            .iter()
            .map(|(n, _)| n.as_str())
            .collect();
        assert_eq!(editor_names_by_name, vec!["Alan Zebra", "Zoe Adams"]);
        assert_eq!(cats_by_name.sort_key("#editors", "Zoe Adams"), "Zoe Adams");
    }

    #[test]
    fn scan_pages_falls_back_across_unreadable_formats_and_skips_deleted_books() {
        if !crate::run_with_isolated_config(
            "library::tests::scan_pages_falls_back_across_unreadable_formats_and_skips_deleted_books",
            "BINDERY_SCAN_PAGES_FALLBACK_CHILD",
        ) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();

        let bad_epub = dir.path().join("bad.epub");
        fs::write(&bad_epub, b"not a zip").unwrap();
        let bad_pdf = dir.path().join("bad.pdf");
        fs::write(&bad_pdf, b"not a pdf").unwrap();
        let good_txt = dir.path().join("good.txt");
        fs::write(&good_txt, "hello ".repeat(500)).unwrap();

        // Book 1 has corrupt EPUB (higher in input_format_order) + valid TXT.
        let id_fallback = crate::add(
            &root,
            &bad_epub,
            &crate::Import {
                title: "Fallback Book".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
        )
        .unwrap();
        crate::attach_format(&root, id_fallback, &good_txt, false).unwrap();

        // Book 2 has only corrupt EPUB + corrupt PDF -> should store -1.
        let id_corrupt = crate::add(
            &root,
            &bad_epub,
            &crate::Import {
                title: "Corrupt Book".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
        )
        .unwrap();
        crate::attach_format(&root, id_corrupt, &bad_pdf, false).unwrap();

        let scanned = scan_pages(&root, &[id_fallback, id_corrupt]).unwrap();
        assert_eq!(scanned, 2);

        let db = crate::connect_read(&root).unwrap();
        let (pages1, fmt1): (i64, String) = db
            .query_row(
                "SELECT pages, format FROM books_pages_link WHERE book = ?1",
                [id_fallback],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(
            pages1 > 0,
            "expected positive page count from TXT fallback, got {pages1}"
        );
        assert_eq!(fmt1, "TXT");

        let pages2: i64 = db
            .query_row(
                "SELECT pages FROM books_pages_link WHERE book = ?1",
                [id_corrupt],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(pages2, -1);
        drop(db);

        // Concurrent deletion between read pass and commit tx must not abort the batch.
        crate::remove(&root, id_corrupt).unwrap();
        let updated = write_page_scan_updates(
            &root,
            &[
                (id_corrupt, 12, "TXT".into(), 100),
                (id_fallback, 7, "TXT".into(), 3000),
            ],
        )
        .unwrap();
        assert_eq!(updated, 1);

        let db = crate::connect_read(&root).unwrap();
        let pages_after: i64 = db
            .query_row(
                "SELECT pages FROM books_pages_link WHERE book = ?1",
                [id_fallback],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(pages_after, 7);
    }

    #[test]
    fn categories_filter_non_category_custom_columns_and_handle_null_prefs_and_legacy_tuples() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        crate::custom::create(&root, "genre", "Genre", "text", true, serde_json::json!({}))
            .unwrap();
        crate::custom::create(
            &root,
            "notes",
            "Notes",
            "comments",
            false,
            serde_json::json!({}),
        )
        .unwrap();
        crate::custom::create(&root, "read", "Read", "bool", false, serde_json::json!({})).unwrap();
        crate::custom::create(&root, "count", "Count", "int", false, serde_json::json!({}))
            .unwrap();
        crate::custom::create(
            &root,
            "score",
            "Score",
            "float",
            false,
            serde_json::json!({}),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "when",
            "When",
            "datetime",
            false,
            serde_json::json!({}),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "comp_plain",
            "Comp Plain",
            "composite",
            false,
            serde_json::json!({"composite_template": "{title}"}),
        )
        .unwrap();
        crate::custom::create(
            &root,
            "comp_cat",
            "Comp Cat",
            "composite",
            false,
            serde_json::json!({"composite_template": "{title}", "make_category": true}),
        )
        .unwrap();

        let src = dir.path().join("b.txt");
        fs::write(&src, b"body").unwrap();
        crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Dune".into(),
                authors: vec!["Frank Herbert".into()],
                fields: BTreeMap::from([
                    ("#genre".into(), "SciFi".into()),
                    ("#notes".into(), "<p>Long HTML note</p>".into()),
                    ("#read".into(), "true".into()),
                    ("#count".into(), "42".into()),
                    ("#score".into(), "9.5".into()),
                    ("#when".into(), "2024-01-15".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();

        // Write preferences.val = "null" for saved_searches, omit virtual_libraries (fall back to backup),
        // and write legacy non-uint/2-tuple user_categories.
        {
            let db = crate::connect(&root).unwrap();
            db.execute(
                "INSERT OR REPLACE INTO preferences(key, val) VALUES ('saved_searches', 'null')",
                [],
            )
            .unwrap();
            db.execute(
                "INSERT OR REPLACE INTO preferences(key, val) VALUES ('user_categories', ?1)",
                [r##"{"Favs": [["SciFi", "#genre", null], ["Frank Herbert", "authors", -1], ["Dune", "title"]]}"##],
            )
            .unwrap();
            db.execute(
                "DELETE FROM preferences WHERE key = 'virtual_libraries'",
                [],
            )
            .unwrap();
        }
        fs::write(
            root.join("metadata_db_prefs_backup.json"),
            r#"{"virtual_libraries": {"FromBackup": "title:Dune"}}"#,
        )
        .unwrap();

        let lib = Library::open(&root).unwrap();
        assert!(lib.saved_searches.is_empty());
        assert_eq!(
            lib.virtual_libraries.get("FromBackup").map(String::as_str),
            Some("title:Dune")
        );
        let favs = lib.user_categories.get("Favs").unwrap();
        assert_eq!(favs.len(), 3);
        assert_eq!(favs[0], ("SciFi".into(), "#genre".into(), 0));
        assert_eq!(favs[1], ("Frank Herbert".into(), "authors".into(), 0));
        assert_eq!(favs[2], ("Dune".into(), "title".into(), 0));

        let cats = lib.categories(&[0]);
        assert!(cats.custom.contains_key("#genre"));
        assert!(cats.custom.contains_key("#comp_cat"));
        for non_cat in [
            "#notes",
            "#read",
            "#count",
            "#score",
            "#when",
            "#comp_plain",
        ] {
            assert!(
                !cats.custom.contains_key(non_cat),
                "non-category column {non_cat} must be excluded from Library::categories()"
            );
            assert!(!lib.is_category_column(non_cat));
        }
        assert!(lib.is_category_column("#genre"));
        assert!(lib.is_category_column("#comp_cat"));
    }
}
