use crate::{
    Result,
    journal::{self, path_inside},
};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Default, Debug)]
pub struct Import {
    pub title: String,
    pub authors: Vec<String>,
    pub fields: BTreeMap<String, String>,
    pub cover: Option<Vec<u8>>,
}
pub(crate) fn is_windows_reserved(stem: &str) -> bool {
    let upper = stem.trim_end().to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "AUX"
            | "PRN"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn component(s: &str, max: usize) -> String {
    let ascii = deunicode::deunicode(s);
    let mut name = ascii
        .chars()
        .map(|c| {
            if c.is_control() || "/\\:*?\"<>|".contains(c) {
                '_'
            } else {
                c
            }
        })
        .take(max)
        .collect::<String>()
        .trim_start_matches(|c: char| c.is_whitespace() || c == '.')
        .trim_end_matches(|c: char| c.is_whitespace() || c == '.')
        .to_owned();
    if name.is_empty() {
        name = "Unknown".into();
    }
    let dot = name.find('.').unwrap_or(name.len());
    if is_windows_reserved(&name[..dot]) {
        let stem_end = name[..dot].trim_end().len();
        name.insert(stem_end, 'w');
    }
    name
}
pub(crate) fn directory(id: i64, title: &str, author: &str) -> PathBuf {
    PathBuf::from(component(author, 95)).join(format!("{} ({id})", component(title, 95)))
}
fn basename(title: &str, author: &str) -> String {
    format!("{} - {}", component(title, 70), component(author, 70))
}
/// Use the calibre author record's sort override when it exists.
pub fn sort_authors(root: &Path, authors: &[String]) -> Result<String> {
    use rusqlite::OptionalExtension;
    let db = crate::connect_read(root)?;
    let rules = crate::author_order::AuthorOrder::load();
    let mut stmt = db.prepare("SELECT sort FROM authors WHERE name=? COLLATE NOCASE")?;
    let mut result = Vec::with_capacity(authors.len());
    for name in authors {
        let existing: Option<Option<String>> = stmt
            .query_row([name.replace(',', "|")], |r| r.get(0))
            .optional()?;
        result.push(
            existing
                .flatten()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| rules.sort(name)),
        );
    }
    Ok(result.join(" & "))
}
use bindery_formats::join_authors;
pub use bindery_formats::split_authors;
fn csv(s: &str) -> impl Iterator<Item = &str> {
    s.split(',').map(str::trim).filter(|s| !s.is_empty())
}
pub(crate) fn prune_unreferenced(
    db: &Connection,
    table: &str,
    link_table: &str,
    fk: &str,
) -> Result<Vec<i64>> {
    let mut stmt = db.prepare(&format!(
        "DELETE FROM {table} WHERE id NOT IN (SELECT {fk} FROM {link_table}) RETURNING id"
    ))?;
    let deleted = stmt
        .query_map([], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(deleted)
}

pub(crate) fn refresh_author_sort(db: &Connection, id: i64) -> Result<()> {
    db.execute(
        "UPDATE books SET author_sort=(SELECT group_concat(author_sort, ' & ') FROM (
            SELECT coalesce(nullif(a.sort, ''), author_to_author_sort(a.name)) AS author_sort
            FROM books_authors_link l JOIN authors a ON a.id=l.author WHERE l.book=?1 ORDER BY l.id
         )) WHERE id=?1",
        [id],
    )?;
    Ok(())
}

