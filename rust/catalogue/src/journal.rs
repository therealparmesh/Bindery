//! Stage a whole book in the library filesystem. The SQLite transaction records
//! which tree won, so an interrupted rename can be resolved on the next open.
use crate::{Result, connect};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
};
use uuid::Uuid;

const PENDING: &str = ".bindery-pending";
#[derive(Serialize, Deserialize)]
struct Change {
    id: String,
    old: Option<PathBuf>,
    dest: PathBuf,
    #[serde(default)]
    format_trash: Option<i64>,
}

pub(crate) fn path_inside(root: &Path, rel: &Path) -> Result<PathBuf> {
    if rel.as_os_str().is_empty() || !rel.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err("Invalid relative book path".into());
    }
    let mut path = root.to_owned();
    for part in rel {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err(format!("Symbolic link in book path: {}", path.display()).into());
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => (),
        }
    }
    Ok(path)
}

fn duplicate(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir(dst)?;
    for f in fs::read_dir(src)? {
        let f = f?;
        let path = dst.join(f.file_name());
        let ty = f.file_type()?;
        if ty.is_dir() {
            duplicate(&f.path(), &path)?;
        } else if ty.is_file() {
            if fs::hard_link(f.path(), &path).is_err() {
                fs::copy(f.path(), path)?;
            }
        } else {
            return Err(format!("Cannot safely stage {}", f.path().display()).into());
        }
    }
    Ok(())
}

pub(crate) struct LibraryLock(fs::File);
impl LibraryLock {
    pub(crate) fn take(root: &Path) -> Result<Self> {
        let f = crate::state::open_path_lock("lib", root)?;
        f.lock()?;
        Ok(Self(f))
    }
}
impl Drop for LibraryLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

pub(crate) fn sync_directory(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}
pub(crate) fn sync_tree(path: &Path) -> Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            sync_tree(&entry.path())?;
        } else {
            #[cfg(unix)]
            fs::File::open(entry.path())?.sync_all()?;
        }
    }
    sync_directory(path)
}

