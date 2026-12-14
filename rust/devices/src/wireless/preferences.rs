//! Shared preferences for all SmartDevice clients.
use crate::folder;
use std::io;
pub const FILE: &str = "device_drivers_SMART_DEVICE_APP.py.json";
pub const IGNORE_FREE_SPACE: usize = 17;

fn edit_extra_customization(
    min_index: usize,
    edit: impl FnOnce(&mut [serde_json::Value]),
) -> io::Result<()> {
    let config = bindery_catalogue::preferences::config_dir()
        .ok_or_else(|| io::Error::other("No Bindery settings directory"))?;
    let _lock = folder::driver_config_lock(&config)?;
    let mut prefs = folder::config_file(FILE)?;
    if prefs.is_null() {
        prefs = serde_json::json!({})
    }
    let defaults = serde_json::json!([
        false, "", "", "", false, "9090", false, "", "", "", false, "", true, "75", true, "", "",
        false
    ]);
    if !prefs.is_object() {
        return Err(io::Error::other("Invalid wireless preferences"));
    }
    if prefs["extra_customization"].is_null() {
        prefs["extra_customization"] = defaults.clone();
    }
    let opts = prefs["extra_customization"]
        .as_array_mut()
        .ok_or_else(|| io::Error::other("Invalid wireless preferences"))?;
    if opts.len() <= min_index {
        opts.extend_from_slice(&defaults.as_array().unwrap()[opts.len()..=min_index]);
    }
    edit(opts);
    folder::save_json(&config.join(FILE), &prefs)
}

pub fn set_autostart(value: bool) -> io::Result<()> {
    edit_extra_customization(0, |opts| opts[0] = value.into())
}
pub fn set_ignore_free_space(value: bool) -> io::Result<()> {
    edit_extra_customization(IGNORE_FREE_SPACE, |opts| {
        opts[IGNORE_FREE_SPACE] = value.into();
    })
}
pub fn set_connection(password: &str, port: &str, bind: &str) -> io::Result<()> {
    save_connection(password, port, bind, false)
}

/// Persist the password and bind address in the same write that enables startup.
pub fn save_connection(
    password: &str,
    port: &str,
    bind: &str,
    enable_startup: bool,
) -> io::Result<()> {
    edit_extra_customization(11, |opts| {
        if enable_startup {
            opts[0] = true.into();
        }
        let port_trimmed = port.trim();
        let use_fixed_port = !port_trimmed.is_empty() && port_trimmed != "0";
        opts[2] = password.into();
        opts[4] = use_fixed_port.into();
        opts[5] = if use_fixed_port { port_trimmed } else { "9090" }.into();
        opts[11] = bind.trim().into();
    })
}

// Calibre includes its configured content-server port even when the server is
// stopped. SmartDevice clients use the second port for book transfers.
pub(super) fn content_server_port() -> u16 {
    bindery_catalogue::preferences::config_dir()
        .and_then(|dir| std::fs::read_to_string(dir.join("server-config.txt")).ok())
        .and_then(|raw| {
            raw.lines().rev().find_map(|line| {
                let (key, value) = line.trim().split_once(' ')?;
                if key == "port" {
                    value.trim().parse().ok()
                } else {
                    None
                }
            })
        })
        .unwrap_or(8080)
}
