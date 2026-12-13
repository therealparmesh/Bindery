//! Some shared filesystems support ordinary files but not SQLite's WAL index.
//! Read a private snapshot there. Never replace the firmware database or its WAL.
use crate::folder;
use rusqlite::{Connection, ErrorCode, OpenFlags};
use std::{fs, io, path::Path, time::SystemTime};
use tempfile::TempDir;

const DATABASE: &str = ".kobo/KoboReader.sqlite";

pub(crate) fn present(root: &Path) -> io::Result<bool> {
    match root.join(DATABASE).symlink_metadata() {
        Ok(meta) if meta.is_symlink() => Err(io::Error::other(
            "Refusing to follow symlink for KoboReader.sqlite",
        )),
        Ok(meta) => Ok(meta.is_file()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

pub(crate) struct Reader {
    pub db: Connection,
    // Drop the SQLite handle before removing the snapshot, including on Windows.
    _snapshot: Option<TempDir>,
}

fn state(path: &Path) -> io::Result<Option<(u64, SystemTime)>> {
    match path.symlink_metadata() {
        Ok(m) if m.is_file() => Ok(Some((m.len(), m.modified()?))),
        Ok(_) => Err(io::Error::other("Expected a regular Kobo database file")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn sidecar(path: &Path, suffix: &str) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

fn checked_path(root: &Path) -> io::Result<std::path::PathBuf> {
    let path = folder::verify_no_symlinks_within(root, &root.join(DATABASE))?;

    for suffix in ["-wal", "-shm", "-journal"] {
        state(&sidecar(&path, suffix))?;
    }
    Ok(path)
}

fn open(path: &Path, flags: OpenFlags) -> rusqlite::Result<Connection> {
    let db = folder::open_sqlite(path, flags)?;
    // Opening a handle can succeed even if the first page read fails.
    db.query_row("PRAGMA schema_version", [], |_| Ok(()))?;
    Ok(db)
}

pub(crate) fn read(root: &Path) -> io::Result<Reader> {
    let path = checked_path(root)?;
    match open(&path, OpenFlags::SQLITE_OPEN_READ_ONLY) {
        Ok(db) => Ok(Reader {
            db,
            _snapshot: None,
        }),
        Err(e) if e.sqlite_error_code() == Some(ErrorCode::SystemIoFailure) => snapshot(&path),
        Err(e) => Err(io::Error::other(e)),
    }
}

fn snapshot(path: &Path) -> io::Result<Reader> {
    let wal = sidecar(path, "-wal");
    let journal = sidecar(path, "-journal");
    let inspect = || {
        if state(&journal)?.is_some_and(|(size, _)| size > 0) {
            return Err(io::Error::other(
                "Kobo database has a pending rollback journal",
            ));
        }
        Ok((state(path)?, state(&wal)?))
    };
    let before = inspect()?;
    let dir = tempfile::tempdir()?;
    let copy = dir.path().join("KoboReader.sqlite");
    fs::copy(path, &copy)?;
    if before.1.is_some() {
        fs::copy(&wal, sidecar(&copy, "-wal"))?;
    }
    if before != inspect()? {
        return Err(io::Error::other(
            "Kobo database changed during recovery. Reconnect the reader.",
        ));
    }
    // SQLite rebuilds the transient shared-memory index from committed WAL frames.
    let db = open(&copy, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(io::Error::other)?;
    Ok(Reader {
        db,
        _snapshot: Some(dir),
    })
}

pub(crate) fn write(root: &Path) -> io::Result<Connection> {
    let path = checked_path(root)?;
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE;
    match open(&path, flags) {
        Err(e) if e.sqlite_error_code() == Some(ErrorCode::SystemIoFailure) => {
            exclusive(&path).map_err(io::Error::other)
        }
        result => result.map_err(io::Error::other),
    }
}

// Exclusive mode set before the first access keeps the WAL index in memory.
// SQLite must still lock the actual reader before writing.
fn exclusive(path: &Path) -> rusqlite::Result<Connection> {
    let db = folder::open_sqlite(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.execute_batch("PRAGMA locking_mode=EXCLUSIVE")?;
    Ok(db)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclusive_retry_respects_live_writer_and_preserves_its_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("KoboReader.sqlite");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "PRAGMA journal_mode=WAL; CREATE TABLE dbversion(version INTEGER);
            BEGIN IMMEDIATE; INSERT INTO dbversion VALUES (202);",
        )
        .unwrap();
        let retry = exclusive(&path).unwrap();
        retry.busy_timeout(std::time::Duration::ZERO).unwrap();
        let err = retry.execute_batch("BEGIN IMMEDIATE").unwrap_err();
        assert_eq!(err.sqlite_error_code(), Some(ErrorCode::DatabaseBusy));
        drop(retry);
        db.execute_batch("COMMIT").unwrap();
        drop(db);
        let retry = exclusive(&path).unwrap();
        retry
            .execute_batch("UPDATE dbversion SET version=version+1")
            .unwrap();
        assert!(!sidecar(&path, "-shm").exists());
        drop(retry);
        let version: i64 = Connection::open(&path)
            .unwrap()
            .query_row("SELECT version FROM dbversion", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 203);
    }

    #[test]
    fn snapshot_reads_committed_wal_without_modifying_reader() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(".kobo")).unwrap();
        let path = dir.path().join(DATABASE);
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
            CREATE TABLE dbversion(version INTEGER); INSERT INTO dbversion VALUES(202);
            BEGIN IMMEDIATE; UPDATE dbversion SET version=222;",
        )
        .unwrap();
        let wal = sidecar(&path, "-wal");
        let originals = [fs::read(&path).unwrap(), fs::read(&wal).unwrap()];
        let reader = snapshot(&path).unwrap();
        assert_eq!(
            reader
                .db
                .query_row("SELECT version FROM dbversion", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            202
        );
        assert!(reader.db.execute("DELETE FROM dbversion", []).is_err());
        let local = reader._snapshot.as_ref().unwrap().path().to_owned();
        drop(reader);
        assert!(!local.exists());
        assert_eq!(originals, [fs::read(path).unwrap(), fs::read(wal).unwrap()]);
    }

    #[test]
    fn recovery_refuses_a_pending_journal_or_linked_wal() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(".kobo")).unwrap();
        let path = dir.path().join(DATABASE);
        fs::write(&path, []).unwrap();
        let journal = sidecar(&path, "-journal");
        fs::write(&journal, b"pending").unwrap();
        assert!(snapshot(&path).is_err());
        #[cfg(unix)]
        {
            fs::remove_file(journal).unwrap();
            std::os::unix::fs::symlink(&path, sidecar(&path, "-wal")).unwrap();
            assert!(snapshot(&path).is_err());
            assert!(write(dir.path()).is_err());
        }
    }
}
