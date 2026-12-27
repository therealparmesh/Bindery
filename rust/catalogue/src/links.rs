//! Calibre stores category URLs on shared dictionary rows, keyed by name in OPF.
use crate::{Result, custom::Column};
use rusqlite::{Connection, OptionalExtension, params};
use std::{collections::BTreeMap, path::Path};

pub(crate) type LinkMaps = BTreeMap<String, BTreeMap<String, String>>;

/// Result of resolving an exact canonical Calibre field name for GPM lookups
/// (`get_link`, `has_note`, `get_note`) without singular/plural aliasing.
pub(crate) enum ExactField {
    Category(CategoryTable),
    NonCategory,
}

const NON_CATEGORY_STANDARD_FIELDS: &[&str] = &[
    "title",
    "comments",
    "pubdate",
    "timestamp",
    "last_modified",
    "uuid",
    "pages",
    "size",
    "formats",
    "identifiers",
    "path",
    "sort",
    "author_sort",
    "series_index",
    "cover",
    "id",
    "ondevice",
];

/// Canonical SQL metadata for any normalized category table (standard or `#custom`).
#[derive(Debug, Clone)]
pub(crate) struct CategoryTable {
    /// Canonical Calibre field/notes colname (`authors`, `tags`, `series`, `publisher`,
    /// `languages`, `rating`, or lowercase `#custom`).
    pub colname: String,
    /// Dictionary table name (`authors`, `tags`, `series`, `publishers`, `languages`,
    /// `ratings`, or `custom_column_<id>`).
    pub table: String,
    /// Link table name (`books_<table_name>_link`).
    pub link_table: String,
    /// Value column name on `table` (`name`, `lang_code`, `rating`, or `value`).
    pub value_col: &'static str,
    /// Foreign-key column name on `link_table` (`author`, `tag`, `series`, `publisher`,
    /// `lang_code`, `rating`, or `value`).
    pub fk_col: &'static str,
    pub single_per_book: bool,
    pub is_series: bool,
    pub is_rating: bool,
}

impl CategoryTable {
    /// Canonicalize a user- or DB-supplied category field name to Calibre's colname.
    pub(crate) fn normalize_colname(field: &str) -> String {
        let lower = field.trim().to_ascii_lowercase();
        match lower.as_str() {
            "author" | "authors" => "authors".into(),
            "tag" | "tags" => "tags".into(),
            "publisher" | "publishers" => "publisher".into(),
            "language" | "languages" => "languages".into(),
            "rating" | "ratings" => "rating".into(),
            "series" => "series".into(),
            _ => lower,
        }
    }

    fn resolve_canonical(columns: &[Column], colname: &str) -> Option<Self> {
        match colname {
            "authors" => Some(Self {
                colname: colname.into(),
                table: "authors".into(),
                link_table: "books_authors_link".into(),
                value_col: "name",
                fk_col: "author",
                single_per_book: false,
                is_series: false,
                is_rating: false,
            }),
            "tags" => Some(Self {
                colname: colname.into(),
                table: "tags".into(),
                link_table: "books_tags_link".into(),
                value_col: "name",
                fk_col: "tag",
                single_per_book: false,
                is_series: false,
                is_rating: false,
            }),
            "series" => Some(Self {
                colname: colname.into(),
                table: "series".into(),
                link_table: "books_series_link".into(),
                value_col: "name",
                fk_col: "series",
                single_per_book: true,
                is_series: true,
                is_rating: false,
            }),
            "publisher" => Some(Self {
                colname: colname.into(),
                table: "publishers".into(),
                link_table: "books_publishers_link".into(),
                value_col: "name",
                fk_col: "publisher",
                single_per_book: true,
                is_series: false,
                is_rating: false,
            }),
            "languages" => Some(Self {
                colname: colname.into(),
                table: "languages".into(),
                link_table: "books_languages_link".into(),
                value_col: "lang_code",
                fk_col: "lang_code",
                single_per_book: false,
                is_series: false,
                is_rating: false,
            }),
            "rating" => Some(Self {
                colname: colname.into(),
                table: "ratings".into(),
                link_table: "books_ratings_link".into(),
                value_col: "rating",
                fk_col: "rating",
                single_per_book: true,
                is_series: false,
                is_rating: true,
            }),
            k if k.starts_with('#') => {
                columns
                    .iter()
                    .find(|c| c.key == k && c.normalized)
                    .map(|c| Self {
                        colname: c.key.clone(),
                        table: format!("custom_column_{}", c.id),
                        link_table: format!("books_custom_column_{}_link", c.id),
                        value_col: "value",
                        fk_col: "value",
                        single_per_book: !c.multiple,
                        is_series: c.kind == "series",
                        is_rating: c.kind == "rating",
                    })
            }
            _ => None,
        }
    }

