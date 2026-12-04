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
        .trim()
        .trim_matches('.')
        .trim_end()
        .to_owned();
    if name.is_empty() {
        name = "Unknown".into();
    }
    if [
        "CON", "AUX", "PRN", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ]
    .contains(
        &name
            .split('.')
            .next()
            .unwrap_or("")
            .to_ascii_uppercase()
            .as_str(),
    ) {
        name.push('w');
    }
    name
}
fn directory(id: i64, title: &str, author: &str) -> PathBuf {
    PathBuf::from(component(author, 95)).join(format!("{} ({id})", component(title, 95)))
}
fn basename(title: &str, author: &str) -> String {
    format!("{} - {}", component(title, 70), component(author, 70))
}
/// Stock calibre's default comma sort. Preserve spelling of suffixes and corporate authors.
fn author_sort(name: &str) -> String {
    let mut brackets = [0usize; 3];
    let mut stripped = String::with_capacity(name.len());
    for ch in name.chars() {
        match ch {
            '(' => brackets[0] += 1,
            '[' => brackets[1] += 1,
            '{' => brackets[2] += 1,
            ')' => brackets[0] = brackets[0].saturating_sub(1),
            ']' => brackets[1] = brackets[1].saturating_sub(1),
            '}' => brackets[2] = brackets[2].saturating_sub(1),
            _ if brackets == [0; 3] => stripped.push(ch),
            _ => {}
        }
    }
    let words: Vec<_> = stripped.split_whitespace().collect();
    if stripped.contains(',') || words.len() < 2 {
        return name.to_owned();
    }
    const COPY: &[&str] = &["agency", "corporation", "company", "co.", "council", "committee",
        "inc.", "institute", "national", "society", "club", "team", "software", "games", "entertainment", "media", "studios"];
    let lower: Vec<_> = words.iter().map(|s| s.to_lowercase()).collect();
    if lower.iter().any(|s| COPY.contains(&s.as_str())) {
        return name.to_owned();
    }
    const PREFIX: &[&str] = &["mr", "mrs", "ms", "dr", "prof"];
    const SUFFIX: &[&str] = &["jr", "sr", "inc", "ph.d", "phd", "md", "m.d", "i", "ii", "iii", "iv", "junior", "senior"];
    let listed = |word: &str, choices: &[&str]| choices.contains(&word.strip_suffix('.').unwrap_or(word));
    let Some(first) = lower.iter().position(|s| !listed(s, PREFIX)) else { return name.to_owned() };
    let Some(last) = (first..words.len()).rfind(|&i| !listed(&lower[i], SUFFIX)) else { return name.to_owned() };
    let mut pieces = vec![words[last].to_owned()];
    if last > first {
        pieces[0].push(',');
        pieces.extend(words[first..last].iter().map(|s| (*s).to_owned()));
    }
    pieces.extend(words[last+1..].iter().map(|s| (*s).to_owned()));
    pieces.join(" ")
}

