//! The list and mutation contract shared by calibredb and its Content server.
use crate::{
    Result, connect,
    journal::{self, LibraryLock},
    metadata,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    time::UNIX_EPOCH,
};
use uuid::Uuid;

// Wire sequence order is part of the calibre Content server protocol.
#[derive(Serialize, Deserialize)]
pub struct Entry(
    pub i64,
    pub String,
    pub String,
    pub f64,
    pub Vec<String>,
    pub bool,
);

fn entries(root: &Path, formats: bool) -> Result<Vec<Entry>> {
    let base = journal::path_inside(
        root,
        Path::new(if formats {
            ".caltrash/f"
        } else {
            ".caltrash/b"
        }),
    )?;
    if !base.exists() {
        return Ok(vec![]);
    }
    let db = connect(root)?;
    let mut result = Vec::new();
    for entry in fs::read_dir(&base)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let Ok(id) = entry.file_name().to_string_lossy().parse::<i64>() else {
            continue;
        };
        let dir = entry.path();
        let mtime = entry
            .metadata()?
            .modified()?
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64();
        let (title, author, exts, restorable) = if formats {
            let mut meta = Value::Null;
            let mut exts = Vec::new();
            for file in fs::read_dir(&dir)? {
                let file = file?;
                if !file.file_type()?.is_file() {
                    continue;
                }
                let name = file.file_name().to_string_lossy().into_owned();
                if name == "metadata.json" {
                    meta = fs::read(file.path())
                        .ok()
                        .and_then(|b| serde_json::from_slice(&b).ok())
                        .unwrap_or_default();
                } else {
                    exts.push(name.to_uppercase());
                }
            }
            if exts.is_empty() {
                continue;
            }
            exts.sort();
            let restorable =
                db.query_row("SELECT EXISTS(SELECT 1 FROM books WHERE id=?)", [id], |r| {
                    r.get(0)
                })?;
            (
                meta["title"].as_str().unwrap_or_default().to_owned(),
                meta["authors"][0].as_str().unwrap_or_default().to_owned(),
                exts,
                restorable,
            )
        } else {
            let opf = dir.join("metadata.opf");
            if !opf.symlink_metadata().is_ok_and(|m| m.is_file()) {
                continue;
            }
            let Ok(mi) = calibre_formats::read_opf_metadata(&opf) else {
                continue;
            };
            (
                mi.title,
                mi.authors.into_iter().next().unwrap_or_default(),
                vec![],
                true,
            )
        };
        let known = |v: String| {
            if v.is_empty() {
                "Unknown".to_owned()
            } else {
                v
            }
        };
        result.push(Entry(
            id,
            known(title),
            known(author),
            mtime,
            exts,
            restorable,
        ));
    }
    result.sort_by(|a, b| b.3.total_cmp(&a.3));
    Ok(result)
}

fn purge(root: &Path, book_id: Option<i64>, formats: bool) -> Result<()> {
    let _lock = LibraryLock::take(root)?;
    let mut rel = Path::new(".caltrash").to_owned();
    if let Some(id) = book_id {
        rel.push(if formats { "f" } else { "b" });
        rel.push(id.to_string());
    }
    let path = journal::path_inside(root, &rel)?;
    let mut db = connect(root)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if !formats
        && tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='rune_trash' AND type='table')",
            [],
            |r| r.get::<_, bool>(0),
        )?
    {
        tx.execute(
            "DELETE FROM rune_trash WHERE ?1 IS NULL OR id=?1",
            [book_id],
        )?;
    }
    if path.exists() {
        // A failed or interrupted deletion cannot leave a partially restorable book in the bin.
        let finished = root.join(format!(".calibre-rune-finished-{}", Uuid::new_v4()));
        fs::rename(&path, &finished)?;
        if let Err(e) = tx.commit() {
            fs::rename(finished, path)?;
            return Err(e.into());
        }
        fs::remove_dir_all(finished)?;
    } else {
        tx.commit()?;
    }
    if book_id.is_none() {
        fs::create_dir_all(root.join(".caltrash/b"))?;
        fs::create_dir_all(root.join(".caltrash/f"))?;
    }
    Ok(())
}

pub fn execute(root: &Path, action: &str, ids: &BTreeSet<i64>, formats: bool) -> Result<Value> {
    journal::recover(root)?;
    match action {
        "empty" => {
            purge(root, None, false)?;
            return Ok(json!([true, null]));
        }
        "list" => return Ok(json!([true, [entries(root, false)?, entries(root, true)?]])),
        "delete" | "restore" => (),
        _ => return Ok(json!([false, format!("Unknown action: {action}")])),
    }
    let available: BTreeMap<_, _> = entries(root, formats)?
        .into_iter()
        .map(|e| (e.0, e))
        .collect();
    let missing = ids
        .iter()
        .filter(|n| !available.contains_key(n))
        .map(i64::to_string)
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        return Ok(json!([
            false,
            format!(
                "No entries in the trash bin for the books: {}",
                missing.join(", ")
            )
        ]));
    }
    let mut count = 0;
    let mut errors = Vec::new();
    for id in ids {
        let e = &available[id];
        let result = if action == "delete" {
            purge(root, Some(*id), formats)
        } else if !e.5 {
            Err("The book no longer exists, its formats cannot be restored".into())
        } else if formats {
            e.4.iter()
                .try_for_each(|f| metadata::restore_format(root, *id, f))
        } else {
            metadata::restore_book(root, *id)
        };
        match result {
            Ok(()) => count += 1,
            Err(err) => errors.push(format!("{id}: {err}")),
        }
    }
    Ok(json!([true, [count, errors]]))
}