fn recompute_title_sort(db: &Connection, id: i64) -> Result<()> {
    let title: String = db.query_row("SELECT title FROM books WHERE id=?", [id], |r| r.get(0))?;
    let lang: Option<String> = db
        .query_row(
            "SELECT l.lang_code FROM languages l JOIN books_languages_link b ON l.id=b.lang_code WHERE b.book=? ORDER BY b.item_order LIMIT 1",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    let sort = crate::title_order::TitleOrder::for_language(lang.as_deref()).sort(&title);
    db.execute("UPDATE books SET sort=? WHERE id=?", params![sort, id])?;
    Ok(())
}

fn replace_links(
    db: &Connection,
    id: i64,
    kind: &str,
    values: &[String],
    pruned: &mut crate::notes::PrunedItems,
) -> Result<()> {
    let cat = crate::links::CategoryTable::resolve(&[], kind).ok_or("Unknown metadata relation")?;
    let (table, col, fk, links) = (&cat.table, cat.value_col, cat.fk_col, &cat.link_table);
    db.execute(&format!("DELETE FROM {links} WHERE book=?"), [id])?;
    for (idx, v) in values.iter().enumerate() {
        let value = cat.to_db_value(v);
        if cat.colname == "authors" {
            db.execute(
                "INSERT OR IGNORE INTO authors(name,sort) VALUES (?1,author_to_author_sort(?1))",
                [&value],
            )?;
        } else {
            db.execute(
                &format!("INSERT OR IGNORE INTO {table}({col}) VALUES (?)"),
                [&value],
            )?;
        }
        let (target, existing): (i64, String) = db.query_row(
            &format!("SELECT id, CAST({col} AS TEXT) FROM {table} WHERE {col}=?"),
            [&value],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if !matches!(cat.colname.as_str(), "rating" | "languages") && existing != value {
            let used_elsewhere: bool = db.query_row(
                &format!("SELECT EXISTS(SELECT 1 FROM {links} WHERE {fk}=?1 AND book<>?2)"),
                params![target, id],
                |r| r.get(0),
            )?;
            if !used_elsewhere {
                if cat.colname == "authors" {
                    db.execute(
                        "UPDATE authors SET name=?1, sort=CASE WHEN sort IS NULL OR rune_lower(sort)=rune_lower(author_to_author_sort(name)) THEN author_to_author_sort(?1) ELSE sort END WHERE id=?2",
                        params![&value, target],
                    )?;
                } else {
                    db.execute(
                        &format!("UPDATE {table} SET {col}=?1 WHERE id=?2"),
                        params![&value, target],
                    )?;
                }
            }
        }
        if cat.colname == "languages" {
            db.execute("INSERT OR IGNORE INTO books_languages_link(book,lang_code,item_order) VALUES(?,?,?)",params![id,target,i64::try_from(idx)?])?;
        } else {
            db.execute(
                &format!("INSERT OR IGNORE INTO {links}(book,{fk}) VALUES(?,?)"),
                params![id, target],
            )?;
        }
    }
    let deleted = prune_unreferenced(db, table, links, fk)?;
    if !cat.is_rating {
        pruned.record(&cat.colname, deleted);
    }
    if cat.colname == "authors" {
        refresh_author_sort(db, id)?;
    }
    Ok(())
}
pub(crate) fn apply(
    db: &Connection,
    id: i64,
    fields: &BTreeMap<String, String>,
    pruned: &mut crate::notes::PrunedItems,
) -> Result<()> {
    for (k, v) in fields {
        match k.as_str() {
            "title" => {
                if v.trim().is_empty() {
                    return Err("Enter a book title".into());
                }
                db.execute("UPDATE books SET title=? WHERE id=?", params![v.trim(), id])?;
            }
            "authors" => {
                let mut a = split_authors(v);
                if a.is_empty() {
                    a.push("Unknown".into())
                }
                replace_links(db, id, k, &a, pruned)?;
            }
            "tags" => replace_links(
                db,
                id,
                k,
                &csv(v).map(String::from).collect::<Vec<_>>(),
                pruned,
            )?,
            "series" | "publisher" => replace_links(
                db,
                id,
                k,
                &[v.trim().to_owned()]
                    .into_iter()
                    .filter(|v| !v.is_empty())
                    .collect::<Vec<_>>(),
                pruned,
            )?,
            "series_index" => {
                let n: f64 = v.parse()?;
                if !n.is_finite() {
                    return Err("Invalid series number".into());
                }
                db.execute("UPDATE books SET series_index=? WHERE id=?", params![n, id])?;
            }
            // Standard book ratings use the 0.0..=5.0 star scale in API/UI inputs and
            // `read_metadata` output, stored as 0..=10 half-star integers in SQLite's
            // `ratings` table and OPF `calibre:rating` (matching stock calibre).
            "rating" => {
                let trimmed = v.trim();
                if trimmed.is_empty() {
                    replace_links(db, id, k, &[], pruned)?;
                } else {
                    let n: f64 = trimmed.parse()?;
                    if !(0.0..=5.0).contains(&n) {
                        return Err("Rating must be between zero and five".into());
                    }
                    let n = (n * 2.).round() as u8;
                    replace_links(
                        db,
                        id,
                        k,
                        &[n.to_string()]
                            .into_iter()
                            .filter(|_| n != 0)
                            .collect::<Vec<_>>(),
                        pruned,
                    )?;
                }
            }
            "languages" => {
                let mut codes = Vec::new();
                for code in csv(v).filter_map(crate::languages::canonical) {
                    if !matches!(code, "und" | "zxx" | "mis" | "mul")
                        && !codes.iter().any(|stored| stored == code)
                    {
                        codes.push(code.to_owned());
                    }
                }
                replace_links(db, id, k, &codes, pruned)?;
            }
            "comments" => {
                db.execute("DELETE FROM comments WHERE book=?", [id])?;
                if !v.is_empty() {
                    db.execute(
                        "INSERT INTO comments(book,text) VALUES(?,?)",
                        params![id, v],
                    )?;
                }
            }
            "identifiers" => {
                db.execute("DELETE FROM identifiers WHERE book=?", [id])?;
                for (kind, val) in bindery_formats::split_identifier_pairs(v)? {
                    let val = if kind == "isbn" {
                        normalize_isbn(&val)
                    } else {
                        val
                    };
                    if kind.is_empty() || val.trim().is_empty() {
                        continue;
                    }
                    db.execute(
                        "INSERT OR REPLACE INTO identifiers(book,type,val) VALUES(?,?,?)",
                        params![id, kind, val],
                    )?;
                }
            }
            "author_sort" | "title_sort" => (),
            "pubdate" => {
                let normalized = normalize_pubdate(v)?;
                db.execute(
                    "UPDATE books SET pubdate=? WHERE id=?",
                    params![normalized, id],
                )?;
            }
            "timestamp" => {
                let s = v.trim();
                let normalized = if is_undefined_datetime(s) {
                    UNDEFINED_DATE.to_owned()
                } else {
                    normalize_datetime(s)?
                };
                db.execute(
                    "UPDATE books SET timestamp=? WHERE id=?",
                    params![normalized, id],
                )?;
            }
            k if k.starts_with('#') => {
                let cols = crate::custom::columns(db)?;
                if let Some(col) = cols.iter().find(|c| c.key == k) {
                    let deleted = col.set(db, id, v)?;
                    pruned.record(&col.key, deleted);
                } else if let Some(base) = k.strip_suffix("_index")
                    && let Some(col) = cols.iter().find(|c| c.key == base && c.kind == "series")
                {
                    col.set_series_index(db, id, v)?;
                } else {
                    return Err(format!("Unknown custom column {k}").into());
                }
            }
            _ => return Err(format!("Unknown metadata field {k}").into()),
        }
    }
    // Explicit sort overrides must follow title/author triggers.
    // Match stock Calibre 9.19: editing `languages` alone does not rewrite `books.sort`.
    if let Some(sort) = fields.get("title_sort") {
        db.execute("UPDATE books SET sort=? WHERE id=?", params![sort, id])?;
    } else if fields.contains_key("title") {
        recompute_title_sort(db, id)?;
    }
    if let Some(sort) = fields.get("author_sort") {
        db.execute(
            "UPDATE books SET author_sort=? WHERE id=?",
            params![sort, id],
        )?;
    }
    db.execute(
        "UPDATE books SET last_modified=strftime('%Y-%m-%d %H:%M:%f+00:00','now') WHERE id=?",
        [id],
    )?;
    db.execute(
        "INSERT OR IGNORE INTO metadata_dirtied(book) VALUES(?)",
        [id],
    )?;
    Ok(())
}
fn title_author(db: &Connection, id: i64) -> Result<(String, String)> {
    let (t,a):(String,String)=db.query_row("SELECT title,coalesce((SELECT name FROM authors a JOIN books_authors_link l ON a.id=l.author WHERE l.book=b.id ORDER BY l.id LIMIT 1),'Unknown') FROM books b WHERE id=?",[id],|r|Ok((r.get(0)?,r.get(1)?)))?;
    Ok((t, a.replace('|', ",")))
}
fn maximum_cover_size() -> (u32, u32) {
    const DEFAULT_MAX: (u32, u32) = (1650, 2200);
    let tweaks = crate::preferences::read_tweaks();
    let Some(arr) = tweaks
        .get("maximum_cover_size")
        .and_then(serde_json::Value::as_array)
    else {
        return DEFAULT_MAX;
    };
    if arr.len() != 2 {
        return DEFAULT_MAX;
    }
    let parse_dim = |v: &serde_json::Value| -> Option<u32> {
        v.as_u64().and_then(|n| u32::try_from(n).ok()).or_else(|| {
            v.as_f64()
                .filter(|f| f.is_finite() && *f >= 0.0)
                .map(|f| f as u32)
        })
    };
    match (parse_dim(&arr[0]), parse_dim(&arr[1])) {
        (Some(w), Some(h)) => (w, h),
        _ => DEFAULT_MAX,
    }
}

pub(crate) enum CoverInput<'a> {
    Remove,
    Raw(&'a [u8]),
    Image(image::DynamicImage),
}

fn write_cover_input(db: &Connection, id: i64, next: &Path, cover: CoverInput<'_>) -> Result<()> {
    let path = next.join("cover.jpg");
    // Staged books share hardlinks with their original; always install a fresh inode.
    if path.exists() {
        fs::remove_file(&path)?;
    }
    let has_cover = match cover {
        CoverInput::Remove => false,
        CoverInput::Raw(data) => {
            let image = bindery_formats::cover::decode_oriented(data)?;
            save_cover_image(&path, image)?;
            true
        }
        CoverInput::Image(image) => {
            save_cover_image(&path, image)?;
            true
        }
    };
    db.execute(
        "UPDATE books SET has_cover=? WHERE id=?",
        params![has_cover, id],
    )?;
    Ok(())
}

fn save_cover_image(path: &Path, mut image: image::DynamicImage) -> Result<()> {
    let (max_w, max_h) = maximum_cover_size();
    if max_w > 0 && max_h > 0 && (image.width() > max_w || image.height() > max_h) {
        image = image.resize(max_w, max_h, image::imageops::FilterType::Lanczos3);
    }
    let encoded = bindery_formats::cover::encode_jpeg(&image, 90)?;
    fs::write(path, encoded)?;
    Ok(())
}

fn write_cover(db: &Connection, id: i64, next: &Path, cover: Option<&[u8]>) -> Result<()> {
    write_cover_input(
        db,
        id,
        next,
        match cover {
            Some(data) => CoverInput::Raw(data),
            None => CoverInput::Remove,
        },
    )
}
/// Library Add, Add Format and duplicate matching use the final suffix, even
/// for Kobo's on-device `.kepub.epub` naming convention (an EPUB library slot).
pub(super) fn extension(src: &Path) -> Result<String> {
    let ext = src
        .extension()
        .and_then(|s| s.to_str())
        .ok_or("The file has no format extension")?
        .to_ascii_lowercase();
    if !valid_extension(&ext) {
        return Err("Invalid format extension".into());
    }
    Ok(ext)
}

pub fn attach_format(root: &Path, id: i64, src: &Path, replace: bool) -> Result<()> {
    let ext = extension(src)?;
    format_change(
        root,
        id,
        &ext,
        FormatChange::Attach {
            src,
            replace,
            archive: false,
        },
    )
    .map(|_| ())
}

/// Attach a format and, when `replace` is true and the format already exists,
/// archive the replaced file into `.caltrash/f/<book_id>/` so it stays recoverable.
pub fn attach_format_archived(root: &Path, id: i64, src: &Path, replace: bool) -> Result<()> {
    let ext = extension(src)?;
    format_change(
        root,
        id,
        &ext,
        FormatChange::Attach {
            src,
            replace,
            archive: replace,
        },
    )
    .map(|_| ())
}

/// Returns false when the existing format and cover were both kept.
pub fn update_duplicate_with_status(
    root: &Path,
    id: i64,
    uuid: &str,
    src: &Path,
    replace: bool,
    cover: Option<&[u8]>,
) -> Result<bool> {
    let ext = extension(src)?;
    format_change(
        root,
        id,
        &ext,
        FormatChange::Update {
            src,
            uuid,
            replace,
            archive: true,
            cover,
        },
    )
}

pub fn remove_format(root: &Path, id: i64, format: &str) -> Result<()> {
    format_change(root, id, format, FormatChange::Remove).map(|_| ())
}

pub fn restore_format(root: &Path, id: i64, format: &str) -> Result<()> {
    format_change(root, id, format, FormatChange::Restore).map(|_| ())
}

pub(super) enum FormatChange<'a> {
    Attach {
        src: &'a Path,
        replace: bool,
        archive: bool,
    },
    Update {
        src: &'a Path,
        uuid: &'a str,
        replace: bool,
        archive: bool,
        cover: Option<&'a [u8]>,
    },
    Remove,
    Restore,
}

pub fn removed_formats(root: &Path) -> Result<Vec<(i64, String)>> {
    journal::recover(root)?;
    let folder = path_inside(root, Path::new(".caltrash/f"))?;
    let mut formats = Vec::new();
    if folder.is_dir() {
        for row in fs::read_dir(folder)? {
            let row = row?;
            if !row.file_type()?.is_dir() {
                continue;
            }
            let Ok(id) = row.file_name().to_string_lossy().parse::<i64>() else {
                continue;
            };
            for file in fs::read_dir(row.path())? {
                let file = file?;
                let name = file.file_name();
                let Some(ext) = name.to_str() else { continue };
                if file.file_type()?.is_file() && valid_extension(ext) {
                    formats.push((id, ext.to_ascii_uppercase()));
                }
            }
        }
    }
    formats.sort();
    Ok(formats)
}

#[derive(Debug)]
struct NoFormatChange;
impl std::fmt::Display for NoFormatChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Format unchanged")
    }
}
impl std::error::Error for NoFormatChange {}

