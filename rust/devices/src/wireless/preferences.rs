//! Shared startup preferences for every calibre wireless client.
use crate::folder;
use std::io;
pub const FILE: &str = "device_drivers_SMART_DEVICE_APP.py.json";
pub fn set_autostart(value: bool) -> io::Result<()> {
    let config =
        folder::config_dir().ok_or_else(|| io::Error::other("No calibre settings directory"))?;
    let mut prefs = folder::config_file(FILE)?;
    if prefs.is_null() {
        prefs = serde_json::json!({})
    }
    if prefs["extra_customization"].is_null() {
        prefs["extra_customization"] = serde_json::json!([
            false, "", "", "", false, "9090", false, "", "", "", false, "", true, "75", true, "",
            "", false
        ]);
    }
    let opts = prefs["extra_customization"]
        .as_array_mut()
        .ok_or_else(|| io::Error::other("Invalid wireless preferences"))?;
    if opts.is_empty() {
        opts.push(value.into())
    } else {
        opts[0] = value.into()
    }
    folder::save_json(&config.join(FILE), &prefs)
}
