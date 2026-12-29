//! Common state paths and advisory lock names for catalogue and provider writers.
use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

use crate::config::platform_config_base;

/// Bindery's dedicated configuration directory (`<config_base>/bindery` unless overridden).
pub fn bindery_config_dir() -> Option<PathBuf> {
    if let Some(path) = env::var_os("BINDERY_CONFIG_DIRECTORY").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(path));
    }
    Some(platform_config_base()?.join("bindery"))
}

/// Bindery's dedicated state directory for Bindery-only artifacts (locks, FTS index, UI state).
/// Always resolves to `BINDERY_CONFIG_DIRECTORY`, `<config_base>/bindery`, or a
/// temp fallback — NEVER `<config_base>/calibre` or inside a library folder.
pub fn bindery_state_dir() -> PathBuf {
    bindery_config_dir().unwrap_or_else(|| env::temp_dir().join("bindery-state"))
}

/// Platform cache base directory (`~/Library/Caches`, `%LOCALAPPDATA%`, `$XDG_CACHE_HOME`/`~/.cache`).
pub fn platform_cache_dir() -> Option<PathBuf> {
    let non_empty = |k: &str| env::var_os(k).filter(|v| !v.is_empty());
    if cfg!(target_os = "macos") {
        non_empty("HOME").map(|h| PathBuf::from(h).join("Library/Caches"))
    } else if cfg!(target_os = "windows") {
        non_empty("LOCALAPPDATA")
            .or_else(|| non_empty("APPDATA"))
            .map(PathBuf::from)
    } else {
        non_empty("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| non_empty("HOME").map(|h| PathBuf::from(h).join(".cache")))
    }
}

pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Open (without locking) an advisory lock file inside Bindery's state `locks/`
/// directory (falling back to `<temp_dir>/bindery-locks`), keeping lock files out
/// of both Calibre library folders and `~/.config/calibre`.
fn open_state_lock(filename: &str) -> io::Result<fs::File> {
    let open_in = |dir: PathBuf| -> io::Result<fs::File> {
        fs::create_dir_all(&dir)?;
        fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join(filename))
    };
    open_in(bindery_state_dir().join("locks"))
        .or_else(|_| open_in(env::temp_dir().join("bindery-locks")))
}

/// Open and acquire an advisory lock file inside Bindery's state `locks/` directory
/// (falling back to `<temp_dir>/bindery-locks`), keeping lock files out of both
/// Calibre library folders and `~/.config/calibre`.
pub fn acquire_state_lock(filename: &str) -> io::Result<fs::File> {
    let f = open_state_lock(filename)?;
    f.lock()?;
    Ok(f)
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

pub fn canonicalize_for_lock(path: &Path) -> PathBuf {
    if path.as_os_str().is_empty() {
        return PathBuf::new();
    }
    // Resolve symlinks in the longest existing ancestor. Only the missing
    // suffix can safely be normalized without consulting the filesystem.
    for ancestor in path.ancestors() {
        let probe = if ancestor.as_os_str().is_empty() {
            Path::new(".")
        } else {
            ancestor
        };
        let Ok(base) = probe.canonicalize() else {
            continue;
        };
        if ancestor == path {
            return base;
        }
        let Ok(tail) = path.strip_prefix(ancestor) else {
            continue;
        };
        let resolved = normalize_lexical(&base.join(tail));
        return resolved.canonicalize().unwrap_or(resolved);
    }
    normalize_lexical(path)
}

fn path_lock_filename(prefix: &str, path: &Path) -> String {
    let canon = canonicalize_for_lock(path);
    let hash = fnv1a64(canon.as_os_str().as_encoded_bytes());
    format!("{prefix}-{hash:016x}.lock")
}

/// Open (without locking) an advisory lock file for `path` inside Bindery's state
/// `locks/` directory (falling back to `<temp_dir>/bindery-locks`), keyed by FNV-1a
/// hash of the canonicalized path.
pub fn open_path_lock(prefix: &str, path: &Path) -> io::Result<fs::File> {
    open_state_lock(&path_lock_filename(prefix, path))
}

/// Acquire an exclusive advisory lock for `path` inside Bindery's state `locks/`
/// directory (falling back to `<temp_dir>/bindery-locks`), keyed by FNV-1a hash of
/// the canonicalized path.
pub fn acquire_path_lock(prefix: &str, path: &Path) -> io::Result<fs::File> {
    acquire_state_lock(&path_lock_filename(prefix, path))
}

/// Return a non-empty parent directory for `path`, falling back to `"."`.
pub fn destination_parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}
