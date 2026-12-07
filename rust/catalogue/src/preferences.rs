use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

pub(crate) fn config_dir() -> Option<PathBuf> {
    if let Some(path) = env::var_os("BINDERY_CONFIG_DIRECTORY")
        .filter(|v| !v.is_empty())
        .or_else(|| env::var_os("CALIBRE_CONFIG_DIRECTORY").filter(|v| !v.is_empty()))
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

pub fn read_tweaks() -> serde_json::Map<String, serde_json::Value> {
    config_dir()
        .map(|dir| read_tweaks_in(&dir))
        .unwrap_or_default()
}

pub fn read_tweaks_in(dir: &Path) -> serde_json::Map<String, serde_json::Value> {
    match fs::read(dir.join("tweaks.json")) {
        Ok(bytes) => {
            if bytes.iter().all(u8::is_ascii_whitespace) {
                return serde_json::Map::new();
            }
            serde_json::from_slice(&bytes).unwrap_or_default()
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => fs::read_to_string(dir.join("tweaks.py"))
            .map(|src| parse_tweaks_py(&src))
            .unwrap_or_default(),
        Err(_) => serde_json::Map::new(),
    }
}

fn is_py_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn parse_py_literal_value(src: &str) -> Option<serde_json::Value> {
    if let Ok(lit) = src.parse::<py_literal::Value>() {
        return crate::conversion_preferences::json_value(lit).ok();
    }
    let inner = src
        .strip_prefix("'''")
        .and_then(|s| s.strip_suffix("'''"))
        .or_else(|| {
            src.strip_prefix("\"\"\"")
                .and_then(|s| s.strip_suffix("\"\"\""))
        })?;
    let mut quoted = String::with_capacity(inner.len() + 2);
    quoted.push('"');
    let mut escaped = false;
    for c in inner.chars() {
        if escaped {
            quoted.push(c);
            escaped = false;
        } else if c == '\\' {
            quoted.push('\\');
            escaped = true;
        } else if c == '"' {
            quoted.push_str("\\\"");
        } else if c == '\n' {
            quoted.push_str("\\n");
        } else if c == '\r' {
            quoted.push_str("\\r");
        } else {
            quoted.push(c);
        }
    }
    quoted.push('"');
    let lit = quoted.parse::<py_literal::Value>().ok()?;
    crate::conversion_preferences::json_value(lit).ok()
}

fn parse_tweaks_py(source: &str) -> serde_json::Map<String, serde_json::Value> {
    let mut out = serde_json::Map::new();
    let mut current = String::new();
    let mut quote: Option<(char, bool)> = None;
    let mut depth = 0usize;

    let mut flush = |buf: &mut String| {
        let stmt = buf.trim();
        if let Some((lhs, rhs)) = stmt.split_once('=') {
            let key = lhs.trim();
            let val_src = rhs.trim();
            if is_py_ident(key)
                && !val_src.is_empty()
                && !val_src.starts_with('=')
                && let Some(val) = parse_py_literal_value(val_src)
            {
                out.insert(key.to_owned(), val);
            }
        }
        buf.clear();
    };

    for line in source.lines() {
        let chars: Vec<char> = line.chars().collect();
        let mut i = 0;
        let mut escaped = false;
        while i < chars.len() {
            let c = chars[i];
            if let Some((q, triple)) = quote {
                current.push(c);
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if triple {
                    if c == q && i + 2 < chars.len() && chars[i + 1] == q && chars[i + 2] == q {
                        current.push(q);
                        current.push(q);
                        i += 2;
                        quote = None;
                    }
                } else if c == q {
                    quote = None;
                }
            } else {
                match c {
                    '#' => break,
                    '\'' | '"' => {
                        current.push(c);
                        if i + 2 < chars.len() && chars[i + 1] == c && chars[i + 2] == c {
                            current.push(c);
                            current.push(c);
                            i += 2;
                            quote = Some((c, true));
                        } else {
                            quote = Some((c, false));
                        }
                    }
                    '(' | '[' | '{' => {
                        depth += 1;
                        current.push(c);
                    }
                    ')' | ']' | '}' => {
                        depth = depth.saturating_sub(1);
                        current.push(c);
                    }
                    _ => current.push(c),
                }
            }
            i += 1;
        }
        if let Some((_, true)) = quote {
            current.push('\n');
            continue;
        }
        if depth > 0 {
            current.push(' ');
            continue;
        }
        let trimmed_end = current.trim_end();
        if let Some(without_slash) = trimmed_end.strip_suffix('\\') {
            let new_len = without_slash.len();
            current.truncate(new_len);
            continue;
        }
        quote = None;
        flush(&mut current);
    }
    flush(&mut current);
    out
}

pub fn last_library() -> Option<PathBuf> {
    let config = config_dir()?;
    for name in ["global.py.json", "bindery.json", "calibre-rune.json"] {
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
    edit_config(&dir, "global.py.json", ".bindery-global.lock", |prefs| {
        prefs.insert("library_path".into(), serde_json::json!(path));
        Ok(())
    })?;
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
    "EPUB", "KEPUB", "AZW3", "MOBI", "KFX", "LIT", "PRC", "FB2", "DOCX", "ODT", "RTF", "HTMLZ",
    "HTML", "HTM", "XHTML", "ZIP", "TXTZ", "MD", "TXT",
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

pub fn edit_gui(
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
        Ok(bytes) if bytes.iter().all(u8::is_ascii_whitespace) => Default::default(),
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

    #[test]
    fn empty_config_env_vars_and_empty_json_files_and_library_path_parity() {
        let child = "BINDERY_PREFS_PARITY_CHILD";
        if env::var_os(child).is_none() {
            let cfg = tempfile::tempdir().unwrap();
            let status = Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "preferences::tests::empty_config_env_vars_and_empty_json_files_and_library_path_parity",
                    "--nocapture",
                ])
                .env(child, "1")
                .env("BINDERY_CONFIG_DIRECTORY", "")
                .env("CALIBRE_CONFIG_DIRECTORY", cfg.path())
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        // Empty BINDERY_CONFIG_DIRECTORY must fall through to CALIBRE_CONFIG_DIRECTORY.
        let dir = config_dir().unwrap();
        assert!(!dir.as_os_str().is_empty());

        // 0-byte and whitespace-only JSON files are treated as `{}`; corrupt JSON errors.
        fs::write(dir.join("empty.json"), b"").unwrap();
        edit_config(&dir, "empty.json", ".empty.lock", |m| {
            m.insert("k".into(), serde_json::json!(1));
            Ok(())
        })
        .unwrap();
        assert_eq!(read_json("empty.json")["k"], 1);

        fs::write(dir.join("ws.json"), b"  \n\t ").unwrap();
        edit_config(&dir, "ws.json", ".ws.lock", |m| {
            m.insert("k".into(), serde_json::json!(2));
            Ok(())
        })
        .unwrap();
        assert_eq!(read_json("ws.json")["k"], 2);

        fs::write(dir.join("corrupt.json"), b"{bad").unwrap();
        assert!(edit_config(&dir, "corrupt.json", ".corrupt.lock", |_| Ok(())).is_err());

        // remember() writes library_path to global.py.json preserving unknown keys;
        // last_library() prefers global.py.json over stale bindery.json.
        let lib_a = tempfile::tempdir().unwrap();
        let lib_b = tempfile::tempdir().unwrap();
        crate::create(lib_a.path()).unwrap();
        crate::create(lib_b.path()).unwrap();
        fs::write(
            dir.join("bindery.json"),
            serde_json::to_vec(&serde_json::json!({"library_path": lib_a.path()})).unwrap(),
        )
        .unwrap();
        fs::write(dir.join("global.py.json"), r#"{"keep_me": true}"#).unwrap();

        // Fallback to bindery.json when global.py.json has no library_path yet.
        assert_eq!(last_library().as_deref(), Some(lib_a.path()));

        remember(lib_b.path()).unwrap();
        assert_eq!(last_library().as_deref(), Some(lib_b.path()));
        let global = read_json("global.py.json");
        assert_eq!(global["keep_me"], true);
        assert_eq!(
            global["library_path"],
            lib_b.path().to_string_lossy().as_ref()
        );

        // Exported edit_gui preserves unknown keys.
        edit_gui(&dir, |prefs| {
            prefs.insert("custom_gui_key".into(), serde_json::json!("ok"));
            Ok(())
        })
        .unwrap();
        let gui = read_json("gui.json");
        assert_eq!(gui["custom_gui_key"], "ok");
        assert!(gui["library_usage_stats"].is_object());
    }

    #[test]
    fn read_tweaks_prefers_json_and_falls_back_to_legacy_tweaks_py() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("tweaks.py"),
            r#"
#: Calibre legacy tweaks
# Full-line comment
author_sort_copy_method = 'copy'  # inline comment
author_use_surname_prefixes = True
author_name_copywords = [
    'agency',  # comment inside list
    'studio #1',
]
per_language_title_sort_articles = {
    'eng': ('A\\s+', 'The\\s+'),
}
multiline_text = '''line1
line2'''
# Unparseable expression should be ignored cleanly
bad_expr = some_func(1, 2)
save_template_title_series_sorting = "strictly_alphabetic"
"#,
        )
        .unwrap();
        let tweaks = read_tweaks_in(dir.path());
        assert_eq!(tweaks["author_sort_copy_method"], "copy");
        assert_eq!(tweaks["author_use_surname_prefixes"], true);
        assert_eq!(
            tweaks["author_name_copywords"],
            serde_json::json!(["agency", "studio #1"])
        );
        assert_eq!(
            tweaks["per_language_title_sort_articles"]["eng"],
            serde_json::json!(["A\\s+", "The\\s+"])
        );
        assert_eq!(tweaks["multiline_text"], "line1\nline2");
        assert_eq!(
            tweaks["save_template_title_series_sorting"],
            "strictly_alphabetic"
        );
        assert!(!tweaks.contains_key("bad_expr"));

        // When tweaks.json exists, it takes precedence over tweaks.py.
        fs::write(
            dir.path().join("tweaks.json"),
            r#"{"author_sort_copy_method": "invert"}"#,
        )
        .unwrap();
        let from_json = read_tweaks_in(dir.path());
        assert_eq!(from_json["author_sort_copy_method"], "invert");
        assert!(!from_json.contains_key("save_template_title_series_sorting"));
    }
}
