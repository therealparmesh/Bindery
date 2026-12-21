//! Active preferences for the catalogue, metadata providers and ebook readers.
use std::{
    env,
    ffi::{OsStr, OsString},
    path::PathBuf,
};

pub fn file_manager_metadata(name: &OsStr) -> bool {
    name.as_encoded_bytes().starts_with(b"._")
        || [".DS_Store", "Thumbs.db", "desktop.ini"]
            .iter()
            .any(|ignored| name.eq_ignore_ascii_case(ignored))
}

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
    // Empty directories, runtime state and file-manager metadata do not
    // establish a Bindery profile. Preserve local priority on read errors.
    let Ok(entries) = bindery.read_dir() else {
        return Some(bindery);
    };
    for entry in entries {
        let Ok(entry) = entry else {
            return Some(bindery);
        };
        let name = entry.file_name();
        let bytes = name.as_encoded_bytes();
        let ui_state_tmp = bytes.starts_with(b".ui_state.") && bytes.ends_with(b".tmp");
        if !file_manager_metadata(&name)
            && !ui_state_tmp
            && !["locks", "exports", "rune-full-text", "ui_state.json"]
                .iter()
                .any(|ignored| name.eq_ignore_ascii_case(ignored))
        {
            return Some(bindery);
        }
    }
    Some(calibre)
}

/// Explicit overrides take priority, then local preferences, then an existing Calibre profile.
pub fn config_dir() -> Option<PathBuf> {
    resolve_config_dir(
        env::var_os("BINDERY_CONFIG_DIRECTORY"),
        env::var_os("CALIBRE_CONFIG_DIRECTORY"),
        platform_config_base(),
    )
}
