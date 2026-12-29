//! Some shared filesystems support ordinary files but not SQLite's WAL index.
//! Read a private snapshot there. Never replace the firmware database or its WAL.
use crate::folder;
use rusqlite::{
    Connection, ErrorCode, OpenFlags, OptionalExtension, Transaction, TransactionBehavior,
    types::ValueRef,
};
use std::{fs, io, path::Path, time::SystemTime};
use tempfile::TempDir;

const DATABASE: &str = ".kobo/KoboReader.sqlite";

pub(crate) fn main_root<'a>(
    root: &'a Path,
    profile: &'a folder::Profile,
    storage: folder::Storage,
) -> Option<&'a Path> {
    if storage == folder::Storage::Main {
        Some(root)
    } else {
        profile.main_storage.as_deref()
    }
}

pub(crate) fn content_id(storage: folder::Storage, rel: &str) -> String {
    let volume = if storage == folder::Storage::Main {
        "onboard"
    } else {
        "sd"
    };
    let clean = rel.replace('\\', "/");
    format!("file:///mnt/{volume}/{}", clean.trim_start_matches('/'))
}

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

fn is_invalid_utf8(err: &rusqlite::Error) -> bool {
    match err {
        rusqlite::Error::Utf8Error(_, _) => true,
        rusqlite::Error::FromSqlConversionFailure(_, _, inner) => {
            inner.is::<std::str::Utf8Error>() || inner.is::<std::string::FromUtf8Error>()
        }
        _ => false,
    }
}

pub(crate) fn is_corruption_error(err: &rusqlite::Error) -> bool {
    is_invalid_utf8(err)
        || matches!(
            err.sqlite_error_code(),
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
        )
}

pub(crate) fn map_error(err: rusqlite::Error) -> io::Error {
    if is_invalid_utf8(&err) {
        return io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "The Kobo database is corrupted. The database on your Kobo has text that is not valid, which means it is corrupted. Sign out of your Kobo account on the device and sign back in to make it rebuild its database.\n\n{err}"
            ),
        );
    }
    if matches!(
        err.sqlite_error_code(),
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
    ) {
        return io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "The Kobo database is corrupted. Sign out of your Kobo account on the device and sign back in to make it rebuild its database.\n\n{err}"
            ),
        );
    }
    io::Error::other(err)
}

pub(crate) fn read(root: &Path) -> io::Result<Reader> {
    let path = checked_path(root)?;
    match open(&path, OpenFlags::SQLITE_OPEN_READ_ONLY) {
        Ok(db) => Ok(Reader {
            db,
            _snapshot: None,
        }),
        Err(e) if e.sqlite_error_code() == Some(ErrorCode::SystemIoFailure) => snapshot(&path),
        Err(e) => Err(map_error(e)),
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
    let db = open(&copy, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(map_error)?;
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
            exclusive(&path).map_err(map_error)
        }
        result => result.map_err(map_error),
    }
}

