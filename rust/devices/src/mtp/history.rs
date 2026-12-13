//! Calibre's mtp_devices.json tracks names by serial number, independent of
//! the volume names stored in driveinfo.calibre.
use super::Reader;
use crate::folder;
use serde_json::{Value, json};
use std::io;

const FILE: &str = "mtp_devices.json";

fn edit(update: impl FnOnce(&mut Value) -> io::Result<()>) -> io::Result<()> {
    let dir = bindery_catalogue::preferences::config_dir()
        .ok_or_else(|| io::Error::other("No Bindery settings directory"))?;
    let _lock = folder::driver_config_lock(&dir)?;
    let mut prefs = folder::config_file(FILE)?;
    if prefs.is_null() {
        prefs = json!({});
    }
    if !prefs.is_object() {
        return Err(io::Error::other("Invalid MTP settings"));
    }
    update(&mut prefs)?;
    folder::save_json(&dir.join(FILE), &prefs)
}

pub(super) fn friendly_name(device: &mtp_rs::DeviceInfo) -> &str {
    device
        .friendly_name
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| (!device.model.is_empty()).then_some(device.model.as_str()))
        .unwrap_or("Unknown MTP device")
}

impl Reader {
    pub fn serial_number(&self) -> Option<&str> {
        let serial = self.device.device_info().serial_number.trim();
        (!serial.is_empty()).then_some(serial)
    }

    pub(super) fn record_connection(&self) -> io::Result<()> {
        let Some(serial) = self.serial_number() else {
            return Ok(());
        };
        let name = friendly_name(self.device.device_info());
        edit(|prefs| {
            if !prefs["history"].is_null() && !prefs["history"].is_object() {
                return Err(io::Error::other("Invalid MTP connection history"));
            }
            prefs["history"][serial] = json!([name, chrono::Utc::now().to_rfc3339()]);
            Ok(())
        })
    }
}

/// Only offer individual serial entries. A vendor rule can apply to many readers.
pub fn ignored_readers() -> io::Result<Vec<(String, String)>> {
    let prefs = folder::config_file(FILE)?;
    let mut result = Vec::new();
    if let Some(history) = prefs["history"].as_object() {
        for (serial, row) in history {
            if let Some(name) = row[0].as_str()
                && prefs["blacklist"]
                    .as_array()
                    .is_some_and(|list| list.iter().any(|v| v == serial))
            {
                result.push((serial.clone(), name.to_owned()));
            }
        }
    }
    Ok(result)
}

pub fn set_ignored(serial: &str, ignored: bool) -> io::Result<()> {
    if serial.trim().is_empty() {
        return Err(io::Error::other("The reader has no serial number"));
    }
    edit(|prefs| {
        if prefs["blacklist"].is_null() {
            prefs["blacklist"] = json!([]);
        }
        if ignored && !prefs["history"][serial][0].is_string() {
            return Err(io::Error::other(
                "Reconnect the reader to save its name first",
            ));
        }
        let list = prefs["blacklist"]
            .as_array_mut()
            .ok_or_else(|| io::Error::other("Invalid ignored reader list"))?;
        if ignored {
            if !list.iter().any(|v| v == serial) {
                list.push(json!(serial));
            }
        } else {
            list.retain(|v| v != serial);
        }
        Ok(())
    })
}