pub(super) fn format_change(
    root: &Path,
    id: i64,
    extension: &str,
    change: FormatChange<'_>,
) -> Result<bool> {
    if !valid_extension(extension) {
        return Err("Invalid format extension".into());
    }
    let ext = extension.to_ascii_lowercase();
    let fmt = ext.to_ascii_uppercase();
    let result = journal::write_book_with_trash(root, Some(id), |db, next, pruned| {
        let row: Option<(String, String, bool)> = db
            .query_row(
                "SELECT path,coalesce(uuid,''),coalesce(has_cover,0) FROM books WHERE id=?",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((path, uuid, has_cover)) = row else {
            return if matches!(change, FormatChange::Remove) {
                Err(NoFormatChange.into())
            } else {
                Err("Unknown book".into())
            };
        };
        let old = PathBuf::from(path);
        let existing: Option<String> = db
            .query_row(
                "SELECT name FROM data WHERE book=? AND format=?",
                params![id, fmt],
                |r| r.get(0),
            )
            .optional()?;
        let incoming = match change {
            FormatChange::Attach { replace: false, .. } if existing.is_some() => {
                return Err(
                    format!("A {fmt} file already exists for book: {id}, not replacing").into(),
                );
            }
            FormatChange::Attach { src, .. } => Some(src.to_owned()),
            FormatChange::Update { uuid: expected, .. } if expected != uuid => {
                return Err("The selected book has changed".into());
            }
            FormatChange::Update { src, replace, .. } if existing.is_none() || replace => {
                Some(src.to_owned())
            }
            FormatChange::Update { cover, .. } if has_cover || cover.is_none() => {
                return Err(NoFormatChange.into());
            }
            FormatChange::Remove if existing.is_none() => return Err(NoFormatChange.into()),
            FormatChange::Restore => Some(path_inside(
                root,
                &journal::format_trash_path(id).join(&ext),
            )?),
            _ => None,
        };
        journal::stage(root, &old, next)?;
        let (title, first_author) = title_author(db, id)?;
        let stem = existing
            .clone()
            .unwrap_or_else(|| basename(&title, &first_author));
        let target = path_inside(next, Path::new(&format!("{stem}.{ext}")))?;
        if existing.is_none() && incoming.is_some() && target.try_exists()? {
            return Err(
                format!("Book #{id} already has an unregistered file named {stem}.{ext}").into(),
            );
        }
        let is_restore = matches!(change, FormatChange::Restore);
        let archive = matches!(
            change,
            FormatChange::Remove
                | FormatChange::Attach {
                    replace: true,
                    archive: true,
                    ..
                }
                | FormatChange::Update {
                    replace: true,
                    archive: true,
                    ..
                }
        ) || (is_restore && existing.is_some());
        // For Restore, stage the incoming file from trash BEFORE archiving any
        // live file into the same trash slot so a live format is swapped safely
        // into trash instead of being overwritten and lost.
        let staged_incoming = if let Some(src) = incoming {
            let mut fresh = tempfile::NamedTempFile::new_in(next)?;
            let mut input = fs::File::open(src)?;
            let size = std::io::copy(&mut input, fresh.as_file_mut())?;
            if is_restore {
                fresh
                    .as_file()
                    .set_modified(input.metadata()?.modified()?)?;
            }
            fresh.as_file().sync_all()?;
            Some((fresh, size))
        } else {
            None
        };
        let mut swapped_to_trash = false;
        if existing.is_some()
            && (archive || staged_incoming.is_some())
            && let Some(actual) = crate::library::existing_format(
                next,
                &title,
                &crate::library::Format {
                    name: fmt.clone(),
                    stem: stem.clone(),
                },
            )?
        {
            if archive {
                let trash = journal::stage_format_trash(root, next, id)?;
                let saved = trash.join(&ext);
                if saved.try_exists()? {
                    fs::remove_file(&saved)?;
                }
                fs::rename(actual, saved)?;
                let mi = crate::read_metadata(db, id)?;
                let mut file = tempfile::NamedTempFile::new_in(&trash)?;
                serde_json::to_writer(
                    file.as_file_mut(),
                    &serde_json::json!({"title":title,"authors":mi["authors"]}),
                )?;
                file.persist(trash.join("metadata.json"))?;
                swapped_to_trash = true;
            } else if actual != target {
                // The replacement is installed at the registered name below.
                fs::remove_file(actual)?;
            }
        }
        if let Some((fresh, size)) = staged_incoming {
            fresh.persist(&target)?;
            db.execute("INSERT INTO data(book,format,name,uncompressed_size) VALUES(?,?,?,?) ON CONFLICT(book,format) DO UPDATE SET uncompressed_size=excluded.uncompressed_size",params![id,fmt,stem,i64::try_from(size)?])?;
            let _ = db.execute(
                "UPDATE books_pages_link SET needs_scan = 1 WHERE book = ?1",
                [id],
            );
        }
        if is_restore && !swapped_to_trash {
            let trash = journal::stage_format_trash(root, next, id)?;
            fs::remove_file(trash.join(&ext))?;
        }
        if matches!(change, FormatChange::Remove) {
            db.execute(
                "DELETE FROM data WHERE book=? AND format=?",
                params![id, fmt],
            )?;
            let remaining: i64 =
                db.query_row("SELECT COUNT(*) FROM data WHERE book = ?1", [id], |r| {
                    r.get(0)
                })?;
            if remaining == 0 {
                let _ = db.execute(
                    "UPDATE books_pages_link SET pages = 0, format = '', format_size = 0, needs_scan = 1 WHERE book = ?1",
                    [id],
                );
            } else {
                let _ = db.execute(
                    "UPDATE books_pages_link SET needs_scan = 1 WHERE book = ?1",
                    [id],
                );
            }
        }
        if let FormatChange::Update {
            cover: Some(bytes), ..
        } = change
            && !has_cover
        {
            write_cover(db, id, next, Some(bytes))?;
        }
        if !is_restore || existing.is_some() {
            apply(db, id, &BTreeMap::new(), pruned)?;
        }
        crate::opf::save(db, id, next)?;
        Ok((true, Some(old.clone()), old))
    });
    match result {
        Ok(true) => {
            if matches!(change, FormatChange::Remove) {
                crate::full_text::remove_from_calibre_fts(root, id, Some(&fmt));
            } else {
                crate::full_text::notify_calibre_fts(root, id, Some(&fmt));
            }
            Ok(true)
        }
        Err(e) if e.is::<NoFormatChange>() => Ok(false),
        other => other,
    }
}
pub(super) fn valid_extension(ext: &str) -> bool {
    ext.len() <= 32 && is_format_name(ext)
}

pub(super) fn is_format_name(ext: &str) -> bool {
    ext.eq_ignore_ascii_case("kfx-zip")
        || (!ext.is_empty() && ext.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
}
pub fn add(root: &Path, src: &Path, mi: &Import) -> Result<i64> {
    add_checked(root, Some(src), mi, true)?.ok_or_else(|| "Duplicate book".into())
}
#[derive(Debug)]
struct Duplicate;
impl std::fmt::Display for Duplicate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Duplicate book")
    }
}
impl std::error::Error for Duplicate {}
pub fn add_checked(
    root: &Path,
    src: Option<&Path>,
    mi: &Import,
    allow_duplicates: bool,
) -> Result<Option<i64>> {
    add_with_policy(
        root,
        src,
        mi,
        if allow_duplicates {
            DuplicatePolicy::Allow
        } else {
            DuplicatePolicy::TitleAndAuthors
        },
    )
}

enum DuplicatePolicy {
    Allow,
    Title,
    TitleAndAuthors,
}

/// Desktop Add Books asks about every matching title, even for different authors.
pub fn add_unless_same_title(root: &Path, src: &Path, mi: &Import) -> Result<Option<i64>> {
    add_with_policy(root, Some(src), mi, DuplicatePolicy::Title)
}

