//! Calibre-compatible preferences for online metadata and cover download sources.
use crate::Providers;
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::Write,
    path::{Path, PathBuf},
};

pub const SOURCES: &[&str] = &[
    "Amazon.com",
    "Google",
    "Open Library",
    "Google Images",
    "Edelweiss",
    "Kindle hi-res covers",
];

pub const AMAZON_DOMAINS: &[&str] = &[
    "com", "uk", "de", "fr", "ca", "jp", "it", "es", "in", "au", "br", "nl", "cn", "mx", "se",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MetadataSourcePrefs {
    pub sources: BTreeMap<String, bool>,
    pub amazon_domain: String,
    pub use_mobi_asin: bool,
    pub max_tags: u32,
    pub swap_author_names: bool,
    pub append_comments: bool,
    pub keep_dups: bool,
}

impl MetadataSourcePrefs {
    pub fn load(providers: &Providers) -> Self {
        let customize = providers.prefs(Path::new("customize.py.json"));
        let enabled_set = read_string_set(customize.get("enabled_plugins"));
        let disabled_set = read_string_set(customize.get("disabled_plugins"));

        let mut sources = BTreeMap::new();
        for &name in SOURCES {
            let default_on = !matches!(name, "Google Images" | "Edelweiss");
            let active = enabled_set.contains(name) || (!disabled_set.contains(name) && default_on);
            sources.insert(name.to_owned(), active);
        }

        let amazon = providers.prefs(Path::new("metadata_sources/Amazon.com.json"));
        let amazon_domain = amazon["domain"]
            .as_str()
            .filter(|d| AMAZON_DOMAINS.contains(d))
            .unwrap_or("com")
            .to_owned();
        let use_mobi_asin = amazon["use_mobi_asin"] == true;

        let global = providers.prefs(Path::new("metadata_sources/global.json"));
        let max_tags = global["max_tags"]
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(20);

        Self {
            sources,
            amazon_domain,
            use_mobi_asin,
            max_tags,
            swap_author_names: global["swap_author_names"] == true,
            append_comments: global["append_comments"] == true,
            keep_dups: global["keep_dups"] == true,
        }
    }

    pub fn save(&self, providers: &Providers) -> Result<(), String> {
        if !AMAZON_DOMAINS.contains(&self.amazon_domain.as_str()) {
            return Err(format!("Unsupported Amazon region: {}", self.amazon_domain));
        }

        // 1. Update customize.py.json (Calibre plugin enable/disable sets)
        edit_json_object(&providers.config.join("customize.py.json"), |obj| {
            let mut enabled = read_string_set(obj.get("enabled_plugins"));
            let mut disabled = read_string_set(obj.get("disabled_plugins"));
            for &name in SOURCES {
                let on = self.sources.get(name).copied().unwrap_or(false);
                let default_on = !matches!(name, "Google Images" | "Edelweiss");
                if on {
                    disabled.remove(name);
                    if !default_on {
                        enabled.insert(name.to_owned());
                    } else {
                        enabled.remove(name);
                    }
                } else {
                    enabled.remove(name);
                    if default_on {
                        disabled.insert(name.to_owned());
                    } else {
                        disabled.remove(name);
                    }
                }
            }
            obj.insert("enabled_plugins".into(), write_calibre_set(&enabled));
            obj.insert("disabled_plugins".into(), write_calibre_set(&disabled));
        })?;

        // 2. Update metadata_sources/Amazon.com.json
        edit_json_object(
            &providers.config.join("metadata_sources/Amazon.com.json"),
            |obj| {
                obj.insert("domain".into(), Value::from(self.amazon_domain.clone()));
                obj.insert("use_mobi_asin".into(), Value::from(self.use_mobi_asin));
            },
        )?;

        // 3. Update metadata_sources/global.json
        edit_json_object(
            &providers.config.join("metadata_sources/global.json"),
            |obj| {
                obj.insert("max_tags".into(), Value::from(self.max_tags));
                obj.insert(
                    "swap_author_names".into(),
                    Value::from(self.swap_author_names),
                );
                obj.insert("append_comments".into(), Value::from(self.append_comments));
                obj.insert("keep_dups".into(), Value::from(self.keep_dups));
            },
        )?;

        Ok(())
    }
}

fn read_string_set(value: Option<&Value>) -> BTreeSet<String> {
    value
        .and_then(|v| v.as_array().or_else(|| v["__value__"].as_array()))
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn write_calibre_set(items: &BTreeSet<String>) -> Value {
    let list: Vec<Value> = items.iter().cloned().map(Value::from).collect();
    json!({
        "__class__": "set",
        "__value__": list
    })
}

fn bindery_state_dir() -> PathBuf {
    env::var_os("BINDERY_CONFIG_DIRECTORY")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| crate::http::platform_config_base().map(|p| p.join("bindery")))
        .unwrap_or_else(|| env::temp_dir().join("bindery-state"))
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

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Acquire an advisory lock for a config file inside Bindery's state `locks/` directory
/// (falling back to `<temp_dir>/bindery-locks`), keeping lock files out of `~/.config/calibre`.
pub(crate) fn acquire_config_lock(path: &Path) -> std::io::Result<fs::File> {
    let canonical = canonicalize_for_lock(path);
    let hash = fnv1a64(canonical.as_os_str().as_encoded_bytes());
    let filename = format!("prov-{hash:016x}.lock");
    let open_in = |dir: PathBuf| -> std::io::Result<fs::File> {
        fs::create_dir_all(&dir)?;
        let f = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join(&filename))?;
        f.lock()?;
        Ok(f)
    };
    match open_in(bindery_state_dir().join("locks")) {
        Ok(f) => Ok(f),
        Err(_) => open_in(env::temp_dir().join("bindery-locks")),
    }
}

pub(crate) fn edit_json_object(
    path: &Path,
    change: impl FnOnce(&mut Map<String, Value>),
) -> Result<(), String> {
    let dir = path
        .parent()
        .ok_or_else(|| "Missing configuration directory".to_owned())?;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let _lock = acquire_config_lock(path).map_err(|e| e.to_string())?;
    let mut obj: Map<String, Value> = match fs::read(path) {
        Ok(bytes) if std::str::from_utf8(&bytes).is_ok_and(|s| s.trim().is_empty()) => Map::new(),
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|e| format!("Invalid JSON in {}: {e}", path.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Map::new(),
        Err(e) => return Err(e.to_string()),
    };
    change(&mut obj);
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    serde_json::to_writer_pretty(tmp.as_file_mut(), &obj).map_err(|e| e.to_string())?;
    tmp.flush().map_err(|e| e.to_string())?;
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, atomic::AtomicBool};
    use std::time::Duration;

    struct DummyWire;
    impl crate::http::Wire for DummyWire {
        fn get(&self, _url: &url::Url) -> Result<crate::http::Reply, String> {
            Err("offline".into())
        }
        fn form(&self, _url: &url::Url, _body: &str) -> Result<crate::http::Reply, String> {
            Err("offline".into())
        }
    }

    #[test]
    fn metadata_source_prefs_roundtrip_calibre_json_schema() {
        let dir = tempfile::tempdir().unwrap();
        let providers = Providers {
            wire: Arc::new(DummyWire),
            cache: dir.path().join("cache"),
            config: dir.path().join("config"),
            now: Arc::new(std::time::SystemTime::now),
            sleep: Arc::new(|_: Duration| {}),
            db_ready: Arc::new(AtomicBool::new(false)),
        };
        let mut prefs = MetadataSourcePrefs::load(&providers);
        assert_eq!(prefs.amazon_domain, "com");
        assert_eq!(prefs.sources.get("Amazon.com"), Some(&true));
        assert_eq!(prefs.sources.get("Edelweiss"), Some(&false));

        prefs.sources.insert("Edelweiss".into(), true);
        prefs.sources.insert("Google".into(), false);
        prefs.amazon_domain = "uk".into();
        prefs.use_mobi_asin = true;
        prefs.max_tags = 12;
        prefs.swap_author_names = true;
        prefs.append_comments = true;
        prefs.keep_dups = true;
        prefs.save(&providers).unwrap();

        let reloaded = MetadataSourcePrefs::load(&providers);
        assert_eq!(reloaded, prefs);

        // Lock files must live in Bindery's state dir, never inside the config dir.
        for dir_to_check in [
            providers.config.clone(),
            providers.config.join("metadata_sources"),
        ] {
            for entry in fs::read_dir(&dir_to_check).unwrap() {
                let name = entry.unwrap().file_name().to_string_lossy().into_owned();
                assert!(
                    !name.ends_with(".lock"),
                    "unexpected lock file in config dir: {name}"
                );
            }
        }

        // Verify Calibre set encoding in customize.py.json
        let raw: Value =
            serde_json::from_slice(&fs::read(providers.config.join("customize.py.json")).unwrap())
                .unwrap();
        assert_eq!(raw["enabled_plugins"]["__class__"], "set");
        assert_eq!(raw["enabled_plugins"]["__value__"], json!(["Edelweiss"]));
        assert_eq!(raw["disabled_plugins"]["__class__"], "set");
        assert_eq!(raw["disabled_plugins"]["__value__"], json!(["Google"]));

        // Invalid existing JSON must fail rather than clobbering the file.
        let bad = providers.config.join("customize.py.json");
        fs::write(&bad, b"{corrupt").unwrap();
        assert!(prefs.save(&providers).is_err());
        assert_eq!(fs::read(&bad).unwrap(), b"{corrupt");
    }

    #[test]
    fn amazon_cn_domain_load_and_save() {
        let dir = tempfile::tempdir().unwrap();
        let providers = Providers {
            wire: Arc::new(DummyWire),
            cache: dir.path().join("cache"),
            config: dir.path().join("config"),
            now: Arc::new(std::time::SystemTime::now),
            sleep: Arc::new(|_: Duration| {}),
            db_ready: Arc::new(AtomicBool::new(false)),
        };

        let mut prefs = MetadataSourcePrefs::load(&providers);
        prefs.amazon_domain = "cn".into();
        prefs.save(&providers).unwrap();

        let reloaded = MetadataSourcePrefs::load(&providers);
        assert_eq!(reloaded.amazon_domain, "cn");
    }

    #[test]
    fn edit_json_object_treats_empty_and_whitespace_files_as_empty_object() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty.json");
        fs::write(&empty, b"").unwrap();
        edit_json_object(&empty, |obj| {
            obj.insert("domain".into(), Value::from("cn"));
        })
        .unwrap();
        let parsed: Value = serde_json::from_slice(&fs::read(&empty).unwrap()).unwrap();
        assert_eq!(parsed, json!({ "domain": "cn" }));

        let ws = dir.path().join("whitespace.json");
        fs::write(&ws, b" \n\t\r\n ").unwrap();
        edit_json_object(&ws, |obj| {
            obj.insert("max_tags".into(), Value::from(15));
        })
        .unwrap();
        let parsed: Value = serde_json::from_slice(&fs::read(&ws).unwrap()).unwrap();
        assert_eq!(parsed, json!({ "max_tags": 15 }));

        let corrupt = dir.path().join("corrupt.json");
        fs::write(&corrupt, b"   {not valid").unwrap();
        assert!(edit_json_object(&corrupt, |_| {}).is_err());
        assert_eq!(fs::read(&corrupt).unwrap(), b"   {not valid");
    }

    #[test]
    fn canonicalize_for_lock_resolves_longest_ancestor_and_bare_filenames() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("missing_a/missing_b/file.json");
        let before = canonicalize_for_lock(&nested);
        fs::create_dir_all(nested.parent().unwrap()).unwrap();
        fs::write(&nested, b"{}").unwrap();
        let after = canonicalize_for_lock(&nested);
        assert_eq!(before, after);

        let bare = canonicalize_for_lock(Path::new("nonexistent-bindery-lock-test.json"));
        assert_eq!(
            bare,
            Path::new(".")
                .canonicalize()
                .unwrap()
                .join("nonexistent-bindery-lock-test.json")
        );

        let missing_dotdot = dir.path().join("missing/sub/../file.json");
        let missing_direct = dir.path().join("missing/file.json");
        assert_eq!(
            canonicalize_for_lock(&missing_dotdot),
            canonicalize_for_lock(&missing_direct)
        );

        let tmp_missing_dotdot = PathBuf::from("/tmp/bindery-missing-providers/sub/../file.json");
        let tmp_missing_direct = PathBuf::from("/tmp/bindery-missing-providers/file.json");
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
