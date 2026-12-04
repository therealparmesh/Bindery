use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

fn config_dir() -> Option<PathBuf> {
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
    Ok(())
}
