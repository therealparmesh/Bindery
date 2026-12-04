//! The optional key is shared with calibre's Ebook Metadata Repair preferences.
use fs2::FileExt;
use serde_json::{Map, Value};
use std::{
    fs::{self, File, OpenOptions},
    io::{Error, ErrorKind, Write},
    path::Path,
};

pub(super) const FILE: &str = "plugins/ebook_metadata_repair.json";

fn read(path: &Path) -> std::io::Result<Map<String, Value>> {
    match File::open(path) {
        Ok(file) => Ok(serde_json::from_reader(file)?),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Map::new()),
        Err(e) => Err(e),
    }
}
pub fn google_key_configured() -> Result<bool, String> {
    let path = crate::Providers::new()?.config.join(FILE);
    let prefs = read(&path).map_err(|e| e.to_string())?;
    Ok(prefs
        .get("google_key")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty()))
}
pub fn set_google_key(key: &str) -> Result<(), String> {
    let path = crate::Providers::new()?.config.join(FILE);
    save(&path, key).map_err(|e| e.to_string())
}
fn save(path: &Path, key: &str) -> std::io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| Error::other("Invalid edition repair settings path"))?;
    fs::create_dir_all(dir)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("json.lock"))?;
    lock.lock_exclusive()?;
    let mut prefs = read(path)?;
    prefs.insert("google_key".into(), key.trim().into());
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(&mut temp, &prefs)?;
    temp.write_all(b"\n")?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn key_changes_preserve_other_preferences_and_reject_invalid_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plugins/ebook_metadata_repair.json");
        save(&path, " fixture ").unwrap();
        assert_eq!(read(&path).unwrap()["google_key"], "fixture");
        fs::write(
            &path,
            br#"{"google_key":"fixture","other":{"example":true}}"#,
        )
        .unwrap();
        save(&path, "").unwrap();
        let prefs = read(&path).unwrap();
        assert_eq!(prefs["google_key"], "");
        assert_eq!(prefs["other"]["example"], true);
        fs::write(&path, b"broken").unwrap();
        assert!(save(&path, "x").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"broken");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
        }
    }
}
