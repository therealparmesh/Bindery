//! Calibre's mtp_devices.json tracks names by serial number, independent of
//! the volume names stored in driveinfo.calibre.
use super::Reader;
use crate::folder;
use serde_json::{Value, json};
use std::io;

const FILE: &str = "mtp_devices.json";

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
        folder::edit_config_json(FILE, |prefs| {
            let history = prefs.entry("history").or_insert_with(|| json!({}));
            if history.is_null() {
                *history = json!({});
            }
            let map = history
                .as_object_mut()
                .ok_or_else(|| io::Error::other("Invalid MTP connection history"))?;
            map.insert(
                serial.to_owned(),
                json!([name, chrono::Utc::now().to_rfc3339()]),
            );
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
                && prefs["blacklist"].as_array().is_some_and(|list| {
                    list.iter()
                        .any(|v| super::blacklist_entry_matches_serial(v, serial))
                })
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
    folder::edit_config_json(FILE, |prefs| {
        if ignored
            && !prefs
                .get("history")
                .and_then(|h| h.get(serial))
                .and_then(|r| r.get(0))
                .is_some_and(Value::is_string)
        {
            return Err(io::Error::other(
                "Reconnect the reader to save its name first",
            ));
        }
        let blacklist = prefs.entry("blacklist").or_insert_with(|| json!([]));
        if blacklist.is_null() {
            *blacklist = json!([]);
        }
        let list = blacklist
            .as_array_mut()
            .ok_or_else(|| io::Error::other("Invalid ignored reader list"))?;
        if ignored {
            if !list
                .iter()
                .any(|v| super::blacklist_entry_matches_serial(v, serial))
            {
                list.push(json!(serial));
            }
        } else {
            list.retain(|v| !super::blacklist_entry_matches_serial(v, serial));
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignored_readers_and_unignore_handle_all_calibre_blacklist_formats() {
        folder::run_in_isolated_config(
            "mtp::history::tests::ignored_readers_and_unignore_handle_all_calibre_blacklist_formats",
            "BINDERY_TEST_MTP_IGNORED_FORMATS",
            |cfg| {
                let prefs = json!({
                    "history": {
                        "PLAIN-1": ["Plain Reader", "2025-01-01T00:00:00Z"],
                        "PREF-2": ["Prefixed Reader", "2025-01-01T00:00:00Z"],
                        "TUPLE-3": ["Tuple Reader", "2025-01-01T00:00:00Z"],
                        "WPD-4": ["WPD Reader", "2025-01-01T00:00:00Z"],
                        "WPD": ["Substring Serial Reader", "2025-01-01T00:00:00Z"],
                        "04e8": ["VID Collision Reader", "2025-01-01T00:00:00Z"],
                        "6ac27878": ["GUID Collision Reader", "2025-01-01T00:00:00Z"],
                        "VENDOR-ONLY": ["Not Ignored By Serial", "2025-01-01T00:00:00Z"]
                    },
                    "blacklist": [
                        "PLAIN-1",
                        "device-PREF-2",
                        [0x1949, 0x9981, "TUPLE-3"],
                        "\\\\?\\usb#vid_04e8&pid_6860#WPD-4#{6ac27878}",
                        [0x2080, 0x0005],
                        "1234:abcd"
                    ]
                });
                std::fs::write(cfg.join(FILE), prefs.to_string()).unwrap();

                let mut list = ignored_readers().unwrap();
                list.sort();
                assert_eq!(
                    list,
                    vec![
                        ("PLAIN-1".into(), "Plain Reader".into()),
                        ("PREF-2".into(), "Prefixed Reader".into()),
                        ("TUPLE-3".into(), "Tuple Reader".into()),
                        ("WPD-4".into(), "WPD Reader".into()),
                    ]
                );

                // Un-ignoring a substring/VID/GUID serial must NOT remove the WPD-4 entry.
                for unrelated in ["WPD", "04e8", "6ac27878"] {
                    set_ignored(unrelated, false).unwrap();
                }
                assert!(ignored_readers().unwrap().iter().any(|(s, _)| s == "WPD-4"));

                // Un-ignoring each format removes its matching entry while preserving vendor rules.
                for serial in ["PLAIN-1", "PREF-2", "TUPLE-3", "WPD-4"] {
                    set_ignored(serial, false).unwrap();
                }
                assert!(ignored_readers().unwrap().is_empty());
                let after = folder::config_file(FILE).unwrap();
                assert_eq!(after["blacklist"], json!([[0x2080, 0x0005], "1234:abcd"]));
            },
        );
    }
}
