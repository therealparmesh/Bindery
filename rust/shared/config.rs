//! Active preferences for the catalogue, metadata providers and ebook readers.
use std::{env, ffi::OsString, path::PathBuf};

pub(crate) fn platform_config_base() -> Option<PathBuf> {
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

pub(crate) fn resolve_config_dir(
    bindery_env: Option<OsString>,
    calibre_env: Option<OsString>,
    default_base: Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(dir) = bindery_env
        .filter(|v| !v.is_empty())
        .or_else(|| calibre_env.filter(|v| !v.is_empty()))
    {
        return Some(dir.into());
    }
    let base = default_base?;
    let bindery = base.join("bindery");
    let calibre = base.join("calibre");
    if !calibre.is_dir() {
        return Some(bindery);
    }
    if !bindery.is_dir() {
        return Some(calibre);
    }
    // A lock, export or index alone doesn't mean preferences were migrated.
    // Keep the existing priority for empty or unreadable Bindery directories.
    let mut state_only = false;
    if let Ok(entries) = bindery.read_dir() {
        for entry in entries {
            let Ok(entry) = entry else {
                return Some(bindery);
            };
            if !matches!(
                entry.file_name().to_str(),
                Some("locks" | "exports" | "rune-full-text")
            ) {
                return Some(bindery);
            }
            state_only = true;
        }
    }
    Some(if state_only { calibre } else { bindery })
}

/// Explicit overrides take priority, then local preferences, then an existing Calibre profile.
pub fn config_dir() -> Option<PathBuf> {
    resolve_config_dir(
        env::var_os("BINDERY_CONFIG_DIRECTORY"),
        env::var_os("CALIBRE_CONFIG_DIRECTORY"),
        platform_config_base(),
    )
}
