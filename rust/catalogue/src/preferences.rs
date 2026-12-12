use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

fn platform_config_base() -> Option<PathBuf> {
    let non_empty = |k: &str| env::var_os(k).filter(|v| !v.is_empty());
    if cfg!(target_os = "macos") {
        non_empty("HOME").map(|path| PathBuf::from(path).join("Library/Preferences"))
    } else if cfg!(target_os = "windows") {
        non_empty("APPDATA").map(PathBuf::from)
    } else {
        non_empty("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| non_empty("HOME").map(|path| PathBuf::from(path).join(".config")))
    }
}

/// Bindery's dedicated configuration directory (`<config_base>/bindery` unless overridden).
pub fn bindery_config_dir() -> Option<PathBuf> {
    if let Some(path) = env::var_os("BINDERY_CONFIG_DIRECTORY").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(path));
    }
    Some(platform_config_base()?.join("bindery"))
}

/// Bindery's dedicated state directory for Bindery-only artifacts (locks, FTS index).
/// Always resolves to `BINDERY_CONFIG_DIRECTORY`, `<config_base>/bindery`, or a
/// temp fallback — NEVER `<config_base>/calibre` or inside a library folder.
pub fn bindery_state_dir() -> PathBuf {
    bindery_config_dir().unwrap_or_else(|| env::temp_dir().join("bindery-state"))
}

pub(crate) fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Open and acquire an advisory lock file inside Bindery's state `locks/` directory
/// (falling back to `<temp_dir>/bindery-locks`), keeping lock files out of both
/// Calibre library folders and `~/.config/calibre`.
pub(crate) fn acquire_state_lock(filename: &str) -> io::Result<fs::File> {
    let open_in = |dir: PathBuf| -> io::Result<fs::File> {
        fs::create_dir_all(&dir)?;
        let f = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join(filename))?;
        f.lock()?;
        Ok(f)
    };
    match open_in(bindery_state_dir().join("locks")) {
        Ok(f) => Ok(f),
        Err(_) => open_in(env::temp_dir().join("bindery-locks")),
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    let mut normal_depth = 0usize;
    let mut has_root = false;
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => {
                out.push(p.as_os_str());
                normal_depth = 0;
            }
            Component::RootDir => {
                out.push(comp.as_os_str());
                has_root = true;
                normal_depth = 0;
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if normal_depth > 0 {
                    out.pop();
                    normal_depth -= 1;
                } else if !has_root {
                    out.push(comp.as_os_str());
                }
            }
            Component::Normal(part) => {
                out.push(part);
                normal_depth += 1;
            }
        }
    }
    out
}

fn canonicalize_for_lock(path: &Path) -> PathBuf {
    use std::path::Component;
    if path.as_os_str().is_empty() {
        return PathBuf::new();
    }
    if let Ok(canon) = path.canonicalize() {
        return canon;
    }
    let comps: Vec<Component<'_>> = path.components().collect();
    let mut probe = PathBuf::new();
    let mut existing: Option<(PathBuf, usize)> = None;
    for (i, comp) in comps.iter().enumerate() {
        probe.push(comp.as_os_str());
        if matches!(comp, Component::Prefix(_)) {
            continue;
        }
        if let Ok(canon) = probe.canonicalize() {
            existing = Some((canon, i + 1));
        } else {
            break;
        }
    }
    let (mut base, rest) = match existing {
        Some((canon, idx)) => (canon, &comps[idx..]),
        None => {
            let has_anchor = comps
                .iter()
                .any(|c| matches!(c, Component::Prefix(_) | Component::RootDir));
            if !has_anchor && let Ok(canon) = Path::new(".").canonicalize() {
                (canon, comps.as_slice())
            } else {
                return normalize_lexical(path);
            }
        }
    };
    let mut tail_path = PathBuf::new();
    for comp in rest {
        tail_path.push(comp.as_os_str());
    }
    let normalized_tail = normalize_lexical(&tail_path);
    for comp in normalized_tail.components() {
        match comp {
            Component::CurDir | Component::RootDir => {}
            Component::ParentDir => {
                base.pop();
            }
            Component::Normal(part) => base.push(part),
            Component::Prefix(p) => base.push(p.as_os_str()),
        }
    }
    base.canonicalize().unwrap_or(base)
}