pub fn same_title_editions(root: &Path, title: &str) -> Result<Vec<(i64, String)>> {
    journal::recover(root)?;
    let db = crate::connect_read(root)?;
    Ok(db
        .prepare("SELECT id,coalesce(uuid,'') FROM books WHERE rune_lower(title)=? ORDER BY author_sort,id")?
        .query_map([title.trim().to_lowercase()], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

/// Read Calibre's `series_index_auto_increment` tweak (defaulting to `"next"`).
pub(crate) fn series_index_tweak() -> serde_json::Value {
    crate::preferences::read_tweaks()
        .get("series_index_auto_increment")
        .cloned()
        .unwrap_or_else(|| serde_json::Value::String("next".into()))
}

/// Compute the next series index from `existing` values according to Calibre's
/// `series_index_auto_increment` tweak (`next`, `next_int`, `first_free`, `first_free_int`,
/// `next_free`, `last_free`, `const`, `no_change`, or a numeric float).
pub(crate) fn compute_next_series_index(existing: &[f64], tweak: &serde_json::Value) -> f64 {
    if let Some(val) = tweak.as_f64().filter(|v| v.is_finite()) {
        return val;
    }
    let mut sorted: Vec<f64> = existing.iter().copied().filter(|v| v.is_finite()).collect();
    sorted.sort_by(f64::total_cmp);
    if sorted.is_empty() {
        return 1.0;
    }
    match tweak.as_str() {
        Some("next" | "next_int") => sorted.last().map_or(1.0, |m| m.floor() + 1.0),
        Some("first_free" | "first_free_int") => (1..10_000i64)
            .map(|i| i as f64)
            .find(|candidate| !sorted.iter().any(|x| (x - candidate).abs() < 1e-9))
            .unwrap_or_else(|| sorted.last().map_or(1.0, |m| m.floor() + 1.0)),
        Some("next_free") => {
            let start = sorted.first().map_or(1i64, |m| m.ceil() as i64).max(1);
            (start..start.saturating_add(10_000))
                .map(|i| i as f64)
                .find(|candidate| !sorted.iter().any(|x| (x - candidate).abs() < 1e-9))
                .unwrap_or_else(|| sorted.last().map_or(1.0, |m| m.floor() + 1.0))
        }
        Some("last_free") => {
            let top = sorted.last().map_or(1i64, |m| m.ceil() as i64 - 1);
            (1..=top)
                .rev()
                .map(|i| i as f64)
                .find(|candidate| !sorted.iter().any(|x| (x - candidate).abs() < 1e-9))
                .unwrap_or_else(|| sorted.last().map_or(1.0, |m| m + 1.0))
        }
        Some("const" | "no_change") => 1.0,
        _ => sorted.last().map_or(1.0, |m| m.floor() + 1.0),
    }
}

pub(crate) fn existing_series_indices_on_db(db: &Connection, series: &str) -> Result<Vec<f64>> {
    let needle = series.trim().to_lowercase();
    if needle.is_empty() {
        return Ok(Vec::new());
    }
    let mut stmt = db.prepare(
        "SELECT b.series_index
         FROM books b
         JOIN books_series_link l ON l.book = b.id
         JOIN series s ON s.id = l.series
         WHERE rune_lower(s.name) = ?1",
    )?;
    let vals: Vec<f64> = stmt
        .query_map([needle], |r| r.get::<_, f64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter(|v| v.is_finite())
        .collect();
    Ok(vals)
}

pub(crate) fn replace_identifiers(
    db: &Connection,
    id: i64,
    ids: &BTreeMap<String, String>,
) -> Result<()> {
    db.execute("DELETE FROM identifiers WHERE book=?", [id])?;
    for (kind, val) in ids {
        let kind = kind.trim().to_ascii_lowercase();
        let val = val.trim();
        if kind.is_empty() || val.is_empty() {
            continue;
        }
        let val = if kind == "isbn" {
            normalize_isbn(val)
        } else {
            val.to_owned()
        };
        db.execute(
            "INSERT OR REPLACE INTO identifiers(book,type,val) VALUES(?,?,?)",
            params![id, kind, val],
        )?;
    }
    Ok(())
}

fn add_with_policy(
    root: &Path,
    src: Option<&Path>,
    mi: &Import,
    policy: DuplicatePolicy,
) -> Result<Option<i64>> {
    if let Some(path) = src {
        extension(path)?;
    }
    let result = journal::write_book(root, |db, next, pruned| {
        let title = mi.title.trim();
        let title = if title.is_empty() {
            src.and_then(Path::file_stem)
                .and_then(|s| s.to_str())
                .unwrap_or("Unknown")
        } else {
            title
        };
        if !matches!(policy, DuplicatePolicy::Allow) {
            let authors = if mi.authors.is_empty() {
                vec!["Unknown".to_owned()]
            } else {
                mi.authors.clone()
            };
            let mut stmt = db.prepare("SELECT id FROM books WHERE rune_lower(title)=?")?;
            for row in stmt.query_map([title.to_lowercase()], |r| r.get::<_, i64>(0))? {
                let id = row?;
                if matches!(policy, DuplicatePolicy::Title) {
                    return Err(Duplicate.into());
                }
                let original = crate::read_metadata(db, id)?;
                if original["authors"].as_array().is_some_and(|a| {
                    a.iter()
                        .filter_map(serde_json::Value::as_str)
                        .map(str::to_lowercase)
                        .eq(authors.iter().map(|s| s.to_lowercase()))
                }) {
                    return Err(Duplicate.into());
                }
            }
        }
        let (id, dest) = insert_book(db, next, title, mi, src, pruned)?;
        crate::opf::save(db, id, next)?;
        Ok((id, None, dest))
    });
    let added_fmt = src.and_then(|p| extension(p).ok());
    match result {
        Ok(id) => {
            if let Some(fmt) = added_fmt {
                crate::full_text::notify_calibre_fts(root, id, Some(&fmt.to_ascii_uppercase()));
            }
            Ok(Some(id))
        }
        Err(e) if e.is::<Duplicate>() => Ok(None),
        Err(e) => Err(e),
    }
}

/// Insert one book in the caller's journal transaction. Save the sidecar once
/// all format files and any additional metadata have been staged.
pub(crate) fn insert_book<'a>(
    db: &Connection,
    next: &Path,
    title: &str,
    mi: &Import,
    formats: impl IntoIterator<Item = &'a Path>,
    pruned: &mut crate::notes::PrunedItems,
) -> Result<(i64, PathBuf)> {
    // Calibre `use_series_auto_increment_tweak_when_importing`: only applies when a series
    // is set without an explicit `series_index` on import.
    let mut auto_series_index: Option<f64> = None;
    if let Some(series_name) = mi
        .fields
        .get("series")
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && !mi.fields.contains_key("series_index")
    {
        let tweaks = crate::preferences::read_tweaks();
        if tweaks.get("use_series_auto_increment_tweak_when_importing")
            == Some(&serde_json::Value::Bool(true))
        {
            let inc_tweak = tweaks
                .get("series_index_auto_increment")
                .cloned()
                .unwrap_or_else(|| serde_json::Value::String("next".into()));
            if inc_tweak.as_str() != Some("no_change") {
                let existing = existing_series_indices_on_db(db, series_name)?;
                auto_series_index = Some(compute_next_series_index(&existing, &inc_tweak));
            }
        }
    }
    db.execute("INSERT INTO books(title) VALUES(?)", [title])?;
    let id = db.last_insert_rowid();
    let authors = if mi.authors.is_empty() {
        vec!["Unknown".into()]
    } else {
        mi.authors.clone()
    };
    replace_links(db, id, "authors", &authors, pruned)?;
    apply(db, id, &mi.fields, pruned)?;
    if let Some(idx) = auto_series_index {
        db.execute(
            "UPDATE books SET series_index=? WHERE id=?",
            params![idx, id],
        )?;
    }
    if !mi.fields.contains_key("title_sort") && mi.fields.contains_key("languages") {
        recompute_title_sort(db, id)?;
    }
    let (title, author) = title_author(db, id)?;
    let dest = directory(id, &title, &author);
    fs::create_dir(next)?;

    if let Some(image) = &mi.cover {
        write_cover(db, id, next, Some(image))?;
    }
    db.execute(
        "UPDATE books SET path=? WHERE id=?",
        params![dbpath(&dest), id],
    )?;
    insert_formats(db, id, next, formats)?;
    Ok((id, dest))
}

pub(crate) fn insert_formats<'a>(
    db: &Connection,
    id: i64,
    next: &Path,
    formats: impl IntoIterator<Item = &'a Path>,
) -> Result<()> {
    let (title, author) = title_author(db, id)?;
    let stem = basename(&title, &author);
    for src in formats {
        let ext = extension(src)?;
        let target = next.join(format!("{stem}.{ext}"));
        if target.try_exists()? {
            return Err(format!("Format filename collision: {stem}.{ext}").into());
        }
        fs::copy(src, &target)?;
        // Wine can report zero bytes copied for a nonempty file.
        let size = fs::metadata(target)?.len();
        db.execute(
            "INSERT INTO data(book,format,name,uncompressed_size) VALUES(?,?,?,?)",
            params![id, ext.to_ascii_uppercase(), stem, i64::try_from(size)?],
        )?;
        let _ = db.execute(
            "UPDATE books_pages_link SET needs_scan = 1 WHERE book = ?1",
            [id],
        );
    }
    Ok(())
}
fn dbpath(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}
pub fn edit(
    root: &Path,
    id: i64,
    fields: &BTreeMap<String, String>,
    cover: Option<Option<&[u8]>>,
) -> Result<()> {
    edit_validated(root, id, fields, cover, |_, _| Ok(()), |_, _| Ok(()))
}

/// Recheck the preview snapshot inside the same writer transaction that performs the edit.
pub fn edit_checked(
    root: &Path,
    id: i64,
    fields: &BTreeMap<String, String>,
    cover: Option<Option<&[u8]>>,
    validate: impl FnOnce(&serde_json::Value, &Path) -> Result<()>,
) -> Result<()> {
    edit_validated(
        root,
        id,
        fields,
        cover,
        |db, directory| {
            validate(
                &crate::read_metadata(db, id)?,
                &journal::path_inside(root, directory)?,
            )
        },
        |_, _| Ok(()),
    )
}

pub(crate) fn edit_with_cover(
    root: &Path,
    id: i64,
    fields: &BTreeMap<String, String>,
    cover: Option<CoverInput<'_>>,
) -> Result<()> {
    edit_validated_cover(root, id, fields, cover, |_, _| Ok(()), |_, _| Ok(()))
}

pub(crate) fn edit_validated(
    root: &Path,
    id: i64,
    fields: &BTreeMap<String, String>,
    cover: Option<Option<&[u8]>>,
    validate: impl FnOnce(&Connection, &Path) -> Result<()>,
    finish: impl FnOnce(&Connection, &Path) -> Result<()>,
) -> Result<()> {
    let cover_input = cover.map(|opt| match opt {
        Some(bytes) => CoverInput::Raw(bytes),
        None => CoverInput::Remove,
    });
    edit_validated_cover(root, id, fields, cover_input, validate, finish)
}

fn edit_validated_cover(
    root: &Path,
    id: i64,
    fields: &BTreeMap<String, String>,
    cover: Option<CoverInput<'_>>,
    validate: impl FnOnce(&Connection, &Path) -> Result<()>,
    finish: impl FnOnce(&Connection, &Path) -> Result<()>,
) -> Result<()> {
    journal::write_book(root, |db, next, pruned| {
        let old: PathBuf = PathBuf::from(db.query_row::<String, _, _>(
            "SELECT path FROM books WHERE id=?",
            [id],
            |r| r.get(0),
        )?);
        validate(db, &old)?;
        journal::stage(root, &old, next)?;
        apply(db, id, fields, pruned)?;
        if let Some(c) = cover {
            write_cover_input(db, id, next, c)?;
        }
        let mut dest = old.clone();
        if fields.contains_key("authors") || fields.contains_key("title") {
            let (title, author) = title_author(db, id)?;
            dest = directory(id, &title, &author);
            let stem = basename(&title, &author);
            let mut q = db.prepare("SELECT name,format FROM data WHERE book=?")?;
            for row in q.query_map([id], |r| {
                Ok(crate::library::Format {
                    stem: r.get(0)?,
                    name: r.get(1)?,
                })
            })? {
                let format = row?;
                let Some(from) = crate::library::existing_format(next, &title, &format)? else {
                    continue;
                };
                let to = path_inside(
                    next,
                    Path::new(&format!("{stem}.{}", format.name.to_ascii_lowercase())),
                )?;
                if from != to {
                    if to.try_exists()? && !same_file::is_same_file(&to, &from)? {
                        return Err(format!("Format filename collision: {}", to.display()).into());
                    }
                    fs::rename(from, to)?;
                }
            }
            db.execute("UPDATE data SET name=? WHERE book=?", params![stem, id])?;
            db.execute(
                "UPDATE books SET path=? WHERE id=?",
                params![dbpath(&dest), id],
            )?;
        }
        finish(db, next)?;
        crate::opf::save(db, id, next)?;
        Ok(((), Some(old), dest))
    })?;
    Ok(())
}

#[derive(serde::Serialize, serde::Deserialize)]
enum Cell {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}
impl From<rusqlite::types::Value> for Cell {
    fn from(v: rusqlite::types::Value) -> Self {
        use rusqlite::types::Value::*;
        match v {
            Null => Self::Null,
            Integer(x) => Self::Integer(x),
            Real(x) => Self::Real(x),
            Text(x) => Self::Text(x),
            Blob(x) => Self::Blob(x),
        }
    }
}
impl Cell {
    fn value(self) -> rusqlite::types::Value {
        use rusqlite::types::Value::*;
        match self {
            Self::Null => Null,
            Self::Integer(x) => Integer(x),
            Self::Real(x) => Real(x),
            Self::Text(x) => Text(x),
            Self::Blob(x) => Blob(x),
        }
    }
}
#[derive(serde::Serialize, serde::Deserialize)]
struct SavedTable {
    name: String,
    columns: Vec<String>,
    rows: Vec<Vec<Cell>>,
}
fn sql_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}
fn tables_for_book(db: &Connection) -> Result<Vec<String>> {
    let mut q=db.prepare("SELECT m.name FROM sqlite_master m WHERE m.type='table' AND EXISTS(SELECT 1 FROM pragma_table_info(m.name) WHERE name='book') ORDER BY m.name")?;
    let mut names = vec!["books".to_string()];
    names.extend(
        q.query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?,
    );
    Ok(names)
}
fn snapshot(db: &Connection, id: i64) -> Result<Vec<SavedTable>> {
    let mut out = Vec::new();
    for name in tables_for_book(db)? {
        let key = if name == "books" { "id" } else { "book" };
        let mut q = db.prepare(&format!("SELECT * FROM {} WHERE {key}=?", sql_ident(&name)))?;
        let columns = q.column_names().map(str::to_owned).collect::<Vec<_>>();
        let rows = q
            .query_map([id], |r| {
                (0..columns.len())
                    .map(|i| r.get::<_, rusqlite::types::Value>(i).map(Cell::from))
                    .collect::<rusqlite::Result<Vec<_>>>()
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        out.push(SavedTable {
            name,
            columns,
            rows,
        });
    }
    Ok(out)
}
// Retain native-only table rows when restoring our own backup. A different
// OPF means another application has replaced that trash entry in the interim.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
enum TrashSnapshot {
    WithSidecar(TrashBackup),
    Legacy(Vec<SavedTable>),
}

#[derive(serde::Serialize, serde::Deserialize)]
struct TrashBackup {
    opf: String,
    tables: Vec<SavedTable>,
}

pub fn remove(root: &Path, id: i64) -> Result<()> {
    remove_locked(root, id, journal::LibraryLock::take(root)?)
}

pub(crate) fn remove_locked(root: &Path, id: i64, lock: journal::LibraryLock) -> Result<()> {
    journal::write_book_replacing(root, lock, |db, next, pruned| {
        let old = PathBuf::from(db.query_row::<String, _, _>(
            "SELECT path FROM books WHERE id=?",
            [id],
            |r| r.get(0),
        )?);
        let tables = snapshot(db, id)?;
        journal::stage(root, &old, next)?;
        crate::opf::save(db, id, next)?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS rune_trash(id INTEGER PRIMARY KEY,path TEXT NOT NULL,records BLOB NOT NULL)")?;
        let backup = TrashBackup {
            opf: fs::read_to_string(next.join("metadata.opf"))?,
            tables,
        };
        db.execute(
            "INSERT OR REPLACE INTO rune_trash(id,path,records) VALUES(?,?,?)",
            params![id, dbpath(&old), serde_json::to_vec(&backup)?],
        )?;
        for table in backup.tables.iter().skip(1) {
            db.execute(
                &format!("DELETE FROM {} WHERE book=?", sql_ident(&table.name)),
                [id],
            )?;
        }
        db.execute("DELETE FROM books WHERE id=?", [id])?;
        let custom_cols = crate::custom::columns(db)?;
        for field in [
            "authors",
            "tags",
            "series",
            "publisher",
            "rating",
            "languages",
        ] {
            if let Some(cat) = crate::links::CategoryTable::resolve(&custom_cols, field) {
                let deleted = prune_unreferenced(db, &cat.table, &cat.link_table, cat.fk_col)?;
                if !cat.is_rating {
                    pruned.record(&cat.colname, deleted);
                }
            }
        }
        for col in &custom_cols {
            if let Some(cat) = crate::links::CategoryTable::resolve(&custom_cols, &col.key) {
                let deleted = prune_unreferenced(db, &cat.table, &cat.link_table, cat.fk_col)?;
                if !cat.is_rating {
                    pruned.record(&cat.colname, deleted);
                }
            }
        }
        let trash_rel = PathBuf::from(format!(".caltrash/b/{id}"));
        Ok(((), Some(old), trash_rel))
    })?;
    crate::full_text::remove_from_calibre_fts(root, id, None);
    Ok(())
}
pub fn restore_book(root: &Path, id: i64) -> Result<()> {
    let restored_formats = journal::write_book(root, |db, next, pruned| {
        let old = PathBuf::from(format!(".caltrash/b/{id}"));
        journal::stage(root, &old, next)?;
        if db.query_row("SELECT EXISTS(SELECT 1 FROM books WHERE id=?)", [id], |r| {
            r.get::<_, bool>(0)
        })? {
            return Err(format!("Book {id} already exists in the library").into());
        }
        let has_snapshots = db.table_exists(None, "rune_trash")?;
        let saved: Option<(String, Vec<u8>)> = if has_snapshots {
            db.query_row(
                "SELECT path,records FROM rune_trash WHERE id=?",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
        } else {
            None
        };
        let saved = match saved {
            Some((dest, record)) => match serde_json::from_slice::<TrashSnapshot>(&record)? {
                TrashSnapshot::WithSidecar(TrashBackup { opf, tables })
                    if fs::read(next.join("metadata.opf"))? == opf.as_bytes() =>
                {
                    Some((dest, tables))
                }
                TrashSnapshot::Legacy(tables) => Some((dest, tables)),
                _ => None,
            },
            None => None,
        };
        if has_snapshots {
            db.execute("DELETE FROM rune_trash WHERE id=?", [id])?;
        }
        let read_formats = |db: &Connection| -> Result<Vec<String>> {
            let mut stmt = db.prepare("SELECT format FROM data WHERE book=?1")?;
            let formats = stmt
                .query_map([id], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(formats)
        };
        let Some((dest, snapshot)) = saved else {
            let dest = crate::recovery::restore_trash_entry(root, db, &old, id, pruned)?;
            for entry in fs::read_dir(next)? {
                let entry = entry?;
                if entry.file_type()?.is_file()
                    && entry.file_name().eq_ignore_ascii_case("metadata.json")
                {
                    fs::remove_file(entry.path())?;
                }
            }
            return Ok((read_formats(db)?, Some(old), dest));
        };
        let valid = tables_for_book(db)?;
        let mut restored_custom = std::collections::HashSet::new();
        for t in snapshot {
            // These dictionary row IDs can be reclaimed by calibre while the book
            // is in the bin. Recreate the links by name after restoring the book row.
            if matches!(
                t.name.as_str(),
                "books_authors_link"
                    | "books_languages_link"
                    | "books_publishers_link"
                    | "books_ratings_link"
                    | "books_series_link"
                    | "books_tags_link"
            ) || t.name.starts_with("books_custom_column_") && t.name.ends_with("_link")
            {
                continue;
            }
            if !valid.contains(&t.name) {
                if t.name.starts_with("custom_column_") {
                    continue;
                }
                return Err(
                    format!("Library schema changed while book was in Trash: {}", t.name).into(),
                );
            }
            if t.name.starts_with("custom_column_") {
                restored_custom.insert(t.name.clone());
            }
            if t.name == "books_pages_link" {
                db.execute("DELETE FROM books_pages_link WHERE book=?", [id])?;
            }
            let live_cols: std::collections::HashSet<String> = db
                .prepare(&format!("PRAGMA table_info({})", sql_ident(&t.name)))?
                .query_map([], |r| r.get::<_, String>(1))?
                .collect::<rusqlite::Result<_>>()?;
            let keep: Vec<_> = t
                .columns
                .iter()
                .enumerate()
                .filter(|(_, c)| {
                    (t.name == "books" || c.as_str() != "id") && live_cols.contains(*c)
                })
                .collect();
            if keep.is_empty() {
                continue;
            }
            let sql = format!(
                "INSERT INTO {} ({}) VALUES ({})",
                sql_ident(&t.name),
                keep.iter()
                    .map(|(_, c)| sql_ident(c))
                    .collect::<Vec<_>>()
                    .join(","),
                vec!["?"; keep.len()].join(",")
            );
            for row in t.rows {
                if row.len() != t.columns.len() {
                    return Err("Invalid trashed record".into());
                }
                let vals: Vec<_> = row
                    .into_iter()
                    .enumerate()
                    .filter(|(i, _)| keep.iter().any(|(j, _)| i == j))
                    .map(|(_, c)| c.value())
                    .collect();
                db.execute(&sql, rusqlite::params_from_iter(&vals))?;
                if t.name == "books" {
                    for key in ["uuid", "sort"] {
                        if let Some(pos) = keep.iter().position(|(_, c)| c.as_str() == key) {
                            db.execute(
                                &format!("UPDATE books SET {key}=? WHERE id=?"),
                                params![vals[pos], id],
                            )?;
                        }
                    }
                }
            }
        }
        crate::recovery::restore_trash_links(root, db, &old, id, &restored_custom, pruned)?;
        Ok((read_formats(db)?, Some(old), PathBuf::from(dest)))
    })?;
    for fmt in &restored_formats {
        crate::full_text::notify_calibre_fts(root, id, Some(fmt));
    }
    Ok(())
}
pub fn removed(root: &Path) -> Result<Vec<i64>> {
    journal::recover(root)?;
    let folder = path_inside(root, Path::new(".caltrash/b"))?;
    let mut ids = Vec::new();
    if folder.is_dir() {
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            if entry.file_type()?.is_dir()
                && let Ok(id) = entry.file_name().to_string_lossy().parse::<i64>()
                && entry
                    .path()
                    .join("metadata.opf")
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file())
            {
                ids.push(id);
            }
        }
    }
    ids.sort_unstable_by(|a, b| b.cmp(a));
    Ok(ids)
}

const DEFAULT_FILENAME_PATTERN: &str = r"(?P<title>.+) - (?P<author>[^_]+)";

fn swap_author_name(name: &str) -> String {
    let trimmed = name.trim();
    if let Some((last, first)) = trimmed.split_once(',') {
        let f = first.trim();
        let l = last.trim();
        if !f.is_empty() && !l.is_empty() {
            return format!("{f} {l}");
        }
    }
    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    if parts.len() >= 2 {
        let (head, last) = parts.split_at(parts.len() - 1);
        return format!("{}, {}", last[0], head.join(" "));
    }
    trimmed.to_owned()
}

fn parse_filename_into_import(source: &Path, mi: &mut Import, pattern: &str, swap_authors: bool) {
    let stem = source
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .replace('_', " ")
        .trim()
        .to_owned();
    if stem.is_empty() {
        if mi.title.trim().is_empty() {
            mi.title = "Unknown".into();
        }
        return;
    }
    let re = regex::Regex::new(pattern)
        .or_else(|_| regex::Regex::new(DEFAULT_FILENAME_PATTERN))
        .expect("default filename pattern");
    if let Some(caps) = re.captures(&stem) {
        if mi.title.trim().is_empty()
            && let Some(t) = caps
                .name("title")
                .map(|m| m.as_str().trim())
                .filter(|s| !s.is_empty())
        {
            mi.title = t.to_owned();
        }
        if mi.authors.is_empty()
            && let Some(raw_auth) = caps
                .name("author")
                .map(|m| m.as_str().trim())
                .filter(|s| !s.is_empty())
        {
            let mut authors = bindery_formats::split_authors_with_tweak(raw_auth);
            if swap_authors {
                for a in &mut authors {
                    *a = swap_author_name(a);
                }
            }
            mi.authors = authors;
        }
        for group in ["series", "series_index", "publisher", "comments"] {
            if !mi.fields.contains_key(group)
                && let Some(val) = caps
                    .name(group)
                    .map(|m| m.as_str().trim())
                    .filter(|s| !s.is_empty())
            {
                if group == "series_index" && !val.parse::<f64>().is_ok_and(f64::is_finite) {
                    continue;
                }
                mi.fields.insert(group.into(), val.to_owned());
            }
        }
        if !mi.fields.contains_key("pubdate")
            && let Some(val) = caps
                .name("published")
                .or_else(|| caps.name("pubdate"))
                .map(|m| m.as_str().trim())
                .filter(|s| !s.is_empty())
            && let Ok(norm) = normalize_pubdate(val)
        {
            mi.fields.insert("pubdate".into(), norm);
        }
        if let Some(isbn) = caps
            .name("isbn")
            .map(|m| m.as_str().trim())
            .filter(|s| !s.is_empty())
        {
            let mut ids: BTreeMap<String, String> = mi
                .fields
                .get("identifiers")
                .and_then(|raw| bindery_formats::split_identifier_pairs(raw).ok())
                .unwrap_or_default()
                .into_iter()
                .collect();
            ids.entry("isbn".into())
                .or_insert_with(|| normalize_isbn(isbn));
            if let Ok(json) = serde_json::to_string(&ids) {
                mi.fields.insert("identifiers".into(), json);
            }
        }
    }
    if mi.title.trim().is_empty() {
        mi.title = stem;
    }
}

/// Attach the original file even when it has no embedded metadata.
pub fn import_file(root: &Path, source: &Path) -> Result<(i64, Option<String>)> {
    let (mi, warning) = read_import(source);
    Ok((add(root, source, &mi)?, warning))
}
pub fn read_import(source: &Path) -> (Import, Option<String>) {
    let global = crate::preferences::read_json("global.py.json");
    let read_file_meta = global["read_file_metadata"].as_bool().unwrap_or(true);
    let filename_pattern = global["filename_pattern"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_FILENAME_PATTERN);
    let swap_authors = global["swap_author_names"].as_bool().unwrap_or(false);

    let (mut mi, warning) = if read_file_meta {
        match bindery_formats::read_metadata(source) {
            Ok(m) => (Import::from(m), None),
            Err(e) => (
                Import::default(),
                Some(format!("Used the filename for {} ({e})", source.display())),
            ),
        }
    } else {
        (Import::default(), None)
    };
    if !read_file_meta || mi.title.trim().is_empty() {
        parse_filename_into_import(source, &mut mi, filename_pattern, swap_authors);
    }

    let extra_tags: Vec<String> = match &global["new_book_tags"] {
        serde_json::Value::Array(items) => items
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect(),
        serde_json::Value::String(s) => s
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    };
    if !extra_tags.is_empty() {
        let mut tags: Vec<String> = mi
            .fields
            .get("tags")
            .map(|existing| csv(existing).map(str::to_owned).collect())
            .unwrap_or_default();
        for tag in extra_tags {
            let lower = tag.to_lowercase();
            if !tags.iter().any(|t| t.to_lowercase() == lower) {
                tags.push(tag);
            }
        }
        if !tags.is_empty() {
            mi.fields.insert("tags".into(), tags.join(", "));
        }
    }
    (mi, warning)
}

impl From<bindery_formats::BookMetadata> for Import {
    fn from(m: bindery_formats::BookMetadata) -> Self {
        let mut mi = Self {
            title: m.title,
            authors: m.authors,
            cover: m.cover,
            ..Self::default()
        };
        for (key, v) in [
            ("series", m.series),
            ("author_sort", m.author_sort),
            ("title_sort", m.title_sort),
            ("rating", m.rating.map(|v| (v / 2.).to_string())),
            (
                "pubdate",
                m.pubdate.and_then(|pd| normalize_pubdate(&pd).ok()),
            ),
            ("comments", m.comments),
            ("publisher", m.publisher),
            ("series_index", m.series_index.map(|i| i.to_string())),
        ] {
            if let Some(v) = v {
                mi.fields.insert(key.into(), v);
            }
        }
        if !m.tags.is_empty() {
            mi.fields.insert("tags".into(), m.tags.join(", "));
        }
        let codes = m
            .languages
            .iter()
            .filter_map(|v| crate::languages::canonical(v))
            .collect::<Vec<_>>();
        if !codes.is_empty() {
            mi.fields.insert("languages".into(), codes.join(", "));
        }
        if !m.identifiers.is_empty()
            && let Ok(json) = serde_json::to_string(&m.identifiers)
        {
            mi.fields.insert("identifiers".into(), json);
        }
        mi
    }
}
pub const UNDEFINED_DATE: &str = "0101-01-01 00:00:00+00:00";

/// Normalize valid ISBN-10/ISBN-13 identifiers by stripping hyphens and whitespace
/// (and uppercasing trailing `X`), matching calibre's `check_isbn` normalization.
/// Non-ISBN values (including degenerate all-equal digits like `"0000000000"`) are
/// returned trimmed as-is.
pub fn normalize_isbn(raw: &str) -> String {
    bindery_formats::normalize_isbn(raw).unwrap_or_else(|| raw.trim().to_owned())
}

/// Canonicalize an ISBN for duplicate matching, converting valid ISBN-10 values
/// into their equivalent ISBN-13 so both editions group together.
pub(crate) fn isbn_duplicate_key(raw: &str) -> Option<String> {
    if let Some(norm) = bindery_formats::normalize_isbn(raw) {
        if norm.len() == 10 {
            let prefix = format!("978{}", &norm[..9]);
            let sum13: u32 = prefix
                .bytes()
                .enumerate()
                .map(|(i, b)| {
                    let w = if i.is_multiple_of(2) { 1 } else { 3 };
                    w * u32::from(b - b'0')
                })
                .sum();
            let check = (10 - (sum13 % 10)) % 10;
            return Some(format!("{prefix}{check}"));
        }
        return Some(norm);
    }
    let norm: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    (norm.len() >= 10).then_some(norm)
}

/// Current calendar date in the user's local timezone (`YYYY-MM-DD`).
pub fn local_today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

/// Normalize a publication date string to Calibre's canonical SQLite UTC timestamp
/// (`YYYY-MM-DD HH:MM:SS+00:00`), using UTC noon (`12:00:00+00:00`) for date-only
/// and UTC-midnight inputs so no timezone from UTC-12 to UTC+12 ever shifts the day.
/// Empty or `0101-*` inputs map to `UNDEFINED_DATE`.
pub fn normalize_pubdate(raw: &str) -> Result<String> {
    let s = raw.trim();
    if is_undefined_datetime(s) {
        return Ok(UNDEFINED_DATE.to_owned());
    }
    normalize_datetime_inner(s, true)
}

pub(crate) fn local_naive_to_utc(naive: chrono::NaiveDateTime) -> chrono::DateTime<chrono::Utc> {
    use chrono::{Local, TimeDelta, TimeZone};
    match Local.from_local_datetime(&naive) {
        chrono::LocalResult::Single(dt) => dt.to_utc(),
        chrono::LocalResult::Ambiguous(earliest, _) => earliest.to_utc(),
        chrono::LocalResult::None => {
            for shift_mins in [60, -60, 120, -120] {
                if let Some(shifted) = naive.checked_add_signed(TimeDelta::minutes(shift_mins))
                    && let Some(dt) = Local.from_local_datetime(&shifted).earliest()
                {
                    return dt.to_utc();
                }
            }
            naive.and_utc()
        }
    }
}

pub(crate) fn normalize_iso_string(s: &str) -> String {
    let mut iso = if s.len() > 10 && matches!(s.as_bytes()[10], b' ' | b't') {
        format!("{}T{}", &s[..10], &s[11..])
    } else {
        s.to_owned()
    };
    if iso.ends_with('z') {
        iso.pop();
        iso.push('Z');
    }
    let bytes = iso.as_bytes();
    if bytes.len() >= 5
        && matches!(bytes[bytes.len() - 5], b'+' | b'-')
        && bytes[bytes.len() - 4..].iter().all(u8::is_ascii_digit)
    {
        let colon_pos = iso.len() - 2;
        iso.insert(colon_pos, ':');
    }
    iso
}

pub(crate) fn iso_with_tz(raw: &str) -> String {
    let mut iso = normalize_iso_string(raw);
    if iso.get(10..).is_some_and(|v| !v.contains(['+', '-', 'Z'])) {
        iso.push_str("+00:00");
    }
    iso
}

/// Normalize a non-empty date or ISO-8601 timestamp to Calibre's canonical SQLite
/// UTC format (`YYYY-MM-DD HH:MM:SS+00:00`). Bare date-only inputs (`YYYY`, `YYYY-MM`,
/// `YYYY-MM-DD`) normalize to UTC noon; explicit full timestamps preserve their time.
pub fn normalize_datetime(raw: &str) -> Result<String> {
    normalize_datetime_inner(raw, false)
}

fn normalize_datetime_inner(raw: &str, shift_utc_midnight: bool) -> Result<String> {
    use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, Timelike, Utc};
    let s = raw.trim();
    if s.is_empty() {
        return Err("Enter an ISO date or timestamp".into());
    }
    if s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()) {
        let year: i32 = s.parse().map_err(|_| "Enter a valid year (YYYY)")?;
        if (1..=9999).contains(&year) {
            return Ok(format!("{year:04}-01-01 12:00:00+00:00"));
        }
    }
    if s.len() == 7
        && s.as_bytes()[4] == b'-'
        && let Ok(d) = NaiveDate::parse_from_str(&format!("{s}-15"), "%Y-%m-%d")
    {
        return Ok(format!("{} 12:00:00+00:00", d.format("%Y-%m-%d")));
    }
    if s.len() == 10
        && let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d")
    {
        return Ok(format!("{} 12:00:00+00:00", d.format("%Y-%m-%d")));
    }
    let iso = normalize_iso_string(s);
    if let Ok(dt) = DateTime::parse_from_rfc3339(&iso) {
        let utc = dt.with_timezone(&Utc);
        if shift_utc_midnight
            && dt.offset().local_minus_utc() == 0
            && utc.hour() == 0
            && utc.minute() == 0
            && utc.second() == 0
            && utc.year() > 101
        {
            return Ok(format!("{} 12:00:00+00:00", utc.format("%Y-%m-%d")));
        }
        return Ok(utc.format("%Y-%m-%d %H:%M:%S+00:00").to_string());
    }
    if let Ok(ndt) = NaiveDateTime::parse_from_str(&iso, "%Y-%m-%dT%H:%M:%S%.f") {
        if shift_utc_midnight
            && ndt.hour() == 0
            && ndt.minute() == 0
            && ndt.second() == 0
            && ndt.year() > 101
        {
            return Ok(format!("{} 12:00:00+00:00", ndt.format("%Y-%m-%d")));
        }
        return Ok(ndt.format("%Y-%m-%d %H:%M:%S+00:00").to_string());
    }
    Err("Enter a valid date (YYYY-MM-DD, YYYY-MM, YYYY, or ISO timestamp)".into())
}

/// Return whether a date/datetime string represents an empty or Calibre undefined sentinel
/// (`0101-01-01 UTC` or any timezone-shifted / naive representation with year `<= 101`).
pub fn is_undefined_datetime(raw: &str) -> bool {
    use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, Utc};
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("none")
        || trimmed.starts_with("0101-")
        || trimmed == "0101"
    {
        return true;
    }
    let iso = normalize_iso_string(trimmed);
    if let Ok(dt) = DateTime::parse_from_rfc3339(&iso)
        .or_else(|_| DateTime::parse_from_str(&iso, "%Y-%m-%dT%H:%M%:z"))
    {
        return dt.with_timezone(&Utc).year() <= 101;
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(&iso, fmt) {
            return naive.year() <= 101;
        }
    }
    if let Ok(date) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        return date.year() <= 101;
    }
    false
}

