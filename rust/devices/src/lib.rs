//! Native calibre device protocols and mounted folder transfers.
#![forbid(unsafe_code)]

pub mod annotations;
mod collections;
pub mod conversion;
mod covers;
mod device_cache;
mod device_db;
pub mod diag;
pub mod folder;
mod kindle;
pub use kindle::assets::stage_mounted;
pub mod kobo_catalogue;
pub mod kobo_covers;
mod kobo_db;
pub mod kobo_metadata;
pub mod kobo_send;
pub mod kobo_shelves;
mod model_removal;
mod mounts;
pub mod mtp;
pub mod presets;
mod reader_covers;
mod sony;
pub mod wireless;
pub mod xteink;
pub use folder::{TransferBook, folder_books, folder_books_for_library, send_to_folder};
pub use mounts::eject_mounted;

pub(crate) const CALIBRE_COMPAT_VERSION: &str = "9.21.0";

const fn parse_compat_version() -> [u32; 3] {
    let bytes = CALIBRE_COMPAT_VERSION.as_bytes();
    let mut parts = [0u32; 3];
    let mut part = 0;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'.' {
            part += 1;
        } else {
            assert!(b.is_ascii_digit(), "invalid CALIBRE_COMPAT_VERSION digit");
            parts[part] = parts[part] * 10 + (b - b'0') as u32;
        }
        i += 1;
    }
    assert!(part == 2, "CALIBRE_COMPAT_VERSION must have 3 components");
    parts
}

pub(crate) const CALIBRE_COMPAT_VERSION_TUPLE: [u32; 3] = parse_compat_version();

use nusb::MaybeFuture;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{io, sync::LazyLock};

/// Normalize Windows backslash separators in a device-relative `lpath` to `/`.
pub(crate) fn normalize_lpath(path: &str) -> String {
    if path.contains('\\') {
        path.replace('\\', "/")
    } else {
        path.to_owned()
    }
}

