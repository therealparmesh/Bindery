use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

pub use crate::config::config_dir;
use crate::config::platform_config_base;
pub(crate) use crate::state::fnv1a64;
pub use crate::state::{acquire_path_lock, bindery_config_dir, bindery_state_dir};
use crate::state::{acquire_state_lock, canonicalize_for_lock};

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

fn parse_py_string_prefix(prefix: &str) -> Option<bool> {
    match prefix.as_bytes() {
        [b'r' | b'R'] | [b'r' | b'R', b'u' | b'U'] | [b'u' | b'U', b'r' | b'R'] => Some(true),
        [b'u' | b'U'] => Some(false),
        _ => None,
    }
}

fn push_py_escaped_char(out: &mut String, c: char) {
    match c {
        '\\' => out.push_str("\\\\"),
        '"' => out.push_str("\\\""),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        _ => out.push(c),
    }
}

fn normalize_py_strings(src: &str) -> Option<String> {
    let mut out = String::with_capacity(src.len() + 8);
    let mut rest = src;

    while let Some(c) = rest.chars().next() {
        let (is_raw, after_prefix) = if c.is_ascii_alphabetic() || c == '_' {
            let ident_end = rest
                .find(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
                .unwrap_or(rest.len());
            let ident = &rest[..ident_end];
            let after = &rest[ident_end..];
            if after.starts_with(['\'', '"']) {
                (parse_py_string_prefix(ident)?, after)
            } else {
                out.push_str(ident);
                rest = after;
                continue;
            }
        } else if matches!(c, '\'' | '"') {
            (false, rest)
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
            continue;
        };

        let quote = char::from(after_prefix.as_bytes()[0]);
        let delim = if quote == '\'' { "'''" } else { "\"\"\"" };
        let (triple, mut body) = if let Some(after_triple) = after_prefix.strip_prefix(delim) {
            (true, after_triple)
        } else {
            (false, &after_prefix[1..])
        };

        out.push('"');
        let mut closed = false;
        while let Some(ch) = body.chars().next() {
            if triple {
                if let Some(after_close) = body.strip_prefix(delim) {
                    body = after_close;
                    closed = true;
                    break;
                }
            } else if ch == quote {
                body = &body[1..];
                closed = true;
                break;
            } else if matches!(ch, '\n' | '\r') {
                return None;
            }

            if ch == '\\' {
                body = &body[1..];
                let next = body.chars().next()?;
                body = &body[next.len_utf8()..];
                if is_raw {
                    push_py_escaped_char(&mut out, '\\');
                    push_py_escaped_char(&mut out, next);
                } else if next == '\n' {
                    // Line continuation in a non-raw Python string literal.
                } else if next == '\r' {
                    body = body.strip_prefix('\n').unwrap_or(body);
                } else {
                    out.push('\\');
                    out.push(next);
                }
            } else {
                body = &body[ch.len_utf8()..];
                push_py_escaped_char(&mut out, ch);
            }
        }
        if !closed {
            return None;
        }
        out.push('"');
        rest = body;
    }

    Some(out)
}

fn parse_py_literal_value(src: &str) -> Option<serde_json::Value> {
    let normalized = normalize_py_strings(src)?;
    let lit = normalized.parse::<py_literal::Value>().ok()?;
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
            .and_then(|v| {
                v.get("library_path")?
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
            })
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

const DEFAULT_INPUT_FORMAT_ORDER: &[&str] = &[
    "EPUB", "KEPUB", "AZW3", "MOBI", "KFX", "LIT", "PRC", "FB2", "DOCX", "ODT", "RTF", "HTMLZ",
    "HTML", "HTM", "XHTML", "ZIP", "TXTZ", "MD", "TXT", "PDF",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddingBooks {
    pub add_formats_to_existing: bool,
    pub automerge: String,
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

pub fn replace_duplicate_formats() -> bool {
    read_json("gui.json")[REPLACE_FORMATS]
        .as_bool()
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
    let mut prefs = read_json_map(&path)?.unwrap_or_default();
    change(&mut prefs)?;
    write_json_atomic(dir, &path, b"", &prefs)
}

fn settings_bytes(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) if bytes.iter().all(u8::is_ascii_whitespace) => Ok(None),
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn invalid_settings(path: &Path, error: impl std::fmt::Display) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("Could not parse settings in {} — {error}", path.display()),
    )
}

fn read_json_map(path: &Path) -> io::Result<Option<serde_json::Map<String, serde_json::Value>>> {
    settings_bytes(path)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(|e| invalid_settings(path, e)))
        .transpose()
}

pub(crate) fn write_json_atomic(
    dir: &Path,
    path: &Path,
    prefix: &[u8],
    value: &serde_json::Map<String, serde_json::Value>,
) -> io::Result<()> {
    use std::io::Write;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    if !prefix.is_empty() {
        tmp.write_all(prefix)?;
    }
    serde_json::to_writer_pretty(tmp.as_file_mut(), value)?;
    tmp.as_file_mut().flush()?;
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
    // Serialize imports with the same writers that save these files in the app.
    if parent.ends_with("metadata_sources")
        || matches!(filename, "customize.py.json" | "ebook_metadata_repair.json")
    {
        return acquire_path_lock("prov", dst);
    }
    if filename == "mtp_devices.json" || filename.starts_with("device_drivers_") {
        return acquire_path_lock("driver", parent);
    }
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

fn read_conversion_map(path: &Path) -> io::Result<serde_json::Map<String, serde_json::Value>> {
    let Some(bytes) = settings_bytes(path)? else {
        return Ok(Default::default());
    };
    crate::conversion_preferences::decode_recommendations(&bytes)
        .map_err(|e| invalid_settings(path, e))
}

fn merge_json_map(
    dst: &Path,
    incoming: serde_json::Map<String, serde_json::Value>,
) -> io::Result<()> {
    let parent = dst
        .parent()
        .ok_or_else(|| io::Error::other("Invalid destination config path"))?;
    fs::create_dir_all(parent)?;
    let _lock = migration_lock(parent, dst)?;
    let mut merged = read_json_map(dst)?.unwrap_or_default();
    // Preserve all Calibre keys (including unknown keys for backwards compatibility),
    // with imported Calibre preferences updating matching keys cleanly.
    merged.extend(incoming);
    write_json_atomic(parent, dst, b"", &merged)
}

fn merge_json_object_file(src: &Path, dst: &Path) -> io::Result<bool> {
    let Some(incoming) = read_json_map(src)? else {
        return Ok(false);
    };
    merge_json_map(dst, incoming)?;
    Ok(true)
}

fn merge_conversion_file(src: &Path, dst: &Path, convert_pdf_px: bool) -> io::Result<bool> {
    let mut incoming = read_conversion_map(src)?;
    if incoming.is_empty() {
        return Ok(false);
    }
    if convert_pdf_px
        && let Some(px) = incoming
            .get("pdf_default_font_size")
            .and_then(serde_json::Value::as_f64)
        && px > 0.0
    {
        // Calibre stores `pdf_default_font_size` in CSS px (default 20px = 15pt),
        // while Bindery renders PDF text in typographic points (1pt = 4/3 px).
        let pt = (px * 0.75 * 10.0).round() / 10.0;
        incoming.insert("pdf_default_font_size".into(), serde_json::json!(pt));
    }
    let parent = dst
        .parent()
        .ok_or_else(|| io::Error::other("Invalid destination conversion config path"))?;
    fs::create_dir_all(parent)?;
    let _lock = migration_lock(parent, dst)?;
    let mut merged = read_conversion_map(dst)?;
    merged.extend(incoming);
    write_json_atomic(parent, dst, b"json:", &merged)?;
    Ok(true)
}

fn settings_files(dir: &Path, prefix: &str, suffix: &str) -> io::Result<Vec<String>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry?;
        if let Ok(name) = entry.file_name().into_string()
            && name.starts_with(prefix)
            && name.ends_with(suffix)
            && entry.file_type()?.is_file()
        {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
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
            merge_json_map(&dest_bindery_dir.join("tweaks.json"), parsed)?;
            files_migrated.push("tweaks.json (from tweaks.py)".into());
        }
    }

    // 3. Active conversion preference files (supports modern `json:` and legacy Python literals).
    for name in ["look_and_feel.py", "search_and_replace.py", "pdf_output.py"] {
        let rel = format!("conversion/{name}");
        if merge_conversion_file(
            &source_calibre_dir.join("conversion").join(name),
            &dest_bindery_dir.join("conversion").join(name),
            name == "pdf_output.py",
        )? {
            files_migrated.push(rel);
        }
    }

    // 4. Device drivers and metadata sources.
    for (folder, prefix, suffix) in [
        ("", "device_drivers_", ".py.json"),
        ("metadata_sources", "", ".json"),
    ] {
        for name in settings_files(&source_calibre_dir.join(folder), prefix, suffix)? {
            let rel = if folder.is_empty() {
                name
            } else {
                format!("{folder}/{name}")
            };
            if merge_json_object_file(&source_calibre_dir.join(&rel), &dest_bindery_dir.join(&rel))?
            {
                files_migrated.push(rel);
            }
        }
    }

    // 5. Supported plugin settings and wireless content-server port file, if present.
    for plugin_rel in [
        "plugins/ebook_metadata_repair.json",
        "plugins/xteink_wifi.json",
    ] {
        let src_plugin = source_calibre_dir.join(plugin_rel);
        if merge_json_object_file(&src_plugin, &dest_bindery_dir.join(plugin_rel))? {
            files_migrated.push(plugin_rel.into());
        }
    }
    let src_server_cfg = source_calibre_dir.join("server-config.txt");
    let dst_server_cfg = dest_bindery_dir.join("server-config.txt");
    if src_server_cfg.is_file() && !dst_server_cfg.exists() {
        fs::copy(&src_server_cfg, &dst_server_cfg)?;
        files_migrated.push("server-config.txt".into());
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
        // Populated input_format_order in global.py.json is honored on read.
        fs::write(
            dir.join("global.py.json"),
            r#"{"unrelated_global": 42, "input_format_order": ["AZW3", "EPUB", "MOBI"]}"#,
        )
        .unwrap();
        assert_eq!(input_format_order(), vec!["AZW3", "EPUB", "MOBI"]);

        set_replace_duplicate_formats(false).unwrap();
        let prefs = AddingBooks {
            add_formats_to_existing: true,
            automerge: "overwrite".into(),
        };
        prefs.save().unwrap();
        assert_eq!(AddingBooks::load(), prefs);
        assert!(
            !replace_duplicate_formats(),
            "AddingBooks::save must not overwrite duplicates_question_replace_formats"
        );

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

        // Fallback to bindery.json when global.py.json has no library_path or an empty one.
        assert_eq!(last_library().as_deref(), Some(lib_a.path()));
        fs::write(
            dir.join("global.py.json"),
            r#"{"library_path": "", "keep_me": true}"#,
        )
        .unwrap();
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
    fn migration_preserves_malformed_local_preferences() {
        for (name, incoming) in [
            ("gui.json", r#"{"incoming":true}"#),
            ("conversion/look_and_feel.py", r#"json:{"incoming":true}"#),
        ] {
            let root = tempfile::tempdir().unwrap();
            let src = root.path().join("calibre");
            let dst = root.path().join("bindery");
            for dir in [&src, &dst] {
                fs::create_dir_all(dir.join(name).parent().unwrap()).unwrap();
            }
            fs::write(src.join(name), incoming).unwrap();
            let original = br#"{"local":true,"broken":"#;
            fs::write(dst.join(name), original).unwrap();

            let error = migrate_calibre_preferences(&src, &dst).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(fs::read(dst.join(name)).unwrap(), original);
        }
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
            }
        );
        assert!(!replace_duplicate_formats());
        assert_eq!(
            read_json("global.py.json")["unknown_calibre_setting"],
            serde_json::json!([1, 2, 3])
        );
        assert_eq!(read_json("gui.json")["custom_gui_state"]["split"], 0.4);
        assert_eq!(read_tweaks()["author_sort_copy_method"], "copy");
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
        // Calibre stores pdf_default_font_size in CSS px (32px -> 24pt).
        assert_eq!(conv.pdf_font_size, Some(24.0));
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

        // Concatenated string expressions with unescaped closing quotes must be rejected.
        assert!(parse_py_literal_value("r'a' + r'b'").is_none());
        assert!(parse_py_literal_value("r\"a\" + r\"b\"").is_none());
        assert!(parse_py_literal_value("'''a''' + '''b'''").is_none());
        assert!(parse_py_literal_value("\"\"\"a\"\"\" + \"\"\"b\"\"\"").is_none());
        assert_eq!(
            parse_py_literal_value(r"r'a\'b'"),
            Some(serde_json::Value::String(r"a\'b".into()))
        );
        assert_eq!(
            parse_py_literal_value("'''it's ok'''"),
            Some(serde_json::Value::String("it's ok".into()))
        );

        // Nested raw/unicode/triple-quoted strings in containers (stock Calibre tweaks.py).
        assert_eq!(
            parse_py_literal_value(
                r#"{"eng": (r'A\s+', R'The\s+', u'An\\s+'), "fra": [ru"L'\s*", UR'Le\s+', '''a
b''']}"#
            ),
            Some(serde_json::json!({
                "eng": ["A\\s+", "The\\s+", "An\\s+"],
                "fra": ["L'\\s*", "Le\\s+", "a\nb"],
            }))
        );
        // Invalid duplicate prefixes and trailing odd backslashes in raw strings must be rejected.
        for bad in [
            "rr'x'",
            "uu'x'",
            "RR\"x\"",
            "UU'x'",
            r"r'a\'",
            r"r'a\\\'",
            r"r'''a\'''",
            "r'unclosed",
        ] {
            assert!(parse_py_literal_value(bad).is_none(), "{bad}");
        }
        assert_eq!(
            parse_py_literal_value(r"r'a\\'"),
            Some(serde_json::Value::String(r"a\\".into()))
        );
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
        crate::conversion_preferences::Defaults::save_preferences(
            true,
            crate::conversion_preferences::PdfPageSize::Letter,
        )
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
