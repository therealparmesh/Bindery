//! Calibre's SQLite library migrations. Run all applicable steps in one transaction.
use crate::Result;
use rusqlite::{Connection, TransactionBehavior};

const CURRENT: i64 = 28;
const FIRST: i64 = 1;

fn version(db: &Connection) -> Result<i64> {
    Ok(db.pragma_query_value(None, "user_version", |row| row.get(0))?)
}

/// Current catalogues can still be opened from read-only media.
pub(crate) fn needs_upgrade(db: &Connection) -> Result<bool> {
    let current = version(db)?;
    if current > CURRENT {
        return Err(format!(
            "Unsupported calibre library schema version {current} (maximum supported is {CURRENT})"
        )
        .into());
    }
    if current == CURRENT {
        return Ok(db.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM library_id) OR EXISTS(SELECT 1 FROM books WHERE uuid IS NULL)",
            [],
            |r| r.get(0),
        )?);
    }
    Ok((FIRST..CURRENT).contains(&current))
}

// Steps 1–18 use the SQL from calibre.db.schema_upgrades.SchemaUpgrade in 9.20.
const EARLY_SQL: [&str; 18] = [
    include_str!("schema/1.sql"),
    include_str!("schema/2.sql"),
    include_str!("schema/3.sql"),
    include_str!("schema/4.sql"),
    include_str!("schema/5.sql"),
    include_str!("schema/6.sql"),
    include_str!("schema/7.sql"),
    include_str!("schema/8.sql"),
    include_str!("schema/9.sql"),
    include_str!("schema/10.sql"),
    include_str!("schema/11.sql"),
    include_str!("schema/12.sql"),
    include_str!("schema/13.sql"),
    include_str!("schema/14.sql"),
    include_str!("schema/15.sql"),
    include_str!("schema/16.sql"),
    include_str!("schema/17.sql"),
    include_str!("schema/18.sql"),
];

fn custom_category_views(db: &Connection) -> Result<()> {
    let mut list = db.prepare("SELECT a.name FROM sqlite_master AS a JOIN sqlite_master AS b ON b.name='books_'||a.name||'_link' WHERE a.type='table' AND b.type='table' AND a.name GLOB 'custom_column_[0-9]*' ORDER BY a.name")?;
    let names = list
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for table in names {
        if table
            .strip_prefix("custom_column_")
            .is_some_and(|n| n.bytes().all(|c| c.is_ascii_digit()))
        {
            db.execute_batch(&include_str!("schema/11_custom.sql").replace("{table}", &table))?;
        }
    }
    Ok(())
}

fn cache_cover_presence(db: &Connection) -> Result<()> {
    use std::path::Path;
    let Some(root) = db.path().and_then(|p| Path::new(p).parent()) else {
        return Ok(());
    };
    let mut books =
        db.prepare("SELECT id,path FROM books WHERE path IS NOT NULL AND path <> ''")?;
    let rows = books.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
    let mut update = db.prepare("UPDATE books SET has_cover=1 WHERE id=?")?;
    for row in rows {
        let (id, dir) = row?;
        if crate::journal::path_inside(root, &Path::new(&dir).join("cover.jpg"))
            .is_ok_and(|p| p.exists())
        {
            update.execute([id])?;
        }
    }
    Ok(())
}

pub(crate) fn upgrade(db: &mut Connection) -> Result<()> {
    if !needs_upgrade(db)? {
        return Ok(());
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Exclusive)?;
    // Another process may have upgraded this file while SQLite waited for its lock.
    let original = version(&tx)?;
    if original > CURRENT {
        return Err(format!(
            "Unsupported calibre library schema version {original} (maximum supported is {CURRENT})"
        )
        .into());
    }
    for step in original..CURRENT {
        match step {
            1..=18 => {
                tx.execute_batch(EARLY_SQL[(step - 1) as usize])?;
                if step == 11 {
                    custom_category_views(&tx)?;
                }
                if step == 14 {
                    cache_cover_presence(&tx)?;
                }
            }
            // The old table remains intact. This edition has no recipe consumer.
            19 => (),
            20 => tx.execute_batch(include_str!("schema/20.sql"))?,
            21 => tx.execute_batch(include_str!("schema/21.sql"))?,
            22 => tx.execute_batch(include_str!("schema/22.sql"))?,
            23 => tx.execute_batch(include_str!("schema/23.sql"))?,
            24 => tx.execute_batch(
                "INSERT INTO annotations_fts(annotations_fts) VALUES('rebuild');
                INSERT INTO annotations_fts_stemmed(annotations_fts_stemmed) VALUES('rebuild')",
            )?,
            25 => {
                let custom: Vec<i64> = tx
                    .prepare("SELECT id FROM custom_columns WHERE normalized != 0")?
                    .query_map([], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                let tables = custom
                    .into_iter()
                    .map(|id| format!("custom_column_{id}"))
                    .chain(
                        ["publishers", "series", "tags", "languages", "ratings"]
                            .into_iter()
                            .map(String::from),
                    );
                for table in tables {
                    tx.execute_batch(&format!(
                        "ALTER TABLE {table} ADD COLUMN link TEXT NOT NULL DEFAULT ''"
                    ))?;
                }
            }
            26 => {
                tx.execute_batch(include_str!("schema/26.sql"))?;
                for column in ["flags", "isbn", "lccn"] {
                    let exists: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('books') WHERE name=?)",
                        [column],
                        |r| r.get(0),
                    )?;
                    if exists {
                        tx.execute_batch(&format!("ALTER TABLE books DROP COLUMN {column}"))?;
                    }
                }
            }
            27 => tx.execute_batch(include_str!("schema/27.sql"))?,
            _ => {
                return Err(
                    format!("Unexpected calibre schema version during migration: {step}").into(),
                );
            }
        }
        tx.pragma_update(None, "user_version", step + 1)?;
    }
    // Stock assigns an identity on first open of an initialized or upgraded library.
    tx.execute(
        "INSERT INTO library_id(uuid) SELECT uuid4() WHERE NOT EXISTS(SELECT 1 FROM library_id)",
        [],
    )?;
    // Backfill legacy rows missing a book UUID so duplicate detection and wireless sync work.
    tx.execute("UPDATE books SET uuid = uuid4() WHERE uuid IS NULL", [])?;
    tx.commit()?;
    Ok(())
}