// Keep the manifest and SQLite receipt until the last backup is gone, so
// recovery can resume the commit if deleting a large book is interrupted.
fn discard_committed_backups(dir: &Path) -> std::io::Result<()> {
    for name in ["previous", "replaced-dest", "trash-previous"] {
        let path = dir.join(name);
        match fs::symlink_metadata(&path) {
            Ok(m) if m.is_dir() => fs::remove_dir_all(path)?,
            Ok(_) => fs::remove_file(path)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn restore(root: &Path, db: &Connection) -> Result<()> {
    let dir = path_inside(root, Path::new(PENDING))?;
    if !dir.try_exists()? {
        return Ok(());
    }
    let manifest = path_inside(&dir, Path::new("change.json"))?;
    if manifest.try_exists()? {
        let change: Change = serde_json::from_slice(&fs::read(&manifest)?)?;
        let committed: bool = if db.table_exists(None, "rune_file_commits")? {
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM rune_file_commits WHERE id=?1)",
                [&change.id],
                |r| r.get(0),
            )?
        } else {
            false
        };
        let dest = path_inside(root, &change.dest)?;
        if committed {
            if !dest.is_dir() {
                return Err(format!(
                    "Missing committed book folder {}. Recovery files kept in {}.",
                    dest.display(),
                    dir.display()
                )
                .into());
            }
            if let Some(id) = change.format_trash {
                let trash = path_inside(root, &format_trash_path(id))?;
                if trash.is_dir() {
                    let files: Vec<_> = fs::read_dir(&trash)?.collect::<std::io::Result<_>>()?;
                    if files.iter().all(|f| f.file_name() == "metadata.json") {
                        for file in files {
                            fs::remove_file(file.path())?;
                        }
                        fs::remove_dir(trash)?;
                    }
                }
            }
            if let Some(old) = change.old.as_deref()
                && let Some(author) = old.parent()
                && author.components().count() == 1
                && Some(author) != change.dest.parent()
            {
                // A renamed or removed last book can leave an empty author directory.
                let _ = fs::remove_dir(path_inside(root, author)?);
            }
            discard_committed_backups(&dir)?;
        } else {
            let next = path_inside(&dir, Path::new("next"))?;
            let previous = path_inside(&dir, Path::new("previous"))?;
            let old = change
                .old
                .as_deref()
                .map(|p| path_inside(root, p))
                .transpose()?;
            // Before the first rename (or after rollback) both the staged
            // copy and the original exist. In between, we need the backup.
            let can_rollback = match &old {
                Some(original) => previous.is_dir() || (next.is_dir() && original.is_dir()),
                None => !previous.try_exists()?,
            };
            if !can_rollback {
                return Err(format!(
                    "Incomplete rollback for {}. Recovery files kept in {}.",
                    dest.display(),
                    dir.display()
                )
                .into());
            }
            if let Some(id) = change.format_trash {
                let trash = path_inside(root, &format_trash_path(id))?;
                if !dir.join("trash-next").try_exists()? && trash.try_exists()? {
                    fs::rename(&trash, dir.join("trash-next"))?;
                }
                if dir.join("trash-previous").try_exists()? {
                    fs::rename(dir.join("trash-previous"), trash)?;
                }
            }
            if !next.try_exists()? && dest.try_exists()? {
                fs::rename(&dest, next)?;
            }
            if dir.join("replaced-dest").try_exists()? {
                fs::rename(dir.join("replaced-dest"), &dest)?;
            }
            if let Some(old) = old
                && previous.try_exists()?
            {
                fs::rename(previous, old)?;
            }
        }
        fs::remove_file(manifest)?;
    }
    discard_staging(&dir, db)
}

fn discard_staging(dir: &Path, db: &Connection) -> Result<()> {
    // Without a manifest only disposable staging files can remain, either
    // before the first rename or after all the renames have been resolved.
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let disposable = match name.to_str() {
            Some("next" | "trash-next") => entry.file_type()?.is_dir(),
            Some("change.tmp") => entry.file_type()?.is_file(),
            _ => crate::config::file_manager_metadata(&name) && entry.file_type()?.is_file(),
        };
        if !disposable {
            return Err(format!(
                "Missing change.json. Recovery files kept in {}.",
                dir.display()
            )
            .into());
        }
    }
    // The manifest must be durably gone before the receipt. Leave the pending
    // directory discoverable until everything else has succeeded.
    sync_directory(dir)?;
    if db.table_exists(None, "rune_file_commits")? {
        db.execute("DELETE FROM rune_file_commits", [])?;
    }
    fs::remove_dir_all(dir)?;
    Ok(())
}

pub(crate) fn recover(root: &Path) -> Result<()> {
    if root.join(PENDING).try_exists()? {
        let _lock = LibraryLock::take(root)?;
        restore(root, &connect(root)?)?;
    }
    Ok(())
}

pub(crate) fn write_book<T>(
    root: &Path,
    work: impl FnOnce(
        &Connection,
        &Path,
        &mut crate::notes::PrunedItems,
    ) -> Result<(T, Option<PathBuf>, PathBuf)>,
) -> Result<T> {
    write_book_inner(root, LibraryLock::take(root)?, None, false, work)
}

pub(crate) fn write_book_replacing<T>(
    root: &Path,
    lock: LibraryLock,
    work: impl FnOnce(
        &Connection,
        &Path,
        &mut crate::notes::PrunedItems,
    ) -> Result<(T, Option<PathBuf>, PathBuf)>,
) -> Result<T> {
    write_book_inner(root, lock, None, true, work)
}

pub(crate) fn format_trash_path(id: i64) -> PathBuf {
    PathBuf::from(format!(".caltrash/f/{id}"))
}

pub(crate) fn stage_format_trash(root: &Path, next: &Path, id: i64) -> Result<PathBuf> {
    let trash = path_inside(root, &format_trash_path(id))?;
    let staged = next.with_file_name("trash-next");
    if trash.try_exists()? {
        duplicate(&trash, &staged)?;
    } else {
        fs::create_dir(&staged)?;
    }
    Ok(staged)
}