/// Use the calibre author record's sort override when it exists.
pub fn sort_authors(root: &Path, authors: &[String]) -> Result<String> {
    use rusqlite::OptionalExtension;
    let db = Connection::open_with_flags(
        journal::path_inside(root, Path::new("metadata.db"))?,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let mut stmt = db.prepare("SELECT sort FROM authors WHERE name=? COLLATE NOCASE")?;
    let mut result = Vec::with_capacity(authors.len());
    for name in authors {
        let existing: Option<Option<String>> = stmt.query_row(
            [name.replace(',', "|")], |r| r.get(0),
        ).optional()?;
        result.push(existing.flatten().filter(|s| !s.is_empty()).unwrap_or_else(|| author_sort(name)));
    }
    Ok(result.join(" & "))
}
pub use calibre_formats::split_authors;
fn csv(s: &str) -> impl Iterator<Item = &str> {
    s.split(',').map(str::trim).filter(|s| !s.is_empty())
}
fn replace_links(db: &Connection, id: i64, kind: &str, values: &[String]) -> Result<()> {
    let (table, col, fk) = match kind {
        "authors" => ("authors", "name", "author"),
        "tags" => ("tags", "name", "tag"),
        "publisher" => ("publishers", "name", "publisher"),
        "series" => ("series", "name", "series"),
        "rating" => ("ratings", "rating", "rating"),
        "languages" => ("languages", "lang_code", "lang_code"),
        _ => return Err("Unknown metadata relation".into()),
    };
    let links = format!("books_{table}_link");
    db.execute(&format!("DELETE FROM {links} WHERE book=?"), [id])?;
    for (idx, v) in values.iter().enumerate() {
        let value = if kind == "authors" {
            v.replace(',', "|")
        } else {
            v.clone()
        };
        if kind == "authors" {
            db.execute(
                "INSERT OR IGNORE INTO authors(name,sort) VALUES (?1,?2)",
                params![value, author_sort(v)],
            )?;
        } else {
            db.execute(
                &format!("INSERT OR IGNORE INTO {table}({col}) VALUES (?)"),
                [&value],
            )?;
        }
        let target: i64 = db.query_row(
            &format!("SELECT id FROM {table} WHERE {col}=?"),
            [&value],
            |r| r.get(0),
        )?;
        if kind == "languages" {
            db.execute("INSERT OR IGNORE INTO books_languages_link(book,lang_code,item_order) VALUES(?,?,?)",params![id,target,i64::try_from(idx)?])?;
        } else {
            db.execute(
                &format!("INSERT OR IGNORE INTO {links}(book,{fk}) VALUES(?,?)"),
                params![id, target],
            )?;
        }
    }
    if kind == "authors" {
        db.execute(
            "UPDATE books SET author_sort=? WHERE id=?",
            params![
                values
                    .iter()
                    .map(|s| author_sort(s))
                    .collect::<Vec<_>>()
                    .join(" & "),
                id
            ],
        )?;
    }
    Ok(())
}
pub(crate) fn apply(db: &Connection, id: i64, fields: &BTreeMap<String, String>) -> Result<()> {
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
                replace_links(db, id, k, &a)?;
            }
            "tags" => replace_links(db, id, k, &csv(v).map(String::from).collect::<Vec<_>>())?,
            "series" | "publisher" => replace_links(
                db,
                id,
                k,
                &[v.trim().to_owned()]
                    .into_iter()
                    .filter(|v| !v.is_empty())
                    .collect::<Vec<_>>(),
            )?,
            "series_index" => {
                let n: f64 = v.parse()?;
                if !n.is_finite() {
                    return Err("Invalid series number".into());
                }
                db.execute("UPDATE books SET series_index=? WHERE id=?", params![n, id])?;
            }
            "rating" => {
                let n: f64 = v.parse()?;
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
                )?;
            }
            "languages" => {
                let mut codes = Vec::new();
                for v in csv(v) {
                    let v = v.to_ascii_lowercase();
                    let lang = isolang::Language::from_639_1(&v)
                        .or_else(|| isolang::Language::from_639_3(&v))
                        .ok_or_else(|| format!("Unknown language code {v}"))?;
                    codes.push(lang.to_639_3().into());
                }
                replace_links(db, id, k, &codes)?;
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
                for pair in csv(v) {
                    let (k, v) = pair.split_once(':').ok_or("Invalid identifier")?;
                    if k.trim().is_empty() || v.trim().is_empty() {
                        return Err("Empty identifier type or value".into());
                    }
                    db.execute(
                        "INSERT OR REPLACE INTO identifiers(book,type,val) VALUES(?,?,?)",
                        params![id, k.trim().to_lowercase(), v.trim()],
                    )?;
                }
            }
            "author_sort" | "title_sort" => (),
            "pubdate" => {
                db.execute("UPDATE books SET pubdate=? WHERE id=?", params![v, id])?;
            }
            k if k.starts_with('#') => crate::custom::columns(db)?
                .into_iter()
                .find(|c| c.key == k)
                .ok_or_else(|| format!("Unknown custom column {k}"))?
                .set(db, id, v)?,
            _ => return Err(format!("Unknown metadata field {k}").into()),
        }
    }
    // Explicit sort overrides must follow title/author triggers.
    if let Some(sort) = fields.get("title_sort") {
        db.execute("UPDATE books SET sort=? WHERE id=?", params![sort, id])?;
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
fn write_cover(db: &Connection, id: i64, next: &Path, cover: Option<&[u8]>) -> Result<()> {
    let path = next.join("cover.jpg");
    // Staged books share hardlinks with their original; always install a fresh inode.
    if path.exists() {
        fs::remove_file(&path)?;
    }
    if let Some(data) = cover {
        let image = image::load_from_memory(data)?;
        if data.starts_with(&[0xff, 0xd8, 0xff]) {
            fs::write(&path, data)?;
        } else {
            image
                .to_rgb8()
                .save_with_format(path, image::ImageFormat::Jpeg)?;
        }
    }
    db.execute(
        "UPDATE books SET has_cover=? WHERE id=?",
        params![cover.is_some(), id],
    )?;
    Ok(())
}
fn extension(src: &Path) -> Result<String> {
    let ext = src
        .extension()
        .and_then(|s| s.to_str())
        .ok_or("The file has no format extension")?
        .to_ascii_lowercase();
    if ext.len() > 32 || !ext.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err("Invalid format extension".into());
    }
    Ok(ext)
}