/// Parse a stored ISO-8601 / SQLite timestamp into `(utc_datetime, is_utc_midnight)`.
/// `is_utc_midnight` is true for date-only values (`YYYY-MM-DD`) and explicit UTC/naive
/// midnight values so callers can avoid shifting calendar dates in Western timezones.
pub(crate) fn parse_utc_preserving_midnight(
    raw: &str,
) -> Option<(chrono::DateTime<chrono::Utc>, bool)> {
    use chrono::{DateTime, NaiveDate, NaiveDateTime, Timelike, Utc};
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let iso = normalize_iso_string(trimmed);
    if let Ok(dt) = DateTime::parse_from_rfc3339(&iso) {
        let utc = dt.with_timezone(&Utc);
        let utc_midnight = dt.offset().local_minus_utc() == 0
            && utc.hour() == 0
            && utc.minute() == 0
            && utc.second() == 0
            && utc.nanosecond() == 0;
        return Some((utc, utc_midnight));
    }
    if let Ok(dt) = NaiveDateTime::parse_from_str(&iso, "%Y-%m-%dT%H:%M:%S%.f") {
        let utc_midnight =
            dt.hour() == 0 && dt.minute() == 0 && dt.second() == 0 && dt.nanosecond() == 0;
        return Some((dt.and_utc(), utc_midnight));
    }
    NaiveDate::parse_from_str(trimmed, "%Y-%m-%d")
        .ok()?
        .and_hms_opt(12, 0, 0)
        .map(|dt| (dt.and_utc(), true))
}