pub(crate) fn write_book_with_trash<T>(
    root: &Path,
    book_id: Option<i64>,
    work: impl FnOnce(
        &Connection,
        &Path,
        &mut crate::notes::PrunedItems,
    ) -> Result<(T, Option<PathBuf>, PathBuf)>,
) -> Result<T> {
    write_book_inner(root, LibraryLock::take(root)?, book_id, false, work)
}

fn write_book_inner<T>(
    root: &Path,
    lock: LibraryLock,
    book_id: Option<i64>,
    replace_dest: bool,
    work: impl FnOnce(
        &Connection,
        &Path,
        &mut crate::notes::PrunedItems,
    ) -> Result<(T, Option<PathBuf>, PathBuf)>,
) -> Result<T> {
    let root = root.canonicalize()?;
    let mut db = connect(&root)?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS rune_file_commits(id TEXT PRIMARY KEY)")?;
    restore(&root, &db)?;
    let dir = root.join(PENDING);
    fs::create_dir(&dir)?;
    let mut pruned = crate::notes::PrunedItems::default();
    let result = (|| {
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let (value, old, dest) = work(&tx, &dir.join("next"), &mut pruned)?;
        let target = path_inside(&root, &dest)?;
        let mut current = old.as_ref().map(|p| path_inside(&root, p)).transpose()?;
        // A catalogue entry can outlive its folder. Don't promise a backup
        // in the journal when there is no original to move.
        if let Some(path) = &current
            && !path.try_exists()?
        {
            current = None;
        }
        let target_is_distinct_existing = target.try_exists()?
            && match &current {
                Some(path) => !same_file::is_same_file(path, &target)?,
                None => true,
            };
        if target_is_distinct_existing && !replace_dest {
            return Err(format!("Another book already uses {}", target.display()).into());
        }
        sync_tree(&dir.join("next"))?;
        let format_trash = if dir.join("trash-next").try_exists()? {
            sync_tree(&dir.join("trash-next"))?;
            book_id
        } else {
            None
        };
        let change = Change {
            id: Uuid::new_v4().to_string(),
            old: old.filter(|_| current.is_some()),
            dest,
            format_trash,
        };
        let mut file = fs::File::create_new(dir.join("change.tmp"))?;
        file.write_all(&serde_json::to_vec(&change)?)?;
        file.sync_all()?;
        drop(file);
        fs::rename(dir.join("change.tmp"), dir.join("change.json"))?;
        sync_directory(&dir)?;
        sync_directory(&root)?;
        tx.execute("INSERT INTO rune_file_commits VALUES (?)", [&change.id])?;
        fs::create_dir_all(target.parent().ok_or("Book path has no parent")?)?;
        if let Some(p) = &current {
            fs::rename(p, dir.join("previous"))?;
        }
        if target_is_distinct_existing {
            fs::rename(&target, dir.join("replaced-dest"))?;
        }
        fs::rename(dir.join("next"), &target)?;
        if let Some(id) = format_trash {
            let trash = path_inside(&root, &format_trash_path(id))?;
            let parent = trash.parent().ok_or("Invalid trash path")?;
            fs::create_dir_all(parent)?;
            if trash.try_exists()? {
                fs::rename(&trash, dir.join("trash-previous"))?;
            }
            fs::rename(dir.join("trash-next"), &trash)?;
            sync_directory(parent)?;
            if let Some(base) = parent.parent() {
                sync_directory(base)?;
            }
        }
        sync_directory(&dir)?;
        let mut parent = target.parent();
        while let Some(path) = parent {
            sync_directory(path)?;
            if path == root {
                break;
            }
            parent = path.parent();
        }
        if let Some(old) = current.as_ref().and_then(|p| p.parent())
            && old.try_exists()?
        {
            sync_directory(old)?;
        }

        tx.commit()?;
        Ok(value)
    })();
    match result {
        Ok(value) => {
            // A committed request has already succeeded. Any remaining journal can be
            // cleaned on the next open without inviting a duplicate user retry.
            let _ = restore(&root, &db);
            drop(db);
            // Clean up orphaned category notes while still holding `lock`, before any
            // concurrent writer can reuse a deleted category rowid or invert lock order.
            pruned.cleanup_locked(&root, &lock)?;
            Ok(value)
        }
        Err(e) => {
            restore(&root, &db)?;
            Err(e)
        }
    }
}