/// A filename, title or library-local numeric ID cannot authorize a replacement.
fn require_same_book(path: &str, incoming: Option<&str>, existing: Option<&str>) -> io::Result<()> {
    let incoming = incoming.unwrap_or_default().trim();
    let existing = existing.unwrap_or_default().trim();
    if !incoming.is_empty() && incoming.eq_ignore_ascii_case(existing) {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!(
            "Skipped {path}. The book UUIDs are missing or different. Choose a different filename or remove the existing book first."
        ),
    ))
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Driver {
    pub name: String,
    pub class: String,
    pub enabled: bool,
    pub transport: String,
    pub models: Vec<String>,
    pub platforms: Vec<String>,
    pub profile: Option<folder::Profile>,
    vendor: Value,
    product: Value,
    bcd: Value,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceBook {
    pub title: String,
    pub authors: Vec<String>,
    pub path: String,
    pub uuid: Option<String>,
    pub application_id: Option<i64>,
    pub kobo: Option<Box<kobo_catalogue::KoboBook>>,
    pub collections: Vec<String>,
}

impl DeviceBook {
    pub(crate) fn from_metadata(v: &Value) -> io::Result<Self> {
        let uuid = v["uuid"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        // Only trust a cached library-local integer `application_id` when the
        // record also carries a UUID that binds it to a specific library book.
        let application_id = uuid.as_ref().and_then(|_| v["application_id"].as_i64());
        Ok(Self {
            uuid,
            application_id,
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
            path: normalize_lpath(
                v["lpath"]
                    .as_str()
                    .ok_or_else(|| io::Error::other("Reader metadata omitted lpath"))?,
            ),
        })
    }
}

pub(crate) static EXTENSIONS: LazyLock<Vec<String>> = LazyLock::new(|| {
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
    /// Apply `device_drivers_USER_DEFINED.py.json` USB IDs to a `USER_DEFINED` driver.
    /// Only an unspecified revision matches all revisions.
    pub fn apply_user_defined(&mut self, settings: &Value) {
        let extras = &settings["extra_customization"];
        let parse = |index: usize| {
            extras[index].as_str().and_then(|s| {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    return None;
                }
                u16::from_str_radix(
                    trimmed
                        .strip_prefix("0x")
                        .or_else(|| trimmed.strip_prefix("0X"))
                        .unwrap_or(trimmed),
                    16,
                )
                .ok()
            })
        };
        if let (Some(vendor), Some(product)) = (parse(0), parse(1)) {
            let revision = parse(2);
            if revision.is_none()
                && !extras[2].is_null()
                && !extras[2].as_str().is_some_and(|s| s.trim().is_empty())
            {
                // A malformed revision must never turn into a wildcard.
                return;
            }
            self.vendor = vendor.into();
            self.product = product.into();
            self.bcd = revision.into();
        }
    }

    fn needs_usb_strings(&self) -> bool {
        let model = self.class.rsplit('.').next().unwrap_or_default();
        matches!(
            model,
            "ALEX"
                | "N516"
                | "KIBANO"
                | "THEBOOK"
                | "LIBREAIR"
                | "AZBOOKA"
                | "ODYSSEY"
                | "EBK52"
                | "ESLICK"
                | "SHINEBOOK"
                | "POCKETBOOK360"
                | "ELONEX"
        ) || (cfg!(unix) && matches!(model, "CYBOOK" | "ORIZON" | "MUSE"))
    }

    /// calibre's can_handle checks for readers that share numeric USB IDs.
    /// Run after candidate(), using the strings from the same USB device.
    pub fn matches_usb_strings(&self, manufacturer: &str, product: &str, serial: &str) -> bool {
        let model = self.class.rsplit('.').next().unwrap_or_default();
        let alex = manufacturer == "Linux 2.6.28 with pxa3xx_u2d" && product == "Seleucia Disk";
        let philips = manufacturer == "philips" && product == "Philips d";
        match model {
            "CYBOOK" if cfg!(unix) => {
                manufacturer == "Bookeen" && matches!(product, "Cybook Gen3" | "Cybook Opus")
            }
            "ORIZON" if cfg!(unix) => manufacturer == "Bookeen" && product == "Cybook Orizon",
            "MUSE" if cfg!(unix) => {
                manufacturer == "Bookeen"
                    && matches!(
                        product,
                        "Cybook" | "Lev" | "Nolimbook" | "Letto" | "Nolim" | "Saga" | "NolimbookXL"
                    )
            }
            "ALEX" => alex,
            "N516" | "KIBANO" | "THEBOOK" | "LIBREAIR" | "AZBOOKA" | "ODYSSEY" => !alex,
            "EBK52" => philips,
            "ESLICK" => !philips,
            "SHINEBOOK" => product == "ShineBook",
            "POCKETBOOK360" => serial == "1.00" && manufacturer.is_empty() && product.is_empty(),
            "ELONEX" => manufacturer == "Elonex" && product == "eBook",
            _ => true,
        }
    }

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
    pub slots: Vec<Option<folder::Storage>>,
}

/// Determine whether a USB device's interface descriptors identify an MTP
/// reader rather than a generic Still Image PTP camera.
pub fn is_mtp_usb_device(vendor: u16, interfaces: &[(u8, u8, u8, Option<&str>)]) -> bool {
    if vendor == 0x05ac {
        return false;
    }
    const KNOWN_MTP_VENDORS: &[u16] = &[
        0x04e8, // Samsung
        0x054c, // Sony
        0x18d1, // Google / Android
        0x1949, // Amazon Kindle
        0x1f85, // PocketBook
        0x2080, // Barnes & Noble NOOK
        0x2207, // Rockchip / Supernote / Onyx / Boyue
        0x2237, // Kobo
        0x291a, // reMarkable
        0x2d95, // Onyx BOOX
    ];
    interfaces.iter().any(|&(class, subclass, protocol, name)| {
        let has_mtp_name = name.is_some_and(|v| v.to_ascii_lowercase().contains("mtp"));
        if has_mtp_name {
            return true;
        }
        let is_mtp_class = matches!((class, subclass, protocol), (6, 1, 1) | (0xFF, 1, 1));
        is_mtp_class && KNOWN_MTP_VENDORS.contains(&vendor)
    })
}

/// Find readers on request, asking UDisks to mount unambiguous Linux reader storage.
pub fn connected_usb() -> io::Result<Vec<UsbReader>> {
    scan_usb(true)
}

// Ejection rechecks ownership without mounting any volumes.
fn scan_usb(_allow_mount: bool) -> io::Result<Vec<UsbReader>> {
    static LAST_SIGNATURE: LazyLock<std::sync::Mutex<Option<String>>> =
        LazyLock::new(|| std::sync::Mutex::new(None));
    let mut registry = drivers();
    if let Some(driver) = registry
        .iter_mut()
        .find(|d| d.class.ends_with(".USER_DEFINED"))
    {
        let settings = folder::config_file("device_drivers_USER_DEFINED.py.json")?;
        driver.apply_user_defined(&settings);
    }
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    let mounted = std::cell::OnceCell::new();
    let readers: Vec<UsbReader> = nusb::list_devices()
        .wait()
        .map_err(|err| {
            diag::record(
                "usb",
                "scan_err",
                format_args!("err={}", diag::quote(&err.to_string())),
            );
            io::Error::other(err)
        })?
        .filter(|d| d.class() != 9) // A USB hub does not own its downstream readers.
        .filter_map(|d| {
            let mut candidates = registry
                .iter()
                .filter(|driver| {
                    driver.candidate(d.vendor_id(), d.product_id(), d.device_version())
                })
                .cloned()
                .collect::<Vec<_>>();
            if candidates.iter().any(Driver::needs_usb_strings) {
                // On Windows, nusb only caches some string descriptors; fetch lazily
                // only for devices whose numeric VID/PID requires string disambiguation.
                let manufacturer = d
                    .get_manufacturer_string()
                    .wait()
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let product = d
                    .get_product_string()
                    .wait()
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let serial = d
                    .get_serial_number_string()
                    .wait()
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                candidates
                    .retain(|driver| driver.matches_usb_strings(&manufacturer, &product, &serial));
            }
            #[cfg(target_os = "linux")]
            candidates.retain(|driver| {
                !driver.class.ends_with(".PRST1")
                    || mounts::has_storage(d.sysfs_path(), std::path::Path::new("/sys/dev/block"))
                        .unwrap_or(true)
            });
            for driver in &mut candidates {
                if let Some(profile) = &mut driver.profile {
                    profile.configure_usb(d.vendor_id(), d.product_id(), d.device_version());
                }
            }
            let ifaces: Vec<_> = d
                .interfaces()
                .map(|i| (i.class(), i.subclass(), i.protocol(), i.interface_string()))
                .collect();
            let has_mass_storage = ifaces.iter().any(|i| i.0 == 8);
            let has_mtp_class = ifaces
                .iter()
                .any(|&(c, s, p, _)| matches!((c, s, p), (6, 1, 1) | (0xFF, 1, 1)));
            let mut mtp = is_mtp_usb_device(d.vendor_id(), &ifaces)
                || (d.vendor_id() != 0x05ac
                    && (has_mtp_class || !has_mass_storage)
                    && mtp::is_known_mtp_device(d.vendor_id(), d.product_id()));
            // On Windows, non-composite MTP devices outside KNOWN_MTP_VENDORS do not
            // cache interface strings; probe lazily only for PTP/vendor interfaces.
            if !mtp
                && candidates.is_empty()
                && d.vendor_id() != 0x05ac
                && !has_mass_storage
                && d.interfaces().any(|i| {
                    i.interface_string().is_none()
                        && matches!(
                            (i.class(), i.subclass(), i.protocol()),
                            (6, 1, 1) | (0xFF, _, _)
                        )
                })
            {
                let fetched: Vec<_> = d
                    .interfaces()
                    .map(|i| {
                        let name = if i.interface_string().is_none()
                            && matches!(
                                (i.class(), i.subclass(), i.protocol()),
                                (6, 1, 1) | (0xFF, _, _)
                            ) {
                            i.get_interface_string().wait().ok().flatten()
                        } else {
                            i.interface_string().map(str::to_owned)
                        };
                        (i.class(), i.subclass(), i.protocol(), name)
                    })
                    .collect();
                let fetched_refs: Vec<_> = fetched
                    .iter()
                    .map(|(c, s, p, n)| (*c, *s, *p, n.as_deref()))
                    .collect();
                mtp = is_mtp_usb_device(d.vendor_id(), &fetched_refs);
            }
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
                mounts: mounts::mounted(
                    d.sysfs_path(),
                    _allow_mount
                        && !mtp
                        && has_mass_storage
                        && matches!(candidates.as_slice(), [d] if d.enabled && d.profile.is_some()),
                ),
                #[cfg(target_os = "macos")]
                mounts: mounted
                    .get_or_init(|| bindery_mac_mounts::Mounts::scan().unwrap_or_default())
                    .for_device(d.registry_entry_id()),
                #[cfg(target_os = "windows")]
                mounts: mounted
                    .get_or_init(bindery_win_mounts::Mounts::scan)
                    .for_device(d.instance_id()),
                #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
                mounts: vec![],
                candidates,
                slots: Vec::new(),
            };
            if let [driver] = reader.candidates.as_mut_slice()
                && let Some(p) = driver.profile.as_mut()
            {
                reader.slots = mounts::slots::detect(
                    p,
                    &reader.mounts,
                    (d.vendor_id(), d.product_id(), d.device_version()),
                    #[cfg(target_os = "macos")]
                    mounted
                        .get()
                        .and_then(|m| m.second_disk_is_higher(d.registry_entry_id())),
                    #[cfg(not(target_os = "macos"))]
                    None,
                );
                if (matches!(p.config.as_str(), "PRS505" | "PRST1") || kindle::newer(&p.config))
                    && let Some(i) = reader
                        .slots
                        .iter()
                        .position(|slot| *slot == Some(folder::Storage::Main))
                {
                    p.main_storage = Some(reader.mounts[i].clone());
                    if p.config == "PRS505" {
                        p.card_storage =
                            [folder::Storage::CardA, folder::Storage::CardB].map(|slot| {
                                reader
                                    .slots
                                    .iter()
                                    .position(|s| *s == Some(slot))
                                    .map(|i| reader.mounts[i].clone())
                            });
                    }
                }
            }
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
                    p.gui_name = p.mounted_name(main.as_deref()).to_owned();
                    p.main_storage.clone_from(&main);
                }
            }
            Some(reader)
        })
        .collect();
    let summary = readers
        .iter()
        .map(|r| {
            let drivers = r
                .candidates
                .iter()
                .map(|c| {
                    c.profile
                        .as_ref()
                        .map_or(c.transport.as_str(), |p| &p.config)
                })
                .collect::<Vec<_>>()
                .join(",");
            let mounts = r
                .mounts
                .iter()
                .map(|m| m.display().to_string())
                .collect::<Vec<_>>()
                .join(",");
            format!("{}[drivers={drivers};mounts={mounts}]", r.label)
        })
        .collect::<Vec<_>>()
        .join(" | ");
    let mut last = LAST_SIGNATURE.lock().unwrap_or_else(|e| e.into_inner());
    if last.as_deref() != Some(summary.as_str()) {
        *last = Some(summary.clone());
        diag::record(
            "usb",
            "scan_changed",
            format_args!("count={} readers={}", readers.len(), diag::quote(&summary),),
        );
    }
    Ok(readers)
}

pub fn preferred_format<'a>(preferred: &'a [String], available: &[String]) -> Option<&'a str> {
    transfer_formats(preferred, available).map(|(_, sent)| sent)
}

// Return the library slot and the extension the reader accepts, in reader priority order.
fn transfer_formats<'a>(
    preferred: &'a [String],
    available: &[String],
) -> Option<(&'a str, &'a str)> {
    let has = |ext: &str| available.iter().any(|f| f.eq_ignore_ascii_case(ext));
    for want in preferred {
        if has(want) {
            return Some((want, want));
        }
        if let Some(canon) = bindery_formats::canonical_output_format(want)
            && has(canon)
        {
            return Some((canon, canon));
        }
        if want.eq_ignore_ascii_case("epub") && has("epub3") {
            return Some(("epub3", "epub"));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calibre_compat_version_matches_tuple() {
        assert_eq!(CALIBRE_COMPAT_VERSION, "9.21.0");
        assert_eq!(CALIBRE_COMPAT_VERSION_TUPLE, [9, 21, 0]);
    }
}