/// Acquire an exclusive advisory lock for `path` inside Bindery's state `locks/`
/// directory (falling back to `<temp_dir>/bindery-locks`), keyed by FNV-1a hash of
/// the canonicalized path.
pub fn acquire_path_lock(prefix: &str, path: &Path) -> io::Result<fs::File> {
    let canon = canonicalize_for_lock(path);
    let hash = fnv1a64(canon.as_os_str().as_encoded_bytes());
    acquire_state_lock(&format!("{prefix}-{hash:016x}.lock"))
}

pub(crate) fn config_lock(dir: &Path, lock_name: &str) -> io::Result<fs::File> {
    let canon = canonicalize_for_lock(dir);
    let mut key = canon.as_os_str().as_encoded_bytes().to_vec();
    key.push(0);
    key.extend_from_slice(lock_name.as_bytes());
    let hash = fnv1a64(&key);
    let safe: String = lock_name
        .trim_start_matches('.')
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    acquire_state_lock(&format!("cfg-{safe}-{hash:016x}.lock"))
}

/// OS-standard calibre configuration directory, if it exists on disk.
pub fn detected_calibre_config_dir() -> Option<PathBuf> {
    if let Some(path) = env::var_os("CALIBRE_CONFIG_DIRECTORY").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(path);
        return p.is_dir().then_some(p);
    }
    let dir = platform_config_base()?.join("calibre");
    dir.is_dir().then_some(dir)
}

/// Active configuration directory shared across Bindery crates.
/// Prefers `BINDERY_CONFIG_DIRECTORY`, then `CALIBRE_CONFIG_DIRECTORY`, then an existing
/// `<base>/bindery` directory, falling back to an existing `<base>/calibre` directory for
/// zero-config compatibility with an existing calibre installation.
pub fn config_dir() -> Option<PathBuf> {
    if let Some(path) = env::var_os("BINDERY_CONFIG_DIRECTORY")
        .filter(|v| !v.is_empty())
        .or_else(|| env::var_os("CALIBRE_CONFIG_DIRECTORY").filter(|v| !v.is_empty()))
    {
        return Some(PathBuf::from(path));
    }
    let base = platform_config_base()?;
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

fn read_tweaks_in(dir: &Path) -> serde_json::Map<String, serde_json::Value> {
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
    // Strip optional Python string prefixes (r, R, u, U, ru, ur, etc.) before quotes.
    let prefix_len = src
        .bytes()
        .take(2)
        .take_while(|b| matches!(b, b'r' | b'R' | b'u' | b'U'))
        .count();
    let prefix = &src[..prefix_len];
    let rest = &src[prefix_len..];
    let is_raw = prefix.bytes().any(|b| matches!(b, b'r' | b'R'));

    // Handle triple-quoted strings (including raw/unicode variants: r''', r""", u''', u""").
    if let Some(inner) = rest
        .strip_prefix("'''")
        .and_then(|s| s.strip_suffix("'''"))
        .or_else(|| {
            rest.strip_prefix("\"\"\"")
                .and_then(|s| s.strip_suffix("\"\"\""))
        })
    {
        if is_raw {
            return Some(serde_json::Value::String(inner.to_owned()));
        }
        return unescape_py_string(inner);
    }

    // Handle single-quoted raw/unicode strings (e.g. r'...', u'...', r"...", u"...")
    // if py_literal did not accept the prefix directly.
    if prefix_len > 0
        && let Some(inner) = rest
            .strip_prefix('\'')
            .and_then(|s| s.strip_suffix('\''))
            .or_else(|| rest.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
    {
        if is_raw {
            return Some(serde_json::Value::String(inner.to_owned()));
        }
        return unescape_py_string(inner);
    }

    None
}

fn unescape_py_string(inner: &str) -> Option<serde_json::Value> {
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
    "HTML", "HTM", "XHTML", "ZIP", "TXTZ", "MD", "TXT", "PDF",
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

pub const DEFAULT_OUTPUT_FORMAT: &str = "EPUB";

pub fn output_format() -> String {
    let global = read_json("global.py.json");
    global["output_format"]
        .as_str()
        .and_then(bindery_formats::canonical_output_format)
        .filter(|&fmt| fmt != "oeb")
        .map(str::to_ascii_uppercase)
        .unwrap_or_else(|| DEFAULT_OUTPUT_FORMAT.to_owned())
}

pub fn set_output_format(fmt: &str) -> io::Result<()> {
    let Some(canonical) = bindery_formats::canonical_output_format(fmt).filter(|&f| f != "oeb")
    else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Unsupported output format: {}", fmt.trim()),
        ));
    };
    let dir = config_dir().ok_or_else(|| io::Error::other("No Bindery settings directory"))?;
    let upper = canonical.to_ascii_uppercase();
    edit_config(&dir, "global.py.json", ".bindery-global.lock", |prefs| {
        prefs.insert("output_format".into(), serde_json::json!(upper));
        Ok(())
    })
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
    let _lock = config_lock(dir, lock_name)?;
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

/// Summary of a non-destructive Calibre preferences & library migration.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MigrationReport {
    pub files_migrated: Vec<String>,
    pub libraries_found: Vec<PathBuf>,
}