// Exclusive mode set before the first access keeps the WAL index in memory.
// SQLite must still lock the actual reader before writing.
fn exclusive(path: &Path) -> rusqlite::Result<Connection> {
    let db = folder::open_sqlite(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.execute_batch("PRAGMA locking_mode=EXCLUSIVE")?;
    Ok(db)
}

/// Read `dbversion.version`, defaulting to `0` when the table/column is missing
/// or has zero rows, while propagating SQLite corruption errors.
pub(crate) fn db_version(db: &Connection) -> rusqlite::Result<i64> {
    if !crate::device_db::has(db, "dbversion", "version")? {
        return Ok(0);
    }
    db.query_row("SELECT version FROM dbversion LIMIT 1", [], |r| {
        match r.get_ref(0)? {
            ValueRef::Integer(n) => Ok(n),
            ValueRef::Real(n) => Ok(n as i64),
            ValueRef::Text(b) => {
                let text = std::str::from_utf8(b).map_err(|e| rusqlite::Error::Utf8Error(0, e))?;
                Ok(text.trim().parse::<i64>().unwrap_or(0))
            }
            ValueRef::Null | ValueRef::Blob(_) => Ok(0),
        }
    })
    .optional()
    .map(Option::unwrap_or_default)
}

pub(crate) struct Context {
    pub db_version: i64,
    pub version: crate::kobo_covers::KoboVersion,
}

impl Context {
    pub(crate) fn read(main: &Path, db: &Connection) -> io::Result<Self> {
        Ok(Self {
            db_version: db_version(db).map_err(map_error)?,
            version: crate::kobo_covers::KoboVersion::read(main),
        })
    }

    pub(crate) fn without_db(main: &Path) -> Self {
        Self {
            db_version: 0,
            version: crate::kobo_covers::KoboVersion::read(main),
        }
    }

    pub(crate) fn check(&self, prefs: &serde_json::Value, legacy: bool) -> Result<(), String> {
        crate::kobo_catalogue::check_database(
            self.db_version,
            &self.version.firmware,
            prefs,
            legacy,
        )
    }

    pub(crate) fn supports_touch_writes(&self, prefs: &serde_json::Value, legacy: bool) -> bool {
        self.db_version >= 53 && self.check(prefs, legacy).is_ok()
    }
}

pub(crate) fn open_read(main: &Path) -> io::Result<(Reader, Context)> {
    let reader = read(main)?;
    let ctx = Context::read(main, &reader.db)?;
    Ok((reader, ctx))
}

pub(crate) fn open_write(main: &Path) -> io::Result<(Connection, Context)> {
    let db = write(main)?;
    let ctx = Context::read(main, &db)?;
    Ok((db, ctx))
}

pub(crate) fn open_write_immediate(main: &Path) -> io::Result<(Connection, Context)> {
    let db = write(main)?;
    db.execute_batch("BEGIN IMMEDIATE").map_err(map_error)?;
    let ctx = Context::read(main, &db)?;
    Ok((db, ctx))
}

pub(crate) fn begin_write<'a>(
    db: &'a mut Connection,
    main: &Path,
) -> io::Result<(Transaction<'a>, Context)> {
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_error)?;
    let ctx = Context::read(main, &tx)?;
    Ok((tx, ctx))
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

    #[test]
    fn corrupted_database_errors_surface_kobo_rebuild_guidance() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(".kobo")).unwrap();
        let path = dir.path().join(DATABASE);
        fs::write(&path, b"not a valid sqlite database file").unwrap();

        for err in [
            read(dir.path()).err().unwrap(),
            write(dir.path()).unwrap_err(),
        ] {
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
            let msg = err.to_string();
            assert!(msg.contains("The Kobo database is corrupted"), "{msg}");
            assert!(msg.contains("sign back in"), "{msg}");
        }

        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE t (s TEXT); INSERT INTO t VALUES (CAST(X'41e3' AS TEXT));")
            .unwrap();
        let utf8_err = db
            .query_row("SELECT s FROM t", [], |r| r.get::<_, String>(0))
            .unwrap_err();
        assert!(is_corruption_error(&utf8_err));
        let mapped = map_error(utf8_err);
        assert_eq!(mapped.kind(), io::ErrorKind::InvalidData);
        assert!(
            mapped
                .to_string()
                .contains("The Kobo database is corrupted"),
            "{mapped}"
        );
        assert!(
            mapped.to_string().contains("text that is not valid"),
            "{mapped}"
        );
        assert!(mapped.to_string().contains("sign back in"), "{mapped}");
    }

    #[test]
    fn db_version_defaults_missing_and_empty_to_zero_and_propagates_corruption() {
        let db = Connection::open_in_memory().unwrap();
        assert_eq!(db_version(&db).unwrap(), 0);

        db.execute_batch("CREATE TABLE dbversion (version INTEGER);")
            .unwrap();
        assert_eq!(db_version(&db).unwrap(), 0);

        db.execute("INSERT INTO dbversion VALUES (NULL)", [])
            .unwrap();
        assert_eq!(db_version(&db).unwrap(), 0);

        db.execute("DELETE FROM dbversion", []).unwrap();
        db.execute("INSERT INTO dbversion VALUES (175)", [])
            .unwrap();
        assert_eq!(db_version(&db).unwrap(), 175);

        db.execute("DELETE FROM dbversion", []).unwrap();
        db.execute("INSERT INTO dbversion VALUES (CAST(X'41e3' AS TEXT))", [])
            .unwrap();
        let err = db_version(&db).unwrap_err();
        assert!(is_corruption_error(&err));
        let mapped = map_error(err);
        assert_eq!(mapped.kind(), io::ErrorKind::InvalidData);
        assert!(
            mapped
                .to_string()
                .contains("The Kobo database is corrupted"),
            "{mapped}"
        );
    }
}