    pub(crate) fn resolve(columns: &[Column], field: &str) -> Option<Self> {
        let colname = Self::normalize_colname(field);
        Self::resolve_canonical(columns, &colname)
    }

    pub(crate) fn resolve_on_db(db: &Connection, field: &str) -> Result<Option<Self>> {
        let colname = Self::normalize_colname(field);
        if colname.starts_with('#') {
            let columns = crate::custom::columns(db)?;
            Ok(Self::resolve_canonical(&columns, &colname))
        } else {
            Ok(Self::resolve_canonical(&[], &colname))
        }
    }

    /// Resolve a canonical Calibre field name without singular/plural aliasing or case folding.
    /// Returns `Ok(ExactField::NonCategory)` for known non-category standard/custom fields
    /// and `Err` for unknown field names (including singular/plural aliases like `tag`/`author`).
    pub(crate) fn resolve_exact_on_db(db: &Connection, field: &str) -> Result<ExactField> {
        if field.starts_with('#') {
            let columns = crate::custom::columns(db)?;
            if let Some(cat) = Self::resolve_canonical(&columns, field) {
                return Ok(ExactField::Category(cat));
            }
            let is_non_category_custom = columns.iter().any(|c| c.key == field && !c.normalized)
                || field.strip_suffix("_index").is_some_and(|base| {
                    columns.iter().any(|c| c.key == base && c.kind == "series")
                });
            if is_non_category_custom {
                return Ok(ExactField::NonCategory);
            }
            return Err(format!("Unknown field '{field}'").into());
        }
        if let Some(cat) = Self::resolve_canonical(&[], field) {
            return Ok(ExactField::Category(cat));
        }
        if NON_CATEGORY_STANDARD_FIELDS.contains(&field) {
            return Ok(ExactField::NonCategory);
        }
        Err(format!("Unknown field '{field}'").into())
    }

    pub(crate) fn to_db_value(&self, display: &str) -> String {
        if self.colname == "authors" {
            display.replace(',', "|")
        } else {
            display.to_owned()
        }
    }

    pub(crate) fn to_display_value(&self, stored: &str) -> String {
        if self.colname == "authors" {
            stored.replace('|', ",")
        } else {
            stored.to_owned()
        }
    }

    /// Some libraries have normalized custom tables from before Calibre added URLs.
    /// Rating and custom `#rating` columns do not support category links in Calibre.
    pub(crate) fn supports_links(&self, db: &Connection) -> Result<bool> {
        if self.is_rating {
            return Ok(false);
        }
        supports_links(db, &self.table)
    }

    /// Find the exact (case-sensitive) row ID for `display_value`.
    /// Uses `COLLATE BINARY` because Calibre dictionary columns declare `COLLATE NOCASE`.
    pub(crate) fn find_item_id_exact(
        &self,
        db: &Connection,
        display_value: &str,
    ) -> Result<Option<i64>> {
        let needle = self.to_db_value(display_value);
        if needle.is_empty() {
            return Ok(None);
        }
        let sql = format!(
            "SELECT id FROM {} WHERE CAST({} AS TEXT) = ?1 COLLATE BINARY ORDER BY id LIMIT 1",
            self.table, self.value_col
        );
        Ok(db.query_row(&sql, [needle], |r| r.get(0)).optional()?)
    }

