//! Shared preferences for all SmartDevice clients.
use crate::folder;
use std::io;
pub const FILE: &str = "device_drivers_SMART_DEVICE_APP.py.json";
pub const IGNORE_FREE_SPACE: usize = 17;

fn set_flag(index: usize, value: bool) -> io::Result<()> {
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
    if prefs["extra_customization"].is_null() {
        prefs["extra_customization"] = defaults.clone();
    }
    let opts = prefs["extra_customization"]
        .as_array_mut()
        .ok_or_else(|| io::Error::other("Invalid wireless preferences"))?;
    if opts.len() <= index {
        opts.extend_from_slice(&defaults.as_array().unwrap()[opts.len()..=index]);
    }
    opts[index] = value.into();
    folder::save_json(&config.join(FILE), &prefs)
}
pub fn set_autostart(value: bool) -> io::Result<()> {
    set_flag(0, value)
}
pub fn set_ignore_free_space(value: bool) -> io::Result<()> {
    set_flag(IGNORE_FREE_SPACE, value)
}
pub fn set_connection(password: &str, port: &str, bind: &str) -> io::Result<()> {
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
    if prefs["extra_customization"].is_null() {
        prefs["extra_customization"] = defaults.clone();
    }
    let opts = prefs["extra_customization"]
        .as_array_mut()
        .ok_or_else(|| io::Error::other("Invalid wireless preferences"))?;
    if opts.len() <= 11 {
        opts.extend_from_slice(&defaults.as_array().unwrap()[opts.len()..=11]);
    }
    let port_trimmed = port.trim();
    let use_fixed_port = !port_trimmed.is_empty() && port_trimmed != "0";
    opts[2] = password.into();
    opts[4] = use_fixed_port.into();
    opts[5] = if use_fixed_port { port_trimmed } else { "9090" }.into();
    opts[11] = bind.trim().into();
    folder::save_json(&config.join(FILE), &prefs)
}