/// Discover existing Calibre libraries referenced by a Calibre configuration directory
/// (`global.py.json` `library_path` + `gui.json` `library_usage_stats`).
pub fn discover_calibre_libraries(calibre_config_dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut push_if_valid = |p: PathBuf| {
        if p.join("metadata.db").is_file() {
            let key = p.canonicalize().unwrap_or_else(|_| p.clone());
            if seen.insert(key) {
                found.push(p);
            }
        }
    };
    if let Ok(bytes) = fs::read(calibre_config_dir.join("global.py.json"))
        && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes)
        && let Some(path) = v["library_path"].as_str().filter(|s| !s.is_empty())
    {
        push_if_valid(PathBuf::from(path));
    }
    if let Ok(bytes) = fs::read(calibre_config_dir.join("gui.json"))
        && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes)
        && let Some(stats) = v["library_usage_stats"].as_object()
    {
        let mut ranked: Vec<(PathBuf, u64)> = stats
            .iter()
            .map(|(p, c)| (PathBuf::from(p), c.as_u64().unwrap_or(0)))
            .collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        for (p, _) in ranked {
            push_if_valid(p);
        }
    }
    found
}

fn migration_lock(parent: &Path, dst: &Path) -> io::Result<fs::File> {
    let filename = dst.file_name().and_then(|n| n.to_str()).unwrap_or("config");
    let lock_name = match filename {
        "global.py.json" => ".bindery-global.lock".to_owned(),
        "gui.json" => ".bindery-gui-prefs.lock".to_owned(),
        "save_to_disk.py.json" => ".bindery-save-to-disk.lock".to_owned(),
        _ if parent.file_name().and_then(|n| n.to_str()) == Some("conversion")
            && let Some(stem) = filename.strip_suffix(".py") =>
        {
            format!(".bindery-{}.lock", stem.trim_end_matches("_output"))
        }
        _ => format!(".bindery-{filename}.lock"),
    };
    config_lock(parent, &lock_name)
}