    /// Find all matching row IDs for `display_value` (case-insensitive, Unicode-aware).
    pub(crate) fn find_item_ids(&self, db: &Connection, display_value: &str) -> Result<Vec<i64>> {
        let needle = self.to_db_value(display_value.trim());
        if needle.is_empty() {
            return Ok(Vec::new());
        }
        let sql = if self.is_rating {
            format!(
                "SELECT id FROM {} WHERE CAST({} AS TEXT) = ?1",
                self.table, self.value_col
            )
        } else {
            format!(
                "SELECT id FROM {} WHERE CAST({} AS TEXT) = ?1 COLLATE NOCASE OR rune_lower(CAST({} AS TEXT)) = rune_lower(?1) ORDER BY id",
                self.table, self.value_col, self.value_col
            )
        };
        let mut stmt = db.prepare(&sql)?;
        let ids = stmt
            .query_map([needle], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(ids)
    }

    /// Find all `(item_id, display_value)` rows linked to `book_id` in link order.
    pub(crate) fn book_items(&self, db: &Connection, book_id: i64) -> Result<Vec<(i64, String)>> {
        let order = if self.colname == "languages" {
            "l.item_order"
        } else {
            "l.id"
        };
        let sql = format!(
            "SELECT t.id, CAST(t.{} AS TEXT) FROM {} l JOIN {} t ON t.id = l.{} WHERE l.book = ?1 ORDER BY {}",
            self.value_col, self.link_table, self.table, self.fk_col, order
        );
        let mut stmt = db.prepare(&sql)?;
        let rows = stmt
            .query_map([book_id], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .into_iter()
            .map(|(id, raw)| (id, self.to_display_value(&raw)))
            .collect())
    }
}

fn linkable_categories(columns: &[Column]) -> Vec<CategoryTable> {
    let mut out = Vec::new();
    for field in ["authors", "publisher", "series", "tags"] {
        if let Some(cat) = CategoryTable::resolve(columns, field) {
            out.push(cat);
        }
    }
    for col in columns
        .iter()
        .filter(|c| c.normalized && c.kind != "rating")
    {
        if let Some(cat) = CategoryTable::resolve(columns, &col.key) {
            out.push(cat);
        }
    }
    out
}

// Some libraries have normalized custom tables from before calibre added URLs.
fn supports_links(db: &Connection, table: &str) -> Result<bool> {
    Ok(db
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM pragma_table_info(?) WHERE name='link')")?
        .query_row([table], |r| r.get(0))?)
}

pub(crate) fn read(db: &Connection, id: i64, columns: &[Column]) -> Result<LinkMaps> {
    let mut maps = LinkMaps::new();
    for cat in linkable_categories(columns) {
        if !cat.supports_links(db)? {
            continue;
        }
        let mut stmt = db.prepare_cached(&format!(
            "SELECT cast(t.{} AS TEXT), t.link FROM {} t
             JOIN {} l ON t.id = l.{} WHERE l.book = ? AND t.link <> ''",
            cat.value_col, cat.table, cat.link_table, cat.fk_col
        ))?;
        for row in stmt.query_map([id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })? {
            let (raw, link) = row?;
            let value = cat.to_display_value(&raw);
            maps.entry(cat.colname.clone())
                .or_default()
                .insert(value, link);
        }
    }
    Ok(maps)
}

// A copied or undeleted book must never change an existing destination URL.
pub(crate) fn fill_missing(
    db: &Connection,
    columns: &[Column],
    maps: &LinkMaps,
    mark_dirty: bool,
) -> Result<()> {
    if maps.is_empty() {
        return Ok(());
    }
    for cat in linkable_categories(columns) {
        let Some(values) = maps.get(&cat.colname) else {
            continue;
        };
        if !cat.supports_links(db)? {
            continue;
        }
        let mut update = db.prepare_cached(&format!(
            "UPDATE {} SET link = ? WHERE {} = ? AND coalesce(link, '') = '' RETURNING id",
            cat.table, cat.value_col
        ))?;
        for (value, link) in values {
            if link.is_empty() {
                continue;
            }
            let stored = cat.to_db_value(value);
            if let Some(row) = update.query(params![link, stored])?.next()?
                && mark_dirty
            {
                let category_id: i64 = row.get(0)?;
                db.execute(
                    &format!(
                        "INSERT OR IGNORE INTO metadata_dirtied(book) SELECT book FROM {} WHERE {} = ?",
                        cat.link_table, cat.fk_col
                    ),
                    [category_id],
                )?;
            }
        }
    }
    Ok(())
}