/// Format a stored `pubdate` / `datetime` string for display as a calendar date (`YYYY-MM-DD`)
/// without ever shifting a UTC-midnight date back by one day in Western timezones.
pub fn display_date(raw: &str) -> String {
    use chrono::Local;
    let s = raw.trim();
    if is_undefined_datetime(s) {
        return String::new();
    }
    if let Some((utc, utc_midnight)) = parse_utc_preserving_midnight(s) {
        return if utc_midnight {
            utc.format("%Y-%m-%d").to_string()
        } else {
            utc.with_timezone(&Local).format("%Y-%m-%d").to_string()
        };
    }
    s.chars().take(10).collect()
}

impl Import {
    pub(crate) fn into_edit(mut self) -> (BTreeMap<String, String>, Option<Vec<u8>>) {
        if !self.title.trim().is_empty() {
            self.fields.insert("title".into(), self.title);
        }
        if !self.authors.is_empty() {
            self.fields
                .insert("authors".into(), join_authors(&self.authors));
        }
        (self.fields, self.cover)
    }
}

#[cfg(test)]
mod tests {
    use super::{UNDEFINED_DATE, display_date, is_undefined_datetime, normalize_pubdate};

    #[test]
    fn is_undefined_datetime_and_display_date_handle_shifted_and_short_sentinels() {
        for sentinel in [
            "",
            "None",
            "none",
            UNDEFINED_DATE,
            "0101",
            "0101-01-01",
            "0101-01-01T00:00:00Z",
            "0100-12-31T00:00:00Z",
            "0100-12-31T18:00:00-06:00",
            "0100-12-31 18:00:00-06:00",
            "0100-12-31 18:00:00-0600",
            "0100-12-31 18:00",
            "0100-12-31T18:00",
            "0100-12-31",
        ] {
            assert!(is_undefined_datetime(sentinel), "input={sentinel:?}");
            assert_eq!(display_date(sentinel), "", "input={sentinel:?}");
            assert_eq!(
                normalize_pubdate(sentinel).unwrap(),
                UNDEFINED_DATE,
                "normalize_pubdate({sentinel:?})"
            );
        }
        for real in [
            "1965-08-01T00:00:00Z",
            "2024-05-01 12:00:00+00:00",
            "2024-05-01 18:00",
            "2024-05-01",
        ] {
            assert!(!is_undefined_datetime(real), "input={real:?}");
            assert!(!display_date(real).is_empty(), "input={real:?}");
        }
        assert_eq!(display_date("1965-08-01T00:00:00Z"), "1965-08-01");
        assert_eq!(display_date("2024-05-01"), "2024-05-01");
    }

