//! Native calibre device protocols and mounted folder transfers.
#![forbid(unsafe_code)]

pub mod conversion;
mod covers;
mod device_db;
pub mod folder;
mod kindle;
pub mod kobo_catalogue;
pub mod kobo_covers;
pub mod kobo_send;
pub mod kobo_shelves;
mod model_removal;
#[cfg(any(target_os = "linux", all(test, unix)))]
mod mounts;
pub mod mtp;
mod reader_covers;
pub mod scanner;
mod sony;
pub mod wireless;
pub mod xteink;
pub use folder::{TransferBook, folder_books, send_to_folder};

use nusb::MaybeFuture;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{io, sync::LazyLock};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Driver {
    pub name: String,
    pub class: String,
    pub enabled: bool,
    pub transport: String,
    pub origin: String,
    pub models: Vec<String>,
    pub platforms: Vec<String>,
    pub profile: Option<folder::Profile>,
    vendor: Value,
    product: Value,
    bcd: Value,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct DeviceBook {
    pub title: String,
    pub authors: Vec<String>,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kobo: Option<Box<kobo_catalogue::KoboBook>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub collections: Vec<String>,
}

impl DeviceBook {
    pub(crate) fn from_metadata(v: &Value) -> io::Result<Self> {
        Ok(Self {
            kobo: None,
            collections: serde_json::from_value(v["device_collections"].clone())
                .unwrap_or_default(),
            title: v["title"].as_str().unwrap_or("Unknown").into(),
            authors: v["authors"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect(),
            path: v["lpath"]
                .as_str()
                .ok_or_else(|| io::Error::other("Reader metadata omitted lpath"))?
                .into(),
        })
    }
}

pub static EXTENSIONS: LazyLock<Vec<String>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../data/extensions.json")).expect("calibre format inventory")
});
pub static DRIVERS: LazyLock<Vec<Driver>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../data/drivers.json")).expect("calibre driver inventory")
});

pub fn drivers() -> Vec<Driver> {
    let os = if cfg!(target_os = "macos") {
        "osx"
    } else {
        std::env::consts::OS
    };
    DRIVERS
        .iter()
        .filter(|d| d.platforms.iter().any(|p| p == os))
        .cloned()
        .collect()
}

fn contains(value: &Value, number: u16) -> bool {
    value.as_u64() == Some(number.into())
        || value
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v.as_u64() == Some(number.into())))
}

impl Driver {
    /// A descriptor match is a candidate. Model probes and device-specific hooks
    /// still determine the actual physical driver in calibre.
    pub fn candidate(&self, vendor: u16, product: u16, revision: u16) -> bool {
        if let Some(vendors) = self.vendor.as_object() {
            let Some(revisions) = vendors
                .get(&vendor.to_string())
                .and_then(|v| v.get(product.to_string()))
            else {
                return false;
            };
            return revisions.is_null()
                || revisions.as_array().is_some_and(Vec::is_empty)
                || contains(revisions, revision);
        }
        contains(&self.vendor, vendor)
            && contains(&self.product, product)
            && (self.bcd.is_null()
                || self.bcd.as_array().is_some_and(Vec::is_empty)
                || contains(&self.bcd, revision))
    }
}

#[derive(Clone)]
pub struct UsbReader {
    pub label: String,
    pub candidates: Vec<Driver>,
    pub mounts: Vec<std::path::PathBuf>,
}

pub fn connected_usb() -> io::Result<Vec<UsbReader>> {
    let mut registry = drivers();
    if let Some(driver) = registry
        .iter_mut()
        .find(|d| d.class.ends_with(".USER_DEFINED"))
    {
        let settings = folder::config_file("device_drivers_USER_DEFINED.py.json")?;
        let extras = &settings["extra_customization"];
        let parse = |index: usize| {
            extras[index].as_str().and_then(|s| {
                u16::from_str_radix(
                    s.trim().trim_start_matches("0x").trim_start_matches("0X"),
                    16,
                )
                .ok()
            })
        };
        if let (Some(vendor), Some(product), Some(bcd)) = (parse(0), parse(1), parse(2)) {
            driver.vendor = vendor.into();
            driver.product = product.into();
            driver.bcd = bcd.into();
        }
    }
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    let mounted = std::cell::OnceCell::new();
    Ok(nusb::list_devices()
        .wait()
        .map_err(io::Error::other)?
        .filter_map(|d| {
            let mut candidates = registry
                .iter()
                .filter(|driver| {
                    driver.candidate(d.vendor_id(), d.product_id(), d.device_version())
                })
                .cloned()
                .collect::<Vec<_>>();
            for driver in &mut candidates {
                if let Some(profile) = &mut driver.profile {
                    profile.apply_usb_revision(d.product_id(), d.device_version());
                }
            }
            let mtp = d.interfaces().any(|i| {
                (i.class(), i.subclass(), i.protocol()) == (6, 1, 1)
                    || i.interface_string()
                        .is_some_and(|v| v.eq_ignore_ascii_case("MTP"))
            });
            if candidates.is_empty() && !mtp {
                return None;
            }
            let mut reader = UsbReader {
                label: format!(
                    "{} ({:04x}:{:04x})",
                    d.product_string().unwrap_or("USB device"),
                    d.vendor_id(),
                    d.product_id()
                ),
                #[cfg(target_os = "linux")]
                mounts: mounts::mounted(d.sysfs_path()),
                #[cfg(target_os = "macos")]
                mounts: mounted
                    .get_or_init(|| calibre_mac_mounts::Mounts::scan().unwrap_or_default())
                    .for_device(d.registry_entry_id()),
                #[cfg(target_os = "windows")]
                mounts: mounted
                    .get_or_init(calibre_win_mounts::Mounts::scan)
                    .for_device(d.instance_id()),
                #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
                mounts: vec![],
                candidates,
            };
            if reader
                .candidates
                .iter()
                .any(|d| d.profile.as_ref().is_some_and(folder::Profile::kobo))
            {
                let main = kobo_covers::main_volume(&reader.mounts);
                for p in reader
                    .candidates
                    .iter_mut()
                    .filter_map(|d| d.profile.as_mut())
                    .filter(|p| p.kobo())
                {
                    p.main_storage.clone_from(&main);
                }
            }
            Some(reader)
        })
        .collect())
}

pub fn preferred_format<'a>(preferred: &'a [String], available: &[String]) -> Option<&'a str> {
    preferred
        .iter()
        .find(|fmt| {
            available
                .iter()
                .any(|other| other.eq_ignore_ascii_case(fmt))
        })
        .map(String::as_str)
}