fn read_link_for_category(
    db: &Connection,
    cat: &CategoryTable,
    id: Option<i64>,
) -> Result<Option<String>> {
    let Some(id) = id else {
        return Ok(None);
    };
    let link: Option<String> = db
        .query_row(
            &format!("SELECT coalesce(link, '') FROM {} WHERE id = ?1", cat.table),
            [id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(link.filter(|s| !s.is_empty()))
}

/// Read the link URL for `(field, value)` on an open connection (case-insensitive, tolerant).
fn get_on_db(db: &Connection, field: &str, value: &str) -> Result<Option<String>> {
    let Some(cat) = CategoryTable::resolve_on_db(db, field)? else {
        return Ok(None);
    };
    if !cat.supports_links(db)? {
        return Ok(None);
    }
    let id = cat.find_item_ids(db, value)?.first().copied();
    read_link_for_category(db, &cat, id)
}

/// Read the link URL for `(field, value)` with exact canonical field resolution and
/// exact case-sensitive value lookup. Returns `Ok(None)` for known non-category fields
/// and `Err` for unknown field names (including singular/plural aliases). Used by GPM `get_link`.
pub(crate) fn get_on_db_exact(db: &Connection, field: &str, value: &str) -> Result<Option<String>> {
    let ExactField::Category(cat) = CategoryTable::resolve_exact_on_db(db, field)? else {
        return Ok(None);
    };
    if !cat.supports_links(db)? {
        return Ok(None);
    }
    let id = cat.find_item_id_exact(db, value)?;
    read_link_for_category(db, &cat, id)
}

/// Read `(author_display_name, link)` pairs in book order (used by GPM `author_links`).
pub(crate) fn author_links_for_book(
    db: &Connection,
    book_id: i64,
) -> Result<Vec<(String, String)>> {
    let mut stmt = db.prepare(
        "SELECT replace(a.name, '|', ','), coalesce(a.link, '')
         FROM books_authors_link l
         JOIN authors a ON a.id = l.author
         WHERE l.book = ?1
         ORDER BY l.id",
    )?;
    let rows = stmt
        .query_map([book_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Read the category link URL for `(field, value)` in a library.
pub fn get(root: &Path, field: &str, value: &str) -> Result<Option<String>> {
    crate::journal::recover(root)?;
    let db = crate::connect_read(root)?;
    get_on_db(&db, field, value)
}

/// Set (or clear when `link` is empty) the category link URL for `(field, value)`.
/// Returns `Ok(true)` if a matching category row was updated, `Ok(false)` if not found.
pub fn set(root: &Path, field: &str, value: &str, link: &str) -> Result<bool> {
    let trimmed_val = value.trim();
    if trimmed_val.is_empty() {
        return Ok(false);
    }
    let link = link.trim();
    crate::journal::recover(root)?;
    let _lock = crate::journal::LibraryLock::take(root)?;
    let mut db = crate::connect(root)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let Some(cat) = CategoryTable::resolve_on_db(&tx, field)? else {
        return Err(format!("Unsupported category field: {field}").into());
    };
    if !cat.supports_links(&tx)? {
        return Err(format!("Category {field} does not support links").into());
    }
    let ids = cat.find_item_ids(&tx, trimmed_val)?;
    if ids.is_empty() {
        return Ok(false);
    }
    for id in &ids {
        tx.execute(
            &format!("UPDATE {} SET link = ?1 WHERE id = ?2", cat.table),
            params![link, id],
        )?;
        tx.execute(
            &format!(
                "INSERT OR IGNORE INTO metadata_dirtied(book) SELECT book FROM {} WHERE {} = ?1",
                cat.link_table, cat.fk_col
            ),
            [id],
        )?;
    }
    tx.commit()?;
    Ok(true)
}