fn merge_json_object_file(src: &Path, dst: &Path) -> io::Result<bool> {
    let bytes = match fs::read(src) {
        Ok(b) if b.iter().all(u8::is_ascii_whitespace) => return Ok(false),
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let incoming: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    let parent = dst
        .parent()
        .ok_or_else(|| io::Error::other("Invalid destination config path"))?;
    fs::create_dir_all(parent)?;
    let _lock = migration_lock(parent, dst)?;
    let mut merged: serde_json::Map<String, serde_json::Value> = match fs::read(dst) {
        Ok(b) if !b.iter().all(u8::is_ascii_whitespace) => {
            serde_json::from_slice(&b).unwrap_or_default()
        }
        _ => serde_json::Map::new(),
    };
    // Preserve all Calibre keys (including unknown keys for backwards compatibility),
    // with imported Calibre preferences updating matching keys cleanly.
    merged.extend(incoming);
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(tmp.as_file_mut(), &merged)?;
    tmp.as_file_mut().sync_all()?;
    tmp.persist(dst)?;
    Ok(true)
}

fn merge_conversion_file(src: &Path, dst: &Path) -> io::Result<bool> {
    let bytes = match fs::read(src) {
        Ok(b) if b.iter().all(u8::is_ascii_whitespace) => return Ok(false),
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let incoming =
        crate::conversion_preferences::decode_recommendations(&bytes).map_err(io::Error::other)?;
    if incoming.is_empty() {
        return Ok(false);
    }
    let parent = dst
        .parent()
        .ok_or_else(|| io::Error::other("Invalid destination conversion config path"))?;
    fs::create_dir_all(parent)?;
    let _lock = migration_lock(parent, dst)?;
    let mut merged = match fs::read(dst) {
        Ok(b) => crate::conversion_preferences::decode_recommendations(&b).unwrap_or_default(),
        Err(_) => serde_json::Map::new(),
    };
    merged.extend(incoming);
    use std::io::Write;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(b"json:")?;
    serde_json::to_writer_pretty(tmp.as_file_mut(), &merged)?;
    tmp.as_file_mut().sync_all()?;
    tmp.persist(dst)?;
    Ok(true)
}

/// Non-destructively migrate Calibre preferences into a Bindery configuration directory.
/// Leaves `source_calibre_dir` completely untouched and preserves unknown Calibre keys
/// so migrated files remain backwards-compatible with Calibre.
pub fn migrate_calibre_preferences(
    source_calibre_dir: &Path,
    dest_bindery_dir: &Path,
) -> io::Result<MigrationReport> {
    if !source_calibre_dir.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "Calibre settings folder not found: {}",
                source_calibre_dir.display()
            ),
        ));
    }
    let libraries_found = discover_calibre_libraries(source_calibre_dir);
    let same_dir = dest_bindery_dir.exists()
        && same_file::is_same_file(source_calibre_dir, dest_bindery_dir).unwrap_or(false);
    if same_dir {
        return Ok(MigrationReport {
            files_migrated: Vec::new(),
            libraries_found,
        });
    }
    fs::create_dir_all(dest_bindery_dir)?;
    let mut files_migrated = Vec::new();

    // 1. Core top-level JSON preference files.
    for name in [
        "global.py.json",
        "gui.json",
        "save_to_disk.py.json",
        "customize.py.json",
        "mtp_devices.json",
    ] {
        if merge_json_object_file(&source_calibre_dir.join(name), &dest_bindery_dir.join(name))? {
            files_migrated.push(name.to_owned());
        }
    }

    // 2. Tweaks (`tweaks.json`, or migrate legacy `tweaks.py` into `tweaks.json`).
    let src_tweaks_json = source_calibre_dir.join("tweaks.json");
    if src_tweaks_json.is_file() {
        if merge_json_object_file(&src_tweaks_json, &dest_bindery_dir.join("tweaks.json"))? {
            files_migrated.push("tweaks.json".into());
        }
    } else if source_calibre_dir.join("tweaks.py").is_file() {
        let parsed = read_tweaks_in(source_calibre_dir);
        if !parsed.is_empty() {
            let dst = dest_bindery_dir.join("tweaks.json");
            let _lock = migration_lock(dest_bindery_dir, &dst)?;
            let mut merged: serde_json::Map<String, serde_json::Value> = match fs::read(&dst) {
                Ok(b) if !b.iter().all(u8::is_ascii_whitespace) => {
                    serde_json::from_slice(&b).unwrap_or_default()
                }
                _ => serde_json::Map::new(),
            };
            merged.extend(parsed);
            let mut tmp = tempfile::NamedTempFile::new_in(dest_bindery_dir)?;
            serde_json::to_writer_pretty(tmp.as_file_mut(), &merged)?;
            tmp.as_file_mut().sync_all()?;
            tmp.persist(&dst)?;
            files_migrated.push("tweaks.json (from tweaks.py)".into());
        }
    }

    // 3. Active conversion preference files (supports modern `json:` and legacy Python literals).
    for name in [
        "look_and_feel.py",
        "search_and_replace.py",
        "pdf_output.py",
        "kepub_output.py",
    ] {
        let rel = format!("conversion/{name}");
        if merge_conversion_file(
            &source_calibre_dir.join("conversion").join(name),
            &dest_bindery_dir.join("conversion").join(name),
        )? {
            files_migrated.push(rel);
        }
    }

    // 4. Device driver configs (`device_drivers_*.py.json`).
    if let Ok(entries) = fs::read_dir(source_calibre_dir) {
        let mut names: Vec<String> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_str()?.to_owned();
                (e.file_type().ok()?.is_file()
                    && name.starts_with("device_drivers_")
                    && name.ends_with(".py.json"))
                .then_some(name)
            })
            .collect();
        names.sort();
        for name in names {
            if merge_json_object_file(
                &source_calibre_dir.join(&name),
                &dest_bindery_dir.join(&name),
            )? {
                files_migrated.push(name);
            }
        }
    }

    // 5. Metadata source configs (`metadata_sources/*.json`).
    let src_ms = source_calibre_dir.join("metadata_sources");
    if src_ms.is_dir()
        && let Ok(entries) = fs::read_dir(&src_ms)
    {
        let mut names: Vec<String> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_str()?.to_owned();
                (e.file_type().ok()?.is_file() && name.ends_with(".json")).then_some(name)
            })
            .collect();
        names.sort();
        for name in names {
            if merge_json_object_file(
                &src_ms.join(&name),
                &dest_bindery_dir.join("metadata_sources").join(&name),
            )? {
                files_migrated.push(format!("metadata_sources/{name}"));
            }
        }
    }

    // 6. Supported plugin settings, if present.
    for plugin_rel in [
        "plugins/ebook_metadata_repair.json",
        "plugins/xteink_wifi.json",
    ] {
        let src_plugin = source_calibre_dir.join(plugin_rel);
        if src_plugin.is_file()
            && merge_json_object_file(&src_plugin, &dest_bindery_dir.join(plugin_rel))?
        {
            files_migrated.push(plugin_rel.into());
        }
    }

    Ok(MigrationReport {
        files_migrated,
        libraries_found,
    })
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

    #[test]
    fn output_format_roundtrip_validates_and_preserves_other_global_keys() {
        let child = "BINDERY_OUTPUT_FMT_CHILD";
        if env::var_os(child).is_none() {
            let cfg = tempfile::tempdir().unwrap();
            let status = Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "preferences::tests::output_format_roundtrip_validates_and_preserves_other_global_keys",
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
        fs::write(
            dir.join("global.py.json"),
            r#"{"calibre_custom_flag": "keep_me"}"#,
        )
        .unwrap();

        assert_eq!(output_format(), DEFAULT_OUTPUT_FORMAT);
        assert!(set_output_format("oeb").is_err());
        assert!(set_output_format("lrf").is_err());
        assert!(set_output_format("tpz").is_err());

        set_output_format("pdf").unwrap();
        assert_eq!(output_format(), "PDF");
        set_output_format("kepub").unwrap();
        assert_eq!(output_format(), "KEPUB");
        let global = read_json("global.py.json");
        assert_eq!(global["output_format"], "KEPUB");
        assert_eq!(global["calibre_custom_flag"], "keep_me");
    }

    #[test]
    fn migrate_calibre_preferences_copies_all_configs_converts_legacy_tweaks_and_discovers_libraries()
     {
        let child = "BINDERY_MIGRATE_CALIBRE_CHILD";
        if env::var_os(child).is_none() {
            let root = tempfile::tempdir().unwrap();
            let dst = root.path().join("bindery-cfg");
            let status = Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "preferences::tests::migrate_calibre_preferences_copies_all_configs_converts_legacy_tweaks_and_discovers_libraries",
                    "--nocapture",
                ])
                .env(child, "1")
                .env("BINDERY_CONFIG_DIRECTORY", &dst)
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("calibre-cfg");
        let dst = config_dir().unwrap();
        let lib_a = work.path().join("Calibre Library");
        let lib_b = work.path().join("Archive Library");
        crate::create(&lib_a).unwrap();
        crate::create(&lib_b).unwrap();

        fs::create_dir_all(src.join("conversion")).unwrap();
        fs::create_dir_all(src.join("metadata_sources")).unwrap();
        fs::create_dir_all(src.join("plugins")).unwrap();

        let global_bytes = serde_json::to_vec_pretty(&serde_json::json!({
            "library_path": lib_a,
            "output_format": "azw3",
            "input_format_order": ["KEPUB", "EPUB", "MOBI"],
            "add_formats_to_existing": true,
            "unknown_calibre_setting": [1, 2, 3]
        }))
        .unwrap();
        fs::write(src.join("global.py.json"), &global_bytes).unwrap();
        fs::write(
            src.join("gui.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "automerge": "overwrite",
                "duplicates_question_replace_formats": false,
                "library_usage_stats": {
                    lib_a.to_string_lossy().to_string(): 12,
                    lib_b.to_string_lossy().to_string(): 5,
                    "/nonexistent/calibre/library": 99
                },
                "custom_gui_state": {"split": 0.4}
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            src.join("save_to_disk.py.json"),
            r#"{"save_template": "{author}/{title}", "formats": "epub"}"#,
        )
        .unwrap();
        fs::write(
            src.join("customize.py.json"),
            r#"{"disabled_plugins": ["Google Images"]}"#,
        )
        .unwrap();
        fs::write(src.join("tweaks.py"), "author_sort_copy_method = 'copy'\n").unwrap();
        // Legacy Python-dict format for conversion/look_and_feel.py
        fs::write(
            src.join("conversion/look_and_feel.py"),
            "{'smarten_punctuation': True, 'extra_css': 'p { margin: 0; }', 'legacy_keep': 7}\n",
        )
        .unwrap();
        fs::write(
            src.join("conversion/search_and_replace.py"),
            r#"json:{"sr1_search": "foo", "sr1_replace": "bar"}"#,
        )
        .unwrap();
        fs::write(
            src.join("conversion/kepub_output.py"),
            r#"json:{"kepub_prefer_justification":true}"#,
        )
        .unwrap();
        fs::write(
            src.join("conversion/pdf_output.py"),
            r#"json:{"paper_size": "a4", "pdf_page_margin_left": 0.0, "pdf_page_margin_right": 0.0, "pdf_page_margin_top": 0.0, "pdf_page_margin_bottom": 0.0, "pdf_default_font_size": 32.0}"#,
        )
        .unwrap();
        fs::write(
            src.join("device_drivers_KOBOTOUCH.py.json"),
            r#"{"upload_covers": true, "format_map": ["kepub", "epub"]}"#,
        )
        .unwrap();
        fs::write(
            src.join("metadata_sources/global.json"),
            r#"{"max_tags": 12, "append_comments": true}"#,
        )
        .unwrap();
        fs::write(
            src.join("metadata_sources/Amazon.com.json"),
            r#"{"domain": "co.uk"}"#,
        )
        .unwrap();
        fs::write(
            src.join("mtp_devices.json"),
            r#"{"format_map": ["epub", "pdf"]}"#,
        )
        .unwrap();
        fs::write(
            src.join("plugins/ebook_metadata_repair.json"),
            r#"{"google_key": "test-key"}"#,
        )
        .unwrap();
        fs::write(
            src.join("plugins/xteink_wifi.json"),
            r#"{"endpoint": "http://192.168.1.50"}"#,
        )
        .unwrap();

        let report = migrate_calibre_preferences(&src, &dst).unwrap();
        assert!(report.files_migrated.contains(&"global.py.json".into()));
        assert!(report.files_migrated.contains(&"gui.json".into()));
        assert!(
            report
                .files_migrated
                .contains(&"save_to_disk.py.json".into())
        );
        assert!(report.files_migrated.contains(&"customize.py.json".into()));
        assert!(
            report
                .files_migrated
                .iter()
                .any(|f| f.starts_with("tweaks.json"))
        );
        assert!(
            report
                .files_migrated
                .contains(&"conversion/look_and_feel.py".into())
        );
        assert!(
            report
                .files_migrated
                .contains(&"conversion/search_and_replace.py".into())
        );
        assert!(
            report
                .files_migrated
                .contains(&"conversion/pdf_output.py".into())
        );
        assert!(
            report
                .files_migrated
                .contains(&"device_drivers_KOBOTOUCH.py.json".into())
        );
        assert!(
            report
                .files_migrated
                .contains(&"metadata_sources/global.json".into())
        );
        assert!(
            report
                .files_migrated
                .contains(&"metadata_sources/Amazon.com.json".into())
        );
        assert!(report.files_migrated.contains(&"mtp_devices.json".into()));
        assert!(
            report
                .files_migrated
                .contains(&"plugins/ebook_metadata_repair.json".into())
        );
        assert!(
            report
                .files_migrated
                .contains(&"plugins/xteink_wifi.json".into())
        );
        assert_eq!(report.libraries_found, vec![lib_a, lib_b]);

        // Source Calibre files must remain byte-for-byte untouched.
        assert_eq!(fs::read(src.join("global.py.json")).unwrap(), global_bytes);

        // Migrated preferences load cleanly through Bindery APIs and keep unknown Calibre keys.
        assert_eq!(output_format(), "AZW3");
        assert_eq!(input_format_order(), vec!["KEPUB", "EPUB", "MOBI"]);
        assert_eq!(
            AddingBooks::load(),
            AddingBooks {
                add_formats_to_existing: true,
                automerge: "overwrite".into(),
                replace_duplicate_formats: false,
            }
        );
        assert_eq!(
            read_json("global.py.json")["unknown_calibre_setting"],
            serde_json::json!([1, 2, 3])
        );
        assert_eq!(read_json("gui.json")["custom_gui_state"]["split"], 0.4);
        assert_eq!(read_tweaks()["author_sort_copy_method"], "copy");
        assert!(crate::conversion_preferences::kepub_prefer_justification().unwrap());
        let conv = crate::conversion_preferences::Defaults::load()
            .unwrap()
            .convert_options()
            .unwrap();
        assert!(conv.smarten_punctuation);
        assert_eq!(conv.extra_css.as_deref(), Some("p { margin: 0; }"));
        assert_eq!(conv.search_replace.len(), 1);
        assert_eq!(conv.search_replace[0].0, "foo");
        assert_eq!(conv.search_replace[0].1, "bar");
        assert_eq!(conv.pdf_margin, Some(0.0));
        assert_eq!(conv.pdf_font_size, Some(32.0));
    }

    #[test]
    fn parse_tweaks_py_handles_raw_and_unicode_triple_quoted_strings() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("tweaks.py"),
            r#"
raw_single = r'''line1\n\d+
line2'''
raw_double = r"""C:\Users\Books\n
second"""
uni_single = u'''hello\nworld'''
uni_double = u"""tab\there
next"""
"#,
        )
        .unwrap();
        let tweaks = read_tweaks_in(dir.path());
        assert_eq!(tweaks["raw_single"], "line1\\n\\d+\nline2");
        assert_eq!(tweaks["raw_double"], "C:\\Users\\Books\\n\nsecond");
        assert_eq!(tweaks["uni_single"], "hello\nworld");
        assert_eq!(tweaks["uni_double"], "tab\there\nnext");
    }

    #[test]
    fn bindery_state_locks_and_fts_never_pollute_calibre_config_dir() {
        let child = "BINDERY_STATE_ISOLATION_CHILD";
        if env::var_os(child).is_none() {
            let work = tempfile::tempdir().unwrap();
            let fake_home = work.path().join("home");
            let cal_cfg = work.path().join("calibre-cfg");
            fs::create_dir_all(&fake_home).unwrap();
            fs::create_dir_all(&cal_cfg).unwrap();
            let status = Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "preferences::tests::bindery_state_locks_and_fts_never_pollute_calibre_config_dir",
                    "--nocapture",
                ])
                .env(child, "1")
                .env_remove("BINDERY_CONFIG_DIRECTORY")
                .env("CALIBRE_CONFIG_DIRECTORY", &cal_cfg)
                .env("HOME", &fake_home)
                .env("XDG_CONFIG_HOME", fake_home.join(".config"))
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let cal_dir = config_dir().unwrap();
        let state_dir = bindery_state_dir();
        assert_ne!(cal_dir, state_dir);

        // Writing config prefs + conversion prefs + FTS index must not drop lock/index files in cal_dir.
        set_output_format("EPUB").unwrap();
        crate::conversion_preferences::LookAndFeel::default()
            .save()
            .unwrap();
        let lib_dir = tempfile::tempdir().unwrap();
        crate::create(lib_dir.path()).unwrap();
        let src = tempfile::tempdir().unwrap();
        let txt = src.path().join("note.txt");
        fs::write(&txt, "Constellation Orion").unwrap();
        crate::add(
            lib_dir.path(),
            &txt,
            &crate::Import {
                title: "Sky".into(),
                authors: vec!["Stargazer".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let res = crate::full_text::search(lib_dir.path(), "Orion", false).unwrap();
        assert_eq!(res.hits.len(), 1);

        assert!(!cal_dir.join("rune-full-text").exists());
        assert!(!cal_dir.join(".bindery-global.lock").exists());
        assert!(!cal_dir.join(".bindery-gui-prefs.lock").exists());
        assert!(
            !cal_dir
                .join("conversion")
                .join(".bindery-look_and_feel.lock")
                .exists()
        );
        assert!(state_dir.join("rune-full-text").is_dir());
        assert!(state_dir.join("locks").is_dir());
    }

    #[test]
    fn canonicalize_for_lock_matches_before_and_after_directory_creation() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("nested/sub/global.py.json");
        let before = canonicalize_for_lock(&target);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, b"{}").unwrap();
        let after = canonicalize_for_lock(&target);
        assert_eq!(before, after);

        let bare = canonicalize_for_lock(Path::new("nonexistent-catalogue-lock.json"));
        assert_eq!(
            bare,
            Path::new(".")
                .canonicalize()
                .unwrap()
                .join("nonexistent-catalogue-lock.json")
        );

        let missing_dotdot = dir.path().join("missing/sub/../file.json");
        let missing_direct = dir.path().join("missing/file.json");
        assert_eq!(
            canonicalize_for_lock(&missing_dotdot),
            canonicalize_for_lock(&missing_direct)
        );

        let tmp_missing_dotdot = PathBuf::from("/tmp/bindery-missing-catalogue/sub/../file.json");
        let tmp_missing_direct = PathBuf::from("/tmp/bindery-missing-catalogue/file.json");
        assert_eq!(
            canonicalize_for_lock(&tmp_missing_dotdot),
            canonicalize_for_lock(&tmp_missing_direct)
        );

        // Tail `..` climbing above the missing directory into the canonicalized ancestor.
        let climb = dir.path().join("missing/../../sibling.json");
        let expected_climb = dir
            .path()
            .canonicalize()
            .unwrap()
            .parent()
            .unwrap()
            .join("sibling.json");
        assert_eq!(canonicalize_for_lock(&climb), expected_climb);
    }
}