pub(crate) fn stage(root: &Path, old: &Path, next: &Path) -> Result<()> {
    let src = path_inside(root, old)?;
    if src.try_exists()? {
        duplicate(&src, next)
    } else {
        fs::create_dir_all(next)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_keeps_backups_when_the_manifest_or_committed_book_is_missing() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        crate::create(root).unwrap();
        let db = crate::connect(root).unwrap();
        db.execute_batch(
            "CREATE TABLE rune_file_commits(id TEXT PRIMARY KEY);
            INSERT INTO rune_file_commits VALUES ('committed')",
        )
        .unwrap();
        let pending = root.join(PENDING);
        let backup = pending.join("previous/book.txt");
        fs::create_dir_all(backup.parent().unwrap()).unwrap();
        fs::write(&backup, "only copy").unwrap();
        assert!(restore(root, &db).is_err());
        assert_eq!(fs::read(&backup).unwrap(), b"only copy");

        let change = Change {
            id: "committed".into(),
            old: Some("Author/Old (1)".into()),
            dest: "Author/New (1)".into(),
            format_trash: None,
        };
        fs::write(
            pending.join("change.json"),
            serde_json::to_vec(&change).unwrap(),
        )
        .unwrap();
        assert!(restore(root, &db).is_err());
        assert_eq!(fs::read(&backup).unwrap(), b"only copy");
        fs::create_dir_all(root.join(&change.dest)).unwrap();
        restore(root, &db).unwrap();
        assert!(!pending.exists());
    }

    #[test]
    fn committed_cleanup_resumes_if_the_database_cannot_clear_the_receipt() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        crate::create(root).unwrap();
        let db = crate::connect(root).unwrap();
        db.execute_batch(
            "CREATE TABLE rune_file_commits(id TEXT PRIMARY KEY);
             CREATE TRIGGER interrupt_cleanup BEFORE DELETE ON rune_file_commits
             BEGIN SELECT RAISE(ABORT, 'interrupted cleanup'); END;",
        )
        .unwrap();
        let dest = Path::new("Author/Book (1)");
        fs::create_dir_all(root.join(dest)).unwrap();
        fs::write(root.join(dest).join("book.txt"), b"original").unwrap();
        write_book(root, |_, next, _| {
            fs::create_dir(next)?;
            fs::write(next.join("book.txt"), b"committed")?;
            Ok(((), Some(dest.to_owned()), dest.to_owned()))
        })
        .unwrap();

        db.execute_batch("DROP TRIGGER interrupt_cleanup").unwrap();
        recover(root).unwrap();
        assert_eq!(
            fs::read(root.join(dest).join("book.txt")).unwrap(),
            b"committed"
        );
        assert!(!root.join(PENDING).exists());
        assert!(
            !db.prepare("SELECT 1 FROM rune_file_commits")
                .unwrap()
                .exists([])
                .unwrap()
        );
    }

    #[test]
    fn incomplete_rollback_does_not_discard_the_only_book_tree() {
        for staged in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let root = home.path();
            crate::create(root).unwrap();
            let db = crate::connect(root).unwrap();
            db.execute_batch("CREATE TABLE rune_file_commits(id TEXT PRIMARY KEY)")
                .unwrap();
            let pending = root.join(PENDING);
            let dest = PathBuf::from("Author/Book (1)");
            let change = Change {
                id: "incomplete".into(),
                old: Some(dest.clone()),
                dest: dest.clone(),
                format_trash: None,
            };
            let remaining = if staged {
                pending.join("next")
            } else {
                root.join(dest)
            };
            fs::create_dir_all(&pending).unwrap();
            fs::create_dir_all(&remaining).unwrap();
            fs::write(remaining.join("book.txt"), b"only copy").unwrap();
            fs::write(
                pending.join("change.json"),
                serde_json::to_vec(&change).unwrap(),
            )
            .unwrap();

            let result = restore(root, &db);
            assert_eq!(fs::read(remaining.join("book.txt")).unwrap(), b"only copy");
            assert!(result.is_err());
            assert!(pending.join("change.json").is_file());
        }
    }

    #[test]
    fn recover_format_replacement_at_each_rename() {
        for existing_trash in [false, true] {
            for phase in 0..=5 {
                let home = tempfile::tempdir().unwrap();
                let root = home.path();
                crate::create(root).unwrap();
                let db = crate::connect(root).unwrap();
                db.execute_batch("CREATE TABLE rune_file_commits(id TEXT PRIMARY KEY)")
                    .unwrap();
                let old = PathBuf::from("Author/Book (1)");
                let book = root.join(&old);
                let trash = root.join(format_trash_path(1));
                let dir = root.join(PENDING);
                let next = dir.join("next");
                let staged = dir.join("trash-next");
                for path in [&book, &next, &staged, trash.parent().unwrap()] {
                    fs::create_dir_all(path).unwrap();
                }
                fs::write(book.join("book.txt"), b"original").unwrap();
                fs::write(next.join("book.txt"), b"updated").unwrap();
                fs::write(staged.join("txt"), b"original").unwrap();
                if existing_trash {
                    fs::create_dir(&trash).unwrap();
                    fs::write(trash.join("txt"), b"older").unwrap();
                }
                let manifest = Change {
                    id: "test".into(),
                    old: Some(old.clone()),
                    dest: old,
                    format_trash: Some(1),
                };
                fs::write(
                    dir.join("change.json"),
                    serde_json::to_vec(&manifest).unwrap(),
                )
                .unwrap();
                if phase >= 1 {
                    fs::rename(&book, dir.join("previous")).unwrap();
                }
                if phase >= 2 {
                    fs::rename(&next, &book).unwrap();
                }
                if phase >= 3 && existing_trash {
                    fs::rename(&trash, dir.join("trash-previous")).unwrap();
                }
                if phase >= 4 {
                    fs::rename(staged, &trash).unwrap();
                }
                if phase == 5 {
                    db.execute("INSERT INTO rune_file_commits VALUES ('test')", [])
                        .unwrap();
                }
                drop(db);
                recover(root).unwrap();
                recover(root).unwrap();
                let expected: &[u8] = if phase == 5 { b"updated" } else { b"original" };
                assert_eq!(fs::read(book.join("book.txt")).unwrap(), expected);
                assert_eq!(trash.exists(), phase == 5 || existing_trash);
                if trash.exists() {
                    let expected: &[u8] = if phase == 5 { b"original" } else { b"older" };
                    assert_eq!(fs::read(trash.join("txt")).unwrap(), expected);
                }
            }
        }
    }

    #[test]
    fn reopen_recovers_a_moved_book_on_either_side_of_database_commit() {
        for committed in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let root = home.path();
            crate::create(root).unwrap();
            let db = crate::connect(root).unwrap();
            db.execute_batch("CREATE TABLE rune_file_commits(id TEXT PRIMARY KEY)")
                .unwrap();
            let old = PathBuf::from("Author/Old (1)");
            let dest = PathBuf::from("Author/New (1)");
            fs::create_dir_all(root.join(&old)).unwrap();
            fs::write(root.join(&old).join("book.epub"), b"before").unwrap();
            let dir = root.join(PENDING);
            fs::create_dir(&dir).unwrap();
            let change = Change {
                id: "example".into(),
                old: Some(old.clone()),
                dest: dest.clone(),
                format_trash: None,
            };
            fs::write(
                dir.join("change.json"),
                serde_json::to_vec(&change).unwrap(),
            )
            .unwrap();
            fs::rename(root.join(&old), dir.join("previous")).unwrap();
            fs::create_dir(root.join(&dest)).unwrap();
            fs::write(root.join(&dest).join("book.epub"), b"after").unwrap();
            if committed {
                db.execute("INSERT INTO rune_file_commits VALUES('example')", [])
                    .unwrap();
            }
            drop(db);
            recover(root).unwrap();
            recover(root).unwrap();
            assert_eq!(root.join(&dest).exists(), committed);
            assert_eq!(root.join(&old).exists(), !committed);
            let path = root
                .join(if committed { dest } else { old })
                .join("book.epub");
            assert_eq!(
                fs::read(path).unwrap().as_slice(),
                if committed {
                    &b"after"[..]
                } else {
                    &b"before"[..]
                }
            );
            assert!(!dir.exists());
        }
    }

    #[test]
    fn library_lock_never_creates_file_inside_library_and_serializes_concurrent_locks() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        crate::create(root).unwrap();
        assert!(!root.join(".bindery.lock").exists());

        let guard = LibraryLock::take(root).unwrap();
        assert!(!root.join(".bindery.lock").exists());

        let root_copy = root.to_path_buf();
        let acquired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let acquired_bg = acquired.clone();
        let handle = std::thread::spawn(move || {
            let _g2 = LibraryLock::take(&root_copy).unwrap();
            acquired_bg.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        std::thread::sleep(std::time::Duration::from_millis(60));
        assert!(
            !acquired.load(std::sync::atomic::Ordering::SeqCst),
            "second LibraryLock must block while first lock is held"
        );
        drop(guard);
        handle.join().unwrap();
        assert!(acquired.load(std::sync::atomic::Ordering::SeqCst));
        assert!(!root.join(".bindery.lock").exists());
    }

    #[test]
    fn restore_reinstates_replaced_dest_when_uncommitted() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        crate::create(root).unwrap();
        let db = crate::connect(root).unwrap();
        db.execute_batch("CREATE TABLE rune_file_commits(id TEXT PRIMARY KEY)")
            .unwrap();
        let old = PathBuf::from("Author/Book (1)");
        let dest = PathBuf::from(".caltrash/b/1");
        let dir = root.join(PENDING);
        fs::create_dir_all(root.join("Author")).unwrap();
        fs::create_dir_all(dir.join("previous")).unwrap();
        fs::create_dir_all(dir.join("replaced-dest")).unwrap();
        fs::create_dir_all(root.join(&dest)).unwrap();
        fs::write(dir.join("previous").join("book.txt"), b"live").unwrap();
        fs::write(dir.join("replaced-dest").join("book.txt"), b"prior-trash").unwrap();
        fs::write(root.join(&dest).join("book.txt"), b"new-trash").unwrap();
        let change = Change {
            id: "uncommitted".into(),
            old: Some(old.clone()),
            dest: dest.clone(),
            format_trash: None,
        };
        fs::write(
            dir.join("change.json"),
            serde_json::to_vec(&change).unwrap(),
        )
        .unwrap();
        drop(db);

        recover(root).unwrap();
        assert_eq!(fs::read(root.join(&old).join("book.txt")).unwrap(), b"live");
        assert_eq!(
            fs::read(root.join(&dest).join("book.txt")).unwrap(),
            b"prior-trash"
        );
    }

    #[test]
    fn recover_tolerates_missing_rune_file_commits_table() {
        let dir_tmp = tempfile::tempdir().unwrap();
        let root = dir_tmp.path();
        crate::create(root).unwrap();
        let old = PathBuf::from("Author/Book (1)");
        let dest = PathBuf::from("Author/Book (1)");
        let pending = root.join(PENDING);
        fs::create_dir_all(root.join("Author")).unwrap();
        fs::create_dir_all(pending.join("previous")).unwrap();
        fs::write(pending.join("previous").join("book.txt"), b"restored").unwrap();
        let change = Change {
            id: "no-table".into(),
            old: Some(old.clone()),
            dest,
            format_trash: None,
        };
        fs::write(
            pending.join("change.json"),
            serde_json::to_vec(&change).unwrap(),
        )
        .unwrap();

        recover(root).unwrap();
        assert_eq!(
            fs::read(root.join(&old).join("book.txt")).unwrap(),
            b"restored"
        );
    }
}
