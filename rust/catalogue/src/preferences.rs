use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

pub(crate) fn config_dir() -> Option<PathBuf> {
    if let Some(path) = env::var_os("CALIBRE_CONFIG_DIRECTORY") {
        return Some(PathBuf::from(path));
    }
    if cfg!(target_os = "macos") {
        env::var_os("HOME").map(|path| PathBuf::from(path).join("Library/Preferences/calibre"))
    } else if cfg!(target_os = "windows") {
        env::var_os("APPDATA").map(|path| PathBuf::from(path).join("calibre"))
    } else {
        env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|path| PathBuf::from(path).join(".config")))
            .map(|dir| dir.join("calibre"))
    }
}

pub(crate) fn read_json(name: &str) -> serde_json::Value {
    config_dir()
        .and_then(|dir| fs::read(dir.join(name)).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub fn last_library() -> Option<PathBuf> {
    let config = config_dir()?;
    for name in ["calibre-rune.json", "global.py.json"] {
        if let Some(path) = fs::read(config.join(name))
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .and_then(|v| v.get("library_path")?.as_str().map(PathBuf::from))
            .filter(|path| path.join("metadata.db").is_file())
        {
            return Some(path);
        }
    }
    None
}

/// The standalone Content server opens libraries in the desktop's usage order.
pub fn known_libraries() -> Vec<PathBuf> {
    let gui = read_json("gui.json");
    let stats = gui["library_usage_stats"].as_object();
    if let Some(stats) = stats.filter(|stats| !stats.is_empty()) {
        let mut paths: Vec<_> = stats.iter().collect();
        paths.sort_by_key(|(_, count)| std::cmp::Reverse(count.as_u64().unwrap_or(0)));
        return paths
            .into_iter()
            .map(|(path, _)| PathBuf::from(path))
            .filter(|path| path.join("metadata.db").is_file())
            .collect();
    }
    last_library().into_iter().collect()
}

pub fn remember(path: &Path) -> io::Result<()> {
    let dir = config_dir().ok_or_else(|| io::Error::other("No calibre settings directory"))?;
    fs::create_dir_all(&dir)?;
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer(
        file.as_file_mut(),
        &serde_json::json!({"library_path":path}),
    )?;
    file.flush()?;
    file.persist(dir.join("calibre-rune.json"))?;
    edit_gui(&dir, |prefs| {
        let stats = prefs
            .entry("library_usage_stats")
            .or_insert_with(|| serde_json::json!({}));
        let stats = stats
            .as_object_mut()
            .ok_or_else(|| io::Error::other("Invalid library usage settings"))?;
        let key = path
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/");
        let count = stats
            .get(&key)
            .and_then(|n| n.as_u64())
            .unwrap_or(0)
            .saturating_add(1);
        stats.insert(key, count.into());
        if stats.len() > 500 {
            let mut ordered: Vec<_> = stats
                .iter()
                .map(|(path, count)| (path.clone(), count.as_u64().unwrap_or(0)))
                .collect();
            ordered.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
            for (path, _) in &ordered[500..] {
                stats.remove(path);
            }
        }
        Ok(())
    })
}

const REPLACE_FORMATS: &str = "duplicates_question_replace_formats";

pub fn replace_duplicate_formats() -> bool {
    config_dir()
        .and_then(|dir| fs::read(dir.join("gui.json")).ok())
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|prefs| prefs[REPLACE_FORMATS].as_bool())
        .unwrap_or(true)
}

pub fn set_replace_duplicate_formats(value: bool) -> io::Result<()> {
    let dir = config_dir().ok_or_else(|| io::Error::other("Missing calibre settings directory"))?;
    edit_gui(&dir, |prefs| {
        prefs.insert(REPLACE_FORMATS.to_owned(), value.into());
        Ok(())
    })
}

fn edit_gui(
    dir: &Path,
    change: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>) -> io::Result<()>,
) -> io::Result<()> {
    edit_config(dir, "gui.json", ".rune-gui-prefs.lock", change)
}

pub(crate) fn edit_config(
    dir: &Path,
    filename: &str,
    lock_name: &str,
    change: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>) -> io::Result<()>,
) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join(lock_name))?;
    lock.lock()?;
    let path = dir.join(filename);
    let mut prefs: serde_json::Map<String, serde_json::Value> = match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Default::default(),
        Err(e) => return Err(e),
    };
    change(&mut prefs)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(tmp.as_file_mut(), &prefs)?;
    tmp.as_file_mut().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}
