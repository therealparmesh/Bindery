use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

pub(crate) fn config_dir() -> Option<PathBuf> {
    if let Some(path) =
        env::var_os("BINDERY_CONFIG_DIRECTORY").or_else(|| env::var_os("CALIBRE_CONFIG_DIRECTORY"))
    {
        return Some(PathBuf::from(path));
    }
    let base = if cfg!(target_os = "macos") {
        env::var_os("HOME").map(|path| PathBuf::from(path).join("Library/Preferences"))
    } else if cfg!(target_os = "windows") {
        env::var_os("APPDATA").map(PathBuf::from)
    } else {
        env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|path| PathBuf::from(path).join(".config")))
    }?;
    let bindery = base.join("bindery");
    if bindery.is_dir() {
        return Some(bindery);
    }
    let calibre = base.join("calibre");
    if calibre.is_dir() {
        return Some(calibre);
    }
    Some(bindery)
}

pub(crate) fn read_json(name: &str) -> serde_json::Value {
    config_dir()
        .and_then(|dir| fs::read(dir.join(name)).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub fn last_library() -> Option<PathBuf> {
    let config = config_dir()?;
    for name in ["bindery.json", "calibre-rune.json", "global.py.json"] {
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

/// Return recently opened calibre/Bindery libraries from `gui.json`'s `library_usage_stats`,
/// ordered by usage count descending and filtered to existing libraries on disk.
pub fn recent_libraries() -> Vec<PathBuf> {
    let mut entries: Vec<(PathBuf, u64)> = read_json("gui.json")["library_usage_stats"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(path, count)| {
            let pb = PathBuf::from(path);
            pb.join("metadata.db")
                .is_file()
                .then(|| (pb, count.as_u64().unwrap_or(0)))
        })
        .collect();
    entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut out = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut push_unique = |p: PathBuf| {
        let key = p.canonicalize().unwrap_or_else(|_| p.clone());
        if seen.insert(key) {
            out.push(p);
        }
    };
    if let Some(last) = last_library() {
        push_unique(last);
    }
    for (p, _) in entries {
        push_unique(p);
    }
    out
}

pub fn remember(path: &Path) -> io::Result<()> {
    let dir = config_dir().ok_or_else(|| io::Error::other("No Bindery settings directory"))?;
    fs::create_dir_all(&dir)?;
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer(
        file.as_file_mut(),
        &serde_json::json!({"library_path":path}),
    )?;
    file.flush()?;
    file.persist(dir.join("bindery.json"))?;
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

pub const DEFAULT_INPUT_FORMAT_ORDER: &[&str] = &[
    "EPUB", "AZW3", "MOBI", "LIT", "PRC", "FB2", "HTML", "HTM", "XHTM", "SHTML", "XHTML", "ZIP",
    "DOCX", "ODT", "RTF", "PDF", "TXT",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddingBooks {
    pub add_formats_to_existing: bool,
    pub automerge: String,
    pub replace_duplicate_formats: bool,
}

impl AddingBooks {
    pub fn load() -> Self {
        let global = read_json("global.py.json");
        let gui = read_json("gui.json");
        let automerge = match gui["automerge"].as_str() {
            Some("overwrite") => "overwrite",
            Some("new record") => "new record",
            _ => "ignore",
        };
        Self {
            add_formats_to_existing: global["add_formats_to_existing"] == true,
            automerge: automerge.to_owned(),
            replace_duplicate_formats: gui[REPLACE_FORMATS].as_bool().unwrap_or(true),
        }
    }

    pub fn save(&self) -> io::Result<()> {
        let dir = config_dir().ok_or_else(|| io::Error::other("No Bindery settings directory"))?;
        let mode = match self.automerge.as_str() {
            "overwrite" => "overwrite",
            "new record" => "new record",
            _ => "ignore",
        };
        edit_config(&dir, "global.py.json", ".bindery-global.lock", |prefs| {
            prefs.insert(
                "add_formats_to_existing".into(),
                self.add_formats_to_existing.into(),
            );
            Ok(())
        })?;
        edit_gui(&dir, |prefs| {
            prefs.insert("automerge".into(), mode.into());
            prefs.insert(
                REPLACE_FORMATS.to_owned(),
                self.replace_duplicate_formats.into(),
            );
            Ok(())
        })
    }
}

pub fn input_format_order() -> Vec<String> {
    let global = read_json("global.py.json");
    let stored: Vec<String> =
        serde_json::from_value(global["input_format_order"].clone()).unwrap_or_default();
    if stored.is_empty() {
        DEFAULT_INPUT_FORMAT_ORDER
            .iter()
            .map(|s| (*s).to_owned())
            .collect()
    } else {
        stored
    }
}

pub fn set_input_format_order(order: &[String]) -> io::Result<()> {
    let dir = config_dir().ok_or_else(|| io::Error::other("No Bindery settings directory"))?;
    let mut seen = std::collections::BTreeSet::new();
    let cleaned: Vec<String> = order
        .iter()
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty() && seen.insert(s.clone()))
        .collect();
    if cleaned.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Enter at least one input format.",
        ));
    }
    edit_config(&dir, "global.py.json", ".bindery-global.lock", |prefs| {
        prefs.insert("input_format_order".into(), serde_json::json!(cleaned));
        Ok(())
    })
}

pub fn replace_duplicate_formats() -> bool {
    config_dir()
        .and_then(|dir| fs::read(dir.join("gui.json")).ok())
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|prefs| prefs[REPLACE_FORMATS].as_bool())
        .unwrap_or(true)
}

pub fn set_replace_duplicate_formats(value: bool) -> io::Result<()> {
    let dir = config_dir().ok_or_else(|| io::Error::other("No Bindery settings directory"))?;
    edit_gui(&dir, |prefs| {
        prefs.insert(REPLACE_FORMATS.to_owned(), value.into());
        Ok(())
    })
}

fn edit_gui(
    dir: &Path,
    change: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>) -> io::Result<()>,
) -> io::Result<()> {
    edit_config(dir, "gui.json", ".bindery-gui-prefs.lock", change)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn adding_books_and_input_format_order_roundtrip() {
        let child = "BINDERY_PREFS_ROUNDTRIP_CHILD";
        if env::var_os(child).is_none() {
            let cfg = tempfile::tempdir().unwrap();
            let status = Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "preferences::tests::adding_books_and_input_format_order_roundtrip",
                    "--nocapture",
                ])
                .env(child, "1")
                .env("BINDERY_CONFIG_DIRECTORY", cfg.path())
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let dir = config_dir().unwrap();
        fs::create_dir_all(&dir).unwrap();
        // Seed unrelated keys to verify they are preserved.
        fs::write(
            dir.join("global.py.json"),
            r#"{"unrelated_global": 42, "input_format_order": []}"#,
        )
        .unwrap();
        fs::write(dir.join("gui.json"), r#"{"unrelated_gui": "keep"}"#).unwrap();

        // Empty stored input_format_order falls back to DEFAULT_INPUT_FORMAT_ORDER.
        assert_eq!(
            input_format_order(),
            DEFAULT_INPUT_FORMAT_ORDER
                .iter()
                .map(|s| (*s).to_owned())
                .collect::<Vec<_>>()
        );
        assert!(set_input_format_order(&["  ".into()]).is_err());
        set_input_format_order(&["azw3".into(), "epub".into(), "AZW3".into(), "mobi".into()])
            .unwrap();
        assert_eq!(input_format_order(), vec!["AZW3", "EPUB", "MOBI"]);

        let prefs = AddingBooks {
            add_formats_to_existing: true,
            automerge: "overwrite".into(),
            replace_duplicate_formats: false,
        };
        prefs.save().unwrap();
        assert_eq!(AddingBooks::load(), prefs);

        let global: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join("global.py.json")).unwrap()).unwrap();
        let gui: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join("gui.json")).unwrap()).unwrap();
        assert_eq!(global["unrelated_global"], 42);
        assert_eq!(gui["unrelated_gui"], "keep");
    }
}