pub fn attach_format(root: &Path, id: i64, src: &Path, replace: bool) -> Result<()> {
    let ext = extension(src)?;
    let fmt = ext.to_ascii_uppercase();
    journal::write_book(root, |db, next| {
        let old: PathBuf = PathBuf::from(db.query_row::<String, _, _>(
            "SELECT path FROM books WHERE id=?",
            [id],
            |r| r.get(0),
        )?);
        let existing: Option<String> = db
            .query_row(
                "SELECT name FROM data WHERE book=? AND format=?",
                params![id, fmt],
                |r| r.get(0),
            )
            .optional()?;
        if existing.is_some() && !replace {
            return Err(format!("Book {id} already has a {fmt} format").into());
        }
        journal::stage(root, &old, next)?;
        let stem = match existing {
            Some(s) => s,
            None => {
                let (t, a) = title_author(db, id)?;
                basename(&t, &a)
            }
        };
        let target = path_inside(next, Path::new(&format!("{stem}.{ext}")))?;
        let mut fresh = tempfile::NamedTempFile::new_in(next)?;
        let size = std::io::copy(&mut fs::File::open(src)?, fresh.as_file_mut())?;
        fresh.as_file().sync_all()?;
        fresh.persist(target)?;
        db.execute("INSERT INTO data(book,format,name,uncompressed_size) VALUES(?,?,?,?) ON CONFLICT(book,format) DO UPDATE SET uncompressed_size=excluded.uncompressed_size",params![id,fmt,stem,i64::try_from(size)?])?;
        apply(db, id, &BTreeMap::new())?;
        crate::opf::save(db, id, next)?;
        Ok(((), Some(old.clone()), old))
    })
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
    let format = src
        .map(|path| extension(path).map(|ext| (path, ext)))
        .transpose()?;
    let result = journal::write_book(root, |db, next| {
        let title = mi.title.trim();
        let title = if title.is_empty() {
            src.and_then(Path::file_stem)
                .and_then(|s| s.to_str())
                .unwrap_or("Unknown")
        } else {
            title
        };
        if !allow_duplicates {
            let authors = if mi.authors.is_empty() {
                vec!["Unknown".to_owned()]
            } else {
                mi.authors.clone()
            };
            let mut stmt = db.prepare("SELECT id FROM books WHERE title=? COLLATE NOCASE")?;
            for row in stmt.query_map([title], |r| r.get::<_, i64>(0))? {
                let original = crate::read_metadata(db, row?)?;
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
        db.execute("INSERT INTO books(title) VALUES(?)", [title])?;
        let id = db.last_insert_rowid();
        let authors = if mi.authors.is_empty() {
            vec!["Unknown".into()]
        } else {
            mi.authors.clone()
        };
        replace_links(db, id, "authors", &authors)?;
        apply(db, id, &mi.fields)?;
        let (title, author) = title_author(db, id)?;
        let dest = directory(id, &title, &author);
        let stem = basename(&title, &author);
        fs::create_dir(next)?;

        if let Some(image) = &mi.cover {
            write_cover(db, id, next, Some(image))?;
        }
        db.execute(
            "UPDATE books SET path=? WHERE id=?",
            params![dbpath(&dest), id],
        )?;
        if let Some((src, ext)) = &format {
            let size = fs::copy(src, next.join(format!("{stem}.{ext}")))?;
            db.execute(
                "INSERT INTO data(book,format,name,uncompressed_size) VALUES(?,?,?,?)",
                params![id, ext.to_ascii_uppercase(), stem, i64::try_from(size)?],
            )?;
        }
        crate::opf::save(db, id, next)?;
        Ok((id, None, dest))
    });
    match result {
        Ok(id) => Ok(Some(id)),
        Err(e) if e.is::<Duplicate>() => Ok(None),
        Err(e) => Err(e),
    }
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
    edit_validated(root, id, fields, cover, |_, _| Ok(()))
}

/// Recheck the preview snapshot inside the same writer transaction that performs the edit.
pub fn edit_checked(
    root:&Path,id:i64,fields:&BTreeMap<String,String>,cover:Option<Option<&[u8]>>,
    validate:impl FnOnce(&serde_json::Value,&Path)->Result<()>,
)->Result<()> {
    edit_validated(root, id, fields, cover, |db, directory| {
        validate(&crate::read_metadata(db, id)?, &journal::path_inside(root, directory)?)
    })
}
fn edit_validated(
    root: &Path, id: i64, fields: &BTreeMap<String, String>, cover: Option<Option<&[u8]>>,
    validate: impl FnOnce(&Connection, &Path) -> Result<()>,
) -> Result<()> {
    journal::write_book(root, |db, next| {
        let old: PathBuf = PathBuf::from(db.query_row::<String, _, _>(
            "SELECT path FROM books WHERE id=?",
            [id],
            |r| r.get(0),
        )?);
        validate(db, &old)?;
        journal::stage(root, &old, next)?;
        apply(db, id, fields)?;
        if let Some(c) = cover {
            write_cover(db, id, next, c)?;
        }
        let mut dest = old.clone();
        if fields.contains_key("authors") || fields.contains_key("title") {
            let (title, author) = title_author(db, id)?;
            dest = directory(id, &title, &author);
            let stem = basename(&title, &author);
            let mut q = db.prepare("SELECT name,format FROM data WHERE book=?")?;
            for row in q.query_map([id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })? {
                let (previous, ext) = row?;
                let from = path_inside(
                    next,
                    Path::new(&format!("{previous}.{}", ext.to_ascii_lowercase())),
                )?;
                let to = path_inside(
                    next,
                    Path::new(&format!("{stem}.{}", ext.to_ascii_lowercase())),
                )?;
                if from != to {
                    if to.exists() && !same_file::is_same_file(&to, &from)? {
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
        crate::opf::save(db, id, next)?;
        Ok(((), Some(old), dest))
    })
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
        let columns = q
            .column_names()
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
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
pub fn remove(root: &Path, id: i64) -> Result<()> {
    journal::write_book(root, |db, next| {
        let old = PathBuf::from(db.query_row::<String, _, _>(
            "SELECT path FROM books WHERE id=?",
            [id],
            |r| r.get(0),
        )?);
        let data = snapshot(db, id)?;
        journal::stage(root, &old, next)?;
        crate::opf::save(db, id, next)?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS rune_trash(id INTEGER PRIMARY KEY,path TEXT NOT NULL,records BLOB NOT NULL)")?;
        db.execute(
            "INSERT INTO rune_trash VALUES(?,?,?)",
            params![id, dbpath(&old), serde_json::to_vec(&data)?],
        )?;
        for table in data.iter().skip(1) {
            db.execute(
                &format!("DELETE FROM {} WHERE book=?", sql_ident(&table.name)),
                [id],
            )?;
        }
        db.execute("DELETE FROM books WHERE id=?", [id])?;
        Ok(((), Some(old), PathBuf::from(format!(".caltrash/b/{id}"))))
    })
}
pub fn restore_book(root: &Path, id: i64) -> Result<()> {
    journal::write_book(root, |db, next| {
        let (dest, records): (String, Vec<u8>) = db.query_row(
            "SELECT path,records FROM rune_trash WHERE id=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let old = PathBuf::from(format!(".caltrash/b/{id}"));
        journal::stage(root, &old, next)?;
        let snapshot: Vec<SavedTable> = serde_json::from_slice(&records)?;
        let valid = tables_for_book(db)?;
        for t in snapshot {
            if !valid.contains(&t.name) {
                return Err(
                    format!("Library schema changed while book was in Trash: {}", t.name).into(),
                );
            }
            if t.name == "books_pages_link" {
                db.execute("DELETE FROM books_pages_link WHERE book=?", [id])?;
            }
            let keep: Vec<_> = t
                .columns
                .iter()
                .enumerate()
                .filter(|(_, c)| t.name == "books" || c.as_str() != "id")
                .collect();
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
                        if let Some(i) = t.columns.iter().position(|c| c == key) {
                            db.execute(
                                &format!("UPDATE books SET {key}=? WHERE id=?"),
                                params![vals[i], id],
                            )?;
                        }
                    }
                }
            }
        }
        db.execute("DELETE FROM rune_trash WHERE id=?", [id])?;
        Ok(((), Some(old), PathBuf::from(dest)))
    })
}
pub fn removed(root: &Path) -> Result<Vec<i64>> {
    journal::recover(root)?;
    let db = Connection::open_with_flags(
        root.join("metadata.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    if db
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE name='rune_trash'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .is_none()
    {
        return Ok(vec![]);
    }
    Ok(db
        .prepare("SELECT id FROM rune_trash ORDER BY id DESC")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

/// Attach the original file even when it has no embedded metadata.
pub fn import_file(root: &Path, source: &Path) -> Result<(i64, Option<String>)> {
    let (mi, warning) = read_import(source);
    Ok((add(root, source, &mi)?, warning))
}
pub fn read_import(source: &Path) -> (Import, Option<String>) {
    let (mut mi, warning) = match calibre_formats::read_metadata(source) {
        Ok(m) => (Import::from(m), None),
        Err(e) => (
            Import::default(),
            Some(format!("Used the filename for {} ({e})", source.display())),
        ),
    };
    if mi.title.trim().is_empty() {
        mi.title = source
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into();
    }
    (mi, warning)
}

impl From<calibre_formats::BookMetadata> for Import {
    fn from(m: calibre_formats::BookMetadata) -> Self {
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
            ("pubdate", m.pubdate),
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
            .filter_map(|v| {
                let s = v.split(['-', '_']).next()?.to_ascii_lowercase();
                isolang::Language::from_639_1(&s)
                    .or_else(|| isolang::Language::from_639_3(&s))
                    .map(|l| l.to_639_3())
            })
            .collect::<Vec<_>>();
        if !codes.is_empty() {
            mi.fields.insert("languages".into(), codes.join(", "));
        }
        if !m.identifiers.is_empty() {
            mi.fields.insert(
                "identifiers".into(),
                m.identifiers
                    .into_iter()
                    .map(|(k, v)| format!("{k}:{v}"))
                    .collect::<Vec<_>>()
                    .join(", "),
            );
        }
        mi
    }
}
impl Import {
    pub fn into_edit(mut self) -> (BTreeMap<String, String>, Option<Vec<u8>>) {
        if !self.title.trim().is_empty() {
            self.fields.insert("title".into(), self.title);
        }
        if !self.authors.is_empty() {
            self.fields.insert(
                "authors".into(),
                self.authors
                    .iter()
                    .map(|name| name.replace('&', "&&"))
                    .collect::<Vec<_>>()
                    .join(" & "),
            );
        }
        (self.fields, self.cover)
    }
}