    #[test]
    fn edit_skips_empty_identifier_values_and_keeps_search_in_sync() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("No ISBN.txt");
        std::fs::write(&src, b"body").unwrap();
        let (book_id, _) = crate::import_file(&root, &src).unwrap();

        let fields = std::collections::BTreeMap::from([(
            "identifiers".to_owned(),
            "isbn:, amazon:B001".to_owned(),
        )]);
        crate::edit(&root, book_id, &fields, None).unwrap();

        let meta = crate::metadata(&root, book_id).unwrap();
        assert_eq!(
            meta["identifiers"],
            serde_json::json!({"amazon": "B001"}),
            "empty identifier values must not be written to SQLite"
        );
        let lib = crate::library::Library::open(&root).unwrap();
        assert!(!lib.search("isbn:true").matches(&lib.books[0]));
        assert!(!lib.search("identifiers:isbn:true").matches(&lib.books[0]));
        assert!(lib.search("identifiers:amazon:true").matches(&lib.books[0]));
    }

    #[test]
    fn trash_fallback_restore_removes_mixed_case_metadata_json() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, b"body").unwrap();
        let id = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Restored".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
        )
        .unwrap();

        crate::remove(&root, id).unwrap();
        {
            let db = crate::connect(&root).unwrap();
            db.execute("DELETE FROM rune_trash WHERE id=?", [id])
                .unwrap();
        }
        let trash_dir = root.join(format!(".caltrash/b/{id}"));
        std::fs::write(trash_dir.join("Metadata.JSON"), br#"{"title":"Restored"}"#).unwrap();

        crate::restore_book(&root, id).unwrap();
        let meta = crate::metadata(&root, id).unwrap();
        let restored_dir = root.join(meta["path"].as_str().unwrap());
        let has_meta_json = std::fs::read_dir(&restored_dir)
            .unwrap()
            .filter_map(std::result::Result::ok)
            .any(|e| e.file_name().eq_ignore_ascii_case("metadata.json"));
        assert!(!has_meta_json);
        let report = crate::check::library(&root).unwrap();
        assert!(report.is_empty(), "{report:?}");
    }

    #[test]
    fn rgba_cover_composites_over_white_and_honors_maximum_cover_size_tweak() {
        if !crate::run_with_isolated_config(
            "metadata::tests::rgba_cover_composites_over_white_and_honors_maximum_cover_size_tweak",
            "BINDERY_COVER_MAX_SIZE_CHILD",
        ) {
            return;
        }
        let cfg = crate::preferences::config_dir().unwrap();
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(
            cfg.join("tweaks.json"),
            r#"{"maximum_cover_size": [40, 60]}"#,
        )
        .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, b"body").unwrap();

        // 100x200 fully transparent RGBA PNG: must downscale proportionally to 30x60
        // and composite alpha over white (not solid black!).
        let rgba = image::RgbaImage::from_pixel(100, 200, image::Rgba([0, 0, 0, 0]));
        let mut png_bytes = Vec::new();
        image::DynamicImage::ImageRgba8(rgba)
            .write_to(
                &mut std::io::Cursor::new(&mut png_bytes),
                image::ImageFormat::Png,
            )
            .unwrap();

        let id = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "CoverTest".into(),
                authors: vec!["Author".into()],
                cover: Some(png_bytes),
                ..Default::default()
            },
        )
        .unwrap();
        let meta = crate::metadata(&root, id).unwrap();
        let cover_path = root.join(meta["path"].as_str().unwrap()).join("cover.jpg");
        let saved = image::open(&cover_path).unwrap().to_rgb8();
        assert_eq!(saved.dimensions(), (30, 60));
        let px = saved.get_pixel(15, 30);
        assert!(
            px[0] > 240 && px[1] > 240 && px[2] > 240,
            "transparent RGBA must composite over white, got {:?}",
            px
        );
    }

    #[test]
    fn filename_import_splits_authors_with_tweak_validates_series_index_and_auto_increments() {
        if !crate::run_with_isolated_config(
            "metadata::tests::filename_import_splits_authors_with_tweak_validates_series_index_and_auto_increments",
            "BINDERY_FILENAME_IMPORT_TWEAKS_CHILD",
        ) {
            return;
        }
        let cfg = crate::preferences::config_dir().unwrap();
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(
            cfg.join("global.py.json"),
            r#"{"read_file_metadata": false, "filename_pattern": "(?P<title>[^-]+) - (?P<author>[^-]+) - (?P<series>[^-]+) - (?P<series_index>.+)"}"#,
        )
        .unwrap();
        std::fs::write(
            cfg.join("tweaks.json"),
            r#"{"use_series_auto_increment_tweak_when_importing": true, "series_index_auto_increment": "next"}"#,
        )
        .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();

        // First book establishes Saga #2.0
        let f1 = dir.path().join("First - Alice and Bob - Saga - 2.txt");
        std::fs::write(&f1, b"one").unwrap();
        let (id1, _) = crate::import_file(&root, &f1).unwrap();
        let m1 = crate::metadata(&root, id1).unwrap();
        assert_eq!(m1["authors"], serde_json::json!(["Alice", "Bob"]));
        assert_eq!(m1["series"], "Saga");
        assert_eq!(m1["series_index"], 2.0);

        // Second book has non-numeric series_index ("Special"): must NOT abort import,
        // and because series_index is omitted + use_series_auto_increment_tweak_when_importing=true,
        // it auto-increments to 3.0!
        let f2 = dir
            .path()
            .join("Second - Carol with Dave - Saga - Special.txt");
        std::fs::write(&f2, b"two").unwrap();
        let (id2, _) = crate::import_file(&root, &f2).unwrap();
        let m2 = crate::metadata(&root, id2).unwrap();
        assert_eq!(m2["authors"], serde_json::json!(["Carol", "Dave"]));
        assert_eq!(m2["series"], "Saga");
        assert_eq!(m2["series_index"], 3.0);

        // Degenerate all-zero ISBN-10 must NOT be normalized as valid ISBN.
        assert_eq!(crate::normalize_isbn("000-0-00-0000"), "000-0-00-0000");
        assert_eq!(crate::normalize_isbn("0-306-40615-2"), "0306406152");
    }

    #[test]
    fn legacy_null_book_uuid_is_backfilled_and_matched_by_duplicate_detection() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let f1 = dir.path().join("dune.txt");
        let f2 = dir.path().join("dune.md");
        std::fs::write(&f1, b"one").unwrap();
        std::fs::write(&f2, b"two").unwrap();
        let id = crate::add(
            &root,
            &f1,
            &crate::Import {
                title: "Dune".into(),
                authors: vec!["Frank Herbert".into()],
                ..Default::default()
            },
        )
        .unwrap();
        // Simulate legacy book row with uuid IS NULL.
        {
            let db = crate::connect(&root).unwrap();
            db.execute("UPDATE books SET uuid = NULL WHERE id = ?1", [id])
                .unwrap();
        }
        let editions = crate::same_title_editions(&root, "Dune").unwrap();
        assert_eq!(editions.len(), 1);
        assert_eq!(editions[0].0, id);
        assert!(
            !editions[0].1.is_empty(),
            "schema::upgrade should backfill uuid"
        );
    }

    #[test]
    fn last_free_series_index_fallback_preserves_fractional_max() {
        let tweak = serde_json::json!("last_free");
        assert_eq!(super::compute_next_series_index(&[0.5], &tweak), 1.5);
        assert_eq!(
            super::compute_next_series_index(&[1.0, 2.0, 2.5], &tweak),
            3.5
        );
        assert_eq!(super::compute_next_series_index(&[1.0, 2.5], &tweak), 2.0);
        assert_eq!(super::compute_next_series_index(&[1.0, 2.0], &tweak), 3.0);
    }
}
