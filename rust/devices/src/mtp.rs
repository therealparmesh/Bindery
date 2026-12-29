//! MTP storage and object handles stay tied to a selected device session.
use crate::{EXTENSIONS, TransferBook, folder};
pub(crate) const DEFAULT_PATHS: &[&str] = &[
    "Calibre_Companion",
    "Books",
    "eBooks/import",
    "eBooks",
    "wordplayer/calibretransfer",
    "sdcard/ebooks",
    "Android/data/com.amazon.kindle/files",
    "kindle",
    "NOOK",
    "Documents",
];
mod catalogue;
mod history;
pub use history::{ignored_readers, set_ignored};
mod kindle;
pub use kindle::upload_parts;
mod metadata;
pub use catalogue::CatalogueBook;
use futures_lite::future::block_on;
use mtp_rs::{MtpDevice, ObjectHandle, StorageId};
use std::{io, path::Path};
use tempfile::NamedTempFile;

pub(super) fn is_ebook_filename(filename: &str) -> bool {
    if filename.starts_with("._") {
        return false;
    }
    Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| {
            !["mbp", "tan", "rar", "zip", "xml"]
                .iter()
                .any(|skip| e.eq_ignore_ascii_case(skip))
                && EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x))
        })
}

// An unreadable handle can be the destination itself. Never infer absence
// from a partial listing when writing files or rebuilding the catalogue.
async fn complete_listing(
    storage: &mtp_rs::Storage,
    parent: Option<ObjectHandle>,
) -> io::Result<Vec<mtp_rs::ObjectInfo>> {
    let listing = storage
        .collect_objects(parent)
        .await
        .map_err(io::Error::other)?;
    if !listing.skipped.is_empty() {
        return Err(io::Error::other(
            "The reader could not list every file in this folder. Reconnect it before making changes.",
        ));
    }
    Ok(listing.objects)
}

// Standalone object handles are device-wide. WPD omits storage IDs in
// standalone lookups, so confirm the topmost handle in the selected volume.
async fn object_path(
    storage: &mtp_rs::Storage,
    mut info: mtp_rs::ObjectInfo,
) -> io::Result<Vec<String>> {
    let mut path = Vec::new();
    let mut seen = std::collections::HashSet::new();
    loop {
        if !seen.insert(info.handle) {
            return Err(io::Error::other("Cycle in MTP folder parents"));
        }
        if info.storage_id != StorageId::default() && info.storage_id != storage.id() {
            return Err(io::Error::other(
                "The MTP selection belongs to another volume",
            ));
        }
        path.push(info.filename);
        if info.parent == ObjectHandle::ROOT {
            if info.storage_id == StorageId::default()
                && !complete_listing(storage, None)
                    .await?
                    .iter()
                    .any(|o| o.handle == info.handle)
            {
                return Err(io::Error::other(
                    "The MTP selection is no longer on this volume",
                ));
            }
            path.reverse();
            return Ok(path);
        }
        info = storage
            .get_object_info(info.parent)
            .await
            .map_err(io::Error::other)?;
        if !info.is_folder() {
            return Err(io::Error::other(
                "Reader folder changed. Refresh the listing.",
            ));
        }
    }
}

// Never choose a parent, book or cache by enumeration order.
async fn named_object(
    storage: &mtp_rs::Storage,
    parent: Option<ObjectHandle>,
    name: &str,
) -> io::Result<Option<mtp_rs::ObjectInfo>> {
    unique_object(complete_listing(storage, parent).await?, name)
}

fn unique_object(
    objects: Vec<mtp_rs::ObjectInfo>,
    name: &str,
) -> io::Result<Option<mtp_rs::ObjectInfo>> {
    let mut matches = objects
        .into_iter()
        .filter(|e| e.filename.eq_ignore_ascii_case(name));
    let found = matches.next();
    if matches.next().is_some() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("Skipped {name}. Multiple objects have this name on the reader."),
        ));
    }
    Ok(found)
}

#[derive(Clone)]
pub struct ReaderInfo {
    pub location: u64,
    pub label: String,
}

fn is_wpd_pnp_id(s: &str) -> bool {
    s.starts_with(r"\\?\") || s.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("usb#"))
}

fn wpd_pnp_matches_serial(s: &str, serial: &str) -> bool {
    is_wpd_pnp_id(s)
        && s.split('#')
            .skip(2)
            .take_while(|seg| !seg.starts_with('{'))
            .any(|seg| seg.eq_ignore_ascii_case(serial))
}

/// Return true when a `mtp_devices.json` blacklist entry identifies `serial`
/// (exact serial string, `"device-<serial>"`, `[vid, pid, serial]`, or a WPD PNP ID).
pub(super) fn blacklist_entry_matches_serial(entry: &serde_json::Value, serial: &str) -> bool {
    let serial = serial.trim();
    if serial.is_empty() {
        return false;
    }
    match entry {
        serde_json::Value::Array(arr) if arr.len() >= 3 => {
            arr[2].as_str().map(str::trim).is_some_and(|s| s == serial)
        }
        serde_json::Value::String(raw) => {
            let s = raw.trim();
            s == serial
                || s.strip_prefix("device-") == Some(serial)
                || wpd_pnp_matches_serial(s, serial)
        }
        _ => false,
    }
}

/// Return true when an MTP device matches an entry in `mtp_devices.json`'s `blacklist`.
/// Supports Calibre's `[vid, pid, serial]` / `[vid, pid]` tuples as well as string
/// serial numbers, `"device-<serial>"`, `"vid:pid"`, and Windows WPD PNP IDs.
fn is_blacklisted(
    prefs: &serde_json::Value,
    vendor_id: u16,
    product_id: u16,
    serial_number: Option<&str>,
) -> bool {
    let Some(list) = prefs["blacklist"].as_array() else {
        return false;
    };
    let serial = serial_number.map(str::trim).filter(|s| !s.is_empty());
    let vid_pid = format!("{vendor_id:04x}:{product_id:04x}");
    let wpd_vid = format!("vid_{vendor_id:04x}");
    let wpd_pid = format!("pid_{product_id:04x}");
    list.iter().any(|entry| match entry {
        serde_json::Value::Array(arr) if arr.len() >= 2 => {
            if arr[0].as_u64() != Some(u64::from(vendor_id))
                || arr[1].as_u64() != Some(u64::from(product_id))
            {
                return false;
            }
            match arr
                .get(2)
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
            {
                Some(s) if !s.is_empty() => serial == Some(s),
                _ => true,
            }
        }
        serde_json::Value::String(raw) => {
            let s = raw.trim();
            if s.is_empty() {
                return false;
            }
            if let Some(ser) = serial
                && (s == ser || s.strip_prefix("device-") == Some(ser))
            {
                return true;
            }
            if s.eq_ignore_ascii_case(&vid_pid) {
                return true;
            }
            if is_wpd_pnp_id(s) {
                let lower = s.to_ascii_lowercase();
                if lower.contains(&wpd_vid) && lower.contains(&wpd_pid) {
                    return serial.is_none_or(|ser| wpd_pnp_matches_serial(s, ser));
                }
            }
            false
        }
        _ => false,
    })
}

// Calibre's Unix libmtp.known_devices() also covers non-standard USB descriptors.
// Keep only these bits from upstream/device-flags.h. The separate ALL flag
// applies to whole-device queries, which our USB backend never issues.
const BROKEN_MTPGETOBJPROPLIST: u32 = 0x0000_0004;
const NO_ZERO_READS: u32 = 0x0000_0008;
const LONG_TIMEOUT: u32 = 0x0800_0000;
struct DeviceTable {
    ids: Vec<(u16, u16)>,
    flags: Vec<u32>,
}
static KNOWN: std::sync::LazyLock<DeviceTable> = std::sync::LazyLock::new(|| {
    let rows: Vec<(u16, u16, u32)> = serde_json::from_str(include_str!("../data/mtp_ids.json"))
        .expect("invalid MTP device table");
    let (ids, flags) = rows.into_iter().map(|(v, p, f)| ((v, p), f)).unzip();
    DeviceTable { ids, flags }
});

fn device_flags(vendor: u16, product: u16) -> u32 {
    KNOWN
        .ids
        .binary_search(&(vendor, product))
        .map_or(0, |i| KNOWN.flags[i])
}

pub(crate) fn is_known_mtp_device(vendor: u16, product: u16) -> bool {
    KNOWN.ids.binary_search(&(vendor, product)).is_ok()
}

fn devices() -> io::Result<impl Iterator<Item = mtp_rs::MtpDeviceInfo>> {
    Ok(MtpDevice::list_devices_with_known(&KNOWN.ids)
        .map_err(io::Error::other)?
        .into_iter()
        .filter(|d| d.vendor_id != 0x05ac))
}

pub fn readers() -> io::Result<Vec<ReaderInfo>> {
    let prefs = folder::config_file("mtp_devices.json")?;
    Ok(devices()?
        .filter(|d| {
            !is_blacklisted(
                &prefs,
                d.vendor_id,
                d.product_id,
                d.serial_number.as_deref(),
            )
        })
        .map(|d| ReaderInfo {
            location: d.location_id,
            label: format!(
                "{} ({:04x}:{:04x})",
                d.product.as_deref().unwrap_or("MTP reader"),
                d.vendor_id,
                d.product_id
            ),
        })
        .collect())
}

#[derive(Clone)]
pub struct Reader {
    device: MtpDevice,
    vendor: u16,
    product: u16,
    catalogue: catalogue::Catalogues,
    pub cover_warning: Option<String>,
}
#[derive(Clone)]
pub struct Volume {
    pub id: u64,
    pub label: String,
    pub writable: bool,
}
#[derive(Clone)]
pub struct Entry {
    pub id: u64,
    pub name: String,
    pub folder: bool,
    pub size: u64,
}
impl Reader {
    pub fn open(location: u64) -> io::Result<Self> {
        let prefs = folder::config_file("mtp_devices.json")?;
        let descriptor = devices()?
            .find(|d| d.location_id == location)
            .ok_or_else(|| io::Error::other("MTP reader disconnected"))?;
        if is_blacklisted(
            &prefs,
            descriptor.vendor_id,
            descriptor.product_id,
            descriptor.serial_number.as_deref(),
        ) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "MTP reader is blacklisted in mtp_devices.json",
            ));
        }
        let flags = device_flags(descriptor.vendor_id, descriptor.product_id);
        let mut last_err = None;
        let mut opened = None;
        for attempt in 0..3u64 {
            let mut builder = MtpDevice::builder()
                .known_devices(&KNOWN.ids)
                .padded_reads(flags & NO_ZERO_READS != 0)
                .use_object_prop_list(flags & BROKEN_MTPGETOBJPROPLIST == 0);
            if flags & LONG_TIMEOUT != 0 {
                builder = builder.timeout(std::time::Duration::from_secs(60));
            }
            match block_on(builder.open_by_location(location)) {
                Ok(dev) => {
                    opened = Some(dev);
                    break;
                }
                Err(e) => {
                    crate::diag::record(
                        "mtp",
                        "open_retry",
                        format_args!(
                            "vid={:04x} pid={:04x} attempt={} err={}",
                            descriptor.vendor_id,
                            descriptor.product_id,
                            attempt + 1,
                            crate::diag::quote(&e.to_string()),
                        ),
                    );
                    last_err = Some(e);
                    if attempt < 2 {
                        std::thread::sleep(std::time::Duration::from_millis(150 * (attempt + 1)));
                    }
                }
            }
        }
        let opened = opened.ok_or_else(|| io::Error::other(last_err.expect("MTP open error")))?;
        if is_blacklisted(
            &prefs,
            descriptor.vendor_id,
            descriptor.product_id,
            Some(opened.device_info().serial_number.as_str()),
        ) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "MTP reader is blacklisted in mtp_devices.json",
            ));
        }
        let mut device = Self {
            device: opened,
            vendor: descriptor.vendor_id,
            product: descriptor.product_id,
            catalogue: Default::default(),
            cover_warning: None,
        };
        let mut warnings = Vec::new();
        if let Err(e) = device.record_connection() {
            warnings.push(format!("Could not save MTP connection history. {e}"));
        }
        if let Err(e) = device.restore_covers() {
            warnings.push(format!(
                "Some cached Kindle covers could not be restored. {e}"
            ));
        }
        device.cover_warning = (!warnings.is_empty()).then(|| warnings.join(" "));
        crate::diag::record(
            "mtp",
            "open_ok",
            format_args!(
                "vid={:04x} pid={:04x} model={} warnings={}",
                device.vendor,
                device.product,
                crate::diag::quote(&device.device.device_info().model),
                warnings.len(),
            ),
        );
        Ok(device)
    }
    pub fn is_kindle(&self) -> bool {
        self.vendor == 0x1949
    }
    fn settings(&self) -> io::Result<serde_json::Value> {
        let prefs = folder::config_file("mtp_devices.json")?;
        let mut settings =
            prefs[format!("device-{}", self.device.device_info().serial_number)].clone();
        if !settings.is_null() && !settings.is_object() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Expected per-reader MTP settings to be an object",
            ));
        }
        let generic_formats = &["epub", "azw3", "mobi", "pdf"][..];

        let (formats, paths): (Option<&[&str]>, Option<&[&str]>) = match (self.vendor, self.product)
        {
            (0x1949, _) => (
                Some(&["azw3", "mobi", "azw", "azw1", "azw4", "kfx", "pdf"]),
                Some(&["documents", "kindle", "books"]),
            ),
            (0x2080, _) => (
                Some(&["epub", "pdf"]),
                Some(&[
                    "NOOK/My Books",
                    "NOOK/My Files",
                    "NOOK",
                    "Calibre_Companion",
                    "Books",
                    "eBooks/import",
                    "eBooks",
                    "sdcard/ebooks",
                ]),
            ),
            (0x2207, 0x0031 | 0x0011 | 0x0007 | 0x0017) => (None, Some(&["Document", "Documents"])),
            _ => (None, None),
        };
        for (key, model, fallback) in [
            ("format_map", formats, generic_formats),
            ("send_to", paths, DEFAULT_PATHS),
        ] {
            if settings[key].is_null() {
                settings[key] = model
                    .map(|s| serde_json::json!(s))
                    .or_else(|| prefs.get(key).filter(|v| !v.is_null()).cloned())
                    .unwrap_or_else(|| serde_json::json!(fallback));
            }
        }
        for key in ["rules", "send_template", "ignored_folders"] {
            if settings[key].is_null() {
                settings[key] = prefs[key].clone();
            }
        }
        Ok(settings)
    }
    pub fn library_book(&self, root: &Path, id: i64) -> io::Result<TransferBook> {
        let formats = self.formats()?;
        let mut book = if self.is_kindle() {
            let prefs = folder::config_file("device_drivers_KINDLE2.py.json")?;
            TransferBook::from_library_with_apnx(root, id, &formats, &prefs["extra_customization"])
        } else {
            TransferBook::from_library(root, id, &formats)
        }?;
        metadata::library_fields(&mut book, self.is_kindle());
        Ok(book)
    }
    pub fn formats(&self) -> io::Result<Vec<String>> {
        serde_json::from_value(self.settings()?["format_map"].clone()).map_err(io::Error::other)
    }
    async fn check_space(&self, storage: &mtp_rs::Storage, size: u64) -> io::Result<()> {
        let volumes = self.writable_storages().await?;
        let (index, current) = volumes
            .iter()
            .enumerate()
            .find(|(_, v)| v.id() == storage.id())
            .ok_or_else(|| io::Error::other("Reader storage is read-only or unavailable"))?;
        folder::check_space(current.info().free_space, size, index == 0)
    }
    pub fn send_default(&self, volume: u64, book: &TransferBook) -> io::Result<()> {
        let settings = self.settings()?;
        let formats: Vec<String> =
            serde_json::from_value(settings["format_map"].clone()).map_err(io::Error::other)?;
        if crate::preferred_format(&formats, std::slice::from_ref(&book.format)).is_none() {
            return Err(io::Error::other(
                "The reader does not accept this library format",
            ));
        }
        let _operation = self.operation()?;
        crate::diag::record(
            "mtp",
            "send_start",
            format_args!(
                "mode=default vid={:04x} pid={:04x} volume={volume} fmt={} title={}",
                self.vendor,
                self.product,
                book.format,
                crate::diag::quote(book.metadata["title"].as_str().unwrap_or("Unknown")),
            ),
        );
        let result = block_on(async {
            let storage = self
                .device
                .storage(StorageId(volume))
                .await
                .map_err(io::Error::other)?;
            if !storage.info().is_writable {
                return Err(io::Error::other("Reader storage is read-only"));
            }
            let (path, extras_err) = kindle::send(&storage, book, &settings, self).await?;
            let joined = path.join("/");
            self.after_transfer(&storage, Some((&joined, book)), "sent")
                .await?;
            if let Some(err) = extras_err {
                return Err(err);
            }
            Ok(joined)
        });
        match &result {
            Ok(path) => crate::diag::record(
                "mtp",
                "send_ok",
                format_args!(
                    "mode=default volume={volume} lpath={}",
                    crate::diag::quote(path)
                ),
            ),
            Err(err) => crate::diag::record(
                "mtp",
                "send_err",
                format_args!(
                    "mode=default volume={volume} err={}",
                    crate::diag::quote(&err.to_string()),
                ),
            ),
        }
        result.map(|_| ())
    }
    fn restore_covers(&self) -> io::Result<()> {
        if self.is_kindle() {
            block_on(async {
                for volume in self.device.storages().await.map_err(io::Error::other)? {
                    if volume.info().is_writable {
                        kindle::restore(&volume, self.device.supports_rename()).await?
                    }
                }
                Ok::<(), io::Error>(())
            })?
        }
        Ok(())
    }
    pub fn volumes(&self) -> io::Result<Vec<Volume>> {
        let mut storages = block_on(self.device.storages()).map_err(io::Error::other)?;
        catalogue::order_storages(&mut storages, |s| s.info());
        Ok(storages
            .iter()
            .map(|s| Volume {
                id: s.id().0,
                label: s.info().description.clone(),
                writable: s.info().is_writable,
            })
            .collect())
    }
    pub fn list(&self, volume: u64, parent: Option<u64>) -> io::Result<Vec<Entry>> {
        block_on(async {
            let storage = self
                .device
                .storage(StorageId(volume))
                .await
                .map_err(io::Error::other)?;
            let rows = storage
                .list_objects(parent.map(ObjectHandle))
                .await
                .map_err(io::Error::other)?;
            let mut entries = rows
                .into_iter()
                .filter(|r| {
                    if r.is_folder() {
                        let name = r.filename.to_lowercase();
                        return !(self.is_kindle()
                            && (name.ends_with(".sdr")
                                || matches!(
                                    name.as_str(),
                                    "system"
                                        | "amazon-cover-bug"
                                        | ".notebooks"
                                        | ".bindery-cover-index"
                                )));
                    }
                    is_ebook_filename(&r.filename)
                })
                .map(|r| Entry {
                    id: r.handle.0,
                    folder: r.is_folder(),
                    name: r.filename,
                    size: r.size,
                })
                .collect::<Vec<_>>();
            entries.sort_by(|a, b| b.folder.cmp(&a.folder).then_with(|| a.name.cmp(&b.name)));
            Ok(entries)
        })
    }
    pub fn send(&self, volume: u64, parent: Option<u64>, book: &TransferBook) -> io::Result<()> {
        if self.is_kindle() {
            return self.send_default(volume, book);
        }
        let _operation = self.operation()?;
        crate::diag::record(
            "mtp",
            "send_start",
            format_args!(
                "mode=folder vid={:04x} pid={:04x} volume={volume} fmt={} title={}",
                self.vendor,
                self.product,
                book.format,
                crate::diag::quote(book.metadata["title"].as_str().unwrap_or("Unknown")),
            ),
        );
        let result = block_on(async {
            let storage = self
                .device
                .storage(StorageId(volume))
                .await
                .map_err(io::Error::other)?;
            if !storage.info().is_writable {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Reader storage is read-only",
                ));
            }
            let mut path = if let Some(id) = parent {
                let info = storage
                    .get_object_info(ObjectHandle(id))
                    .await
                    .map_err(io::Error::other)?;
                if !info.is_folder() {
                    return Err(io::Error::other(
                        "The selected MTP destination is no longer a folder",
                    ));
                }
                object_path(&storage, info).await?
            } else {
                Vec::new()
            };
            let settings = self.settings()?;
            let prepared = book.prepared_for("MTP_DEVICE")?;
            let payload_len = prepared.path.metadata()?.len();
            self.check_space(&storage, payload_len).await?;
            let parts = kindle::upload_parts(book, &settings, &path)?;
            let (_, subdirs) = parts
                .split_last()
                .ok_or_else(|| io::Error::other("Invalid MTP book name"))?;
            path.extend(parts.iter().cloned());
            kindle::check_destination(&storage, &path, false, &settings)?;
            let target_parent =
                kindle::directory_from(&storage, parent.map(ObjectHandle), subdirs, true).await?;
            kindle::put_book(
                self,
                &storage,
                target_parent,
                &path,
                &prepared.path,
                book.metadata["uuid"].as_str(),
            )
            .await?;
            let joined = path.join("/");
            self.after_transfer(&storage, Some((&joined, book)), "sent")
                .await?;
            Ok((joined, payload_len))
        });
        match &result {
            Ok((path, bytes)) => crate::diag::record(
                "mtp",
                "send_ok",
                format_args!(
                    "mode=folder volume={volume} lpath={} bytes={bytes}",
                    crate::diag::quote(path),
                ),
            ),
            Err(err) => crate::diag::record(
                "mtp",
                "send_err",
                format_args!(
                    "mode=folder volume={volume} err={}",
                    crate::diag::quote(&err.to_string()),
                ),
            ),
        }
        result.map(|_| ())
    }
    /// Revalidate the selection in its original volume and folder before deleting a single file.
    pub fn remove(&self, volume: u64, folders: &[(u64, String)], entry: &Entry) -> io::Result<()> {
        let _operation = self.operation()?;
        block_on(async {
            let storage = self
                .device
                .storage(StorageId(volume))
                .await
                .map_err(io::Error::other)?;
            if !storage.info().is_writable || entry.folder {
                return Err(io::Error::other("Select a book in writable reader storage"));
            }
            let mut parent = None;
            for (id, name) in folders {
                let rows = storage
                    .list_objects(parent)
                    .await
                    .map_err(io::Error::other)?;
                let found = rows
                    .iter()
                    .find(|r| r.handle.0 == *id && r.filename == *name && r.is_folder())
                    .ok_or_else(|| {
                        io::Error::other("Reader folder changed. Refresh the listing.")
                    })?;
                parent = Some(found.handle);
            }
            let rows = storage
                .list_objects(parent)
                .await
                .map_err(io::Error::other)?;
            let found = rows
                .iter()
                .find(|r| {
                    r.handle.0 == entry.id
                        && r.filename == entry.name
                        && r.is_file()
                        && r.size == entry.size
                })
                .ok_or_else(|| io::Error::other("Reader book changed. Refresh the listing."))?;
            storage
                .delete(found.handle)
                .await
                .map_err(io::Error::other)?;
            if self.is_kindle()
                && let Err(err) = kindle::remove_sidecar(&storage, parent, &entry.name).await
            {
                crate::diag::record(
                    "mtp",
                    "remove_sidecar_err",
                    format_args!(
                        "volume={volume} name={} err={}",
                        crate::diag::quote(&entry.name),
                        crate::diag::quote(&err.to_string()),
                    ),
                );
            }
            // Prune now-empty parent subdirectories created by send templates,
            // stopping before storage roots, device/system folders, and configured destinations.
            // Skip pruning if settings cannot be read so custom destinations are never deleted.
            if let Ok(settings) = self.settings() {
                for depth in (0..folders.len()).rev() {
                    if is_protected_folder(&folders[..=depth], &settings) {
                        break;
                    }
                    let folder_id = folders[depth].0;
                    let Ok(children) =
                        complete_listing(&storage, Some(ObjectHandle(folder_id))).await
                    else {
                        break;
                    };
                    if !children.is_empty() {
                        break;
                    }
                    if storage.delete(ObjectHandle(folder_id)).await.is_err() {
                        break;
                    }
                }
            }
            let cover_err = if self.is_kindle() {
                let path = folders
                    .iter()
                    .map(|(_, name)| name.as_str())
                    .chain(std::iter::once(entry.name.as_str()))
                    .collect::<Vec<_>>()
                    .join("/");
                kindle::remove_cover(&storage, &path).await.err().map(|e| {
                    io::Error::other(format!(
                        "Book removed. Kindle cover cleanup was incomplete: {e}"
                    ))
                })
            } else {
                None
            };
            self.after_transfer(&storage, None, "removed").await?;
            if let Some(err) = cover_err {
                crate::diag::record(
                    "mtp",
                    "remove_cover_err",
                    format_args!(
                        "volume={volume} name={} err={}",
                        crate::diag::quote(&entry.name),
                        crate::diag::quote(&err.to_string()),
                    ),
                );
                return Err(err);
            }
            crate::diag::record(
                "mtp",
                "remove_ok",
                format_args!("volume={volume} name={}", crate::diag::quote(&entry.name)),
            );
            Ok(())
        })
    }
    /// Stage a library import, preserving companion assets in a KFX-ZIP.
    /// Saving an individual file still uses download().
    pub fn stage_import(
        &self,
        volume: u64,
        entry: &Entry,
        path: &Path,
    ) -> io::Result<std::path::PathBuf> {
        let _op = self.operation()?;
        block_on(async {
            use crate::kindle::assets::{self, Package};
            let (storage, parent) = self.download_entry(volume, entry, path).await?;
            if !self.is_kindle() || !entry.name.to_ascii_lowercase().ends_with(".kfx") {
                return Ok(path.into());
            }
            let stem = &entry.name[..entry.name.len() - 4];
            let Some(folder) = kindle::directory_from(
                &storage,
                parent,
                &[format!("{stem}.sdr"), "assets".into()],
                false,
            )
            .await?
            else {
                return Ok(path.into());
            };
            let mut seen = std::collections::HashSet::new();
            let mut stack = vec![(folder, String::new())];
            let mut package = None;
            while let Some((dir, prefix)) = stack.pop() {
                if !seen.insert(dir) {
                    return Err(io::Error::other("Repeated Kindle asset directory"));
                }
                for item in complete_listing(&storage, Some(dir)).await? {
                    let name = format!("{prefix}{}", assets::component(&item.filename)?);
                    if item.is_folder() {
                        stack.push((item.handle, format!("{name}/")));
                    } else if item.is_file() && assets::is_asset(&item.filename) {
                        catalogue::transfer(
                            &storage,
                            item.handle,
                            item.size,
                            Package::asset(&mut package, path, &name)?,
                        )
                        .await?;
                    }
                }
            }
            package.map_or_else(|| Ok(path.into()), Package::finish)
        })
    }

    pub fn download(&self, volume: u64, entry: &Entry, path: &Path) -> io::Result<()> {
        let _operation = self.operation()?;
        let result = block_on(self.download_entry(volume, entry, path)).map(|_| ());
        match &result {
            Ok(()) => crate::diag::record(
                "mtp",
                "download_ok",
                format_args!(
                    "volume={volume} name={} bytes={}",
                    crate::diag::quote(&entry.name),
                    entry.size,
                ),
            ),
            Err(err) => crate::diag::record(
                "mtp",
                "download_err",
                format_args!(
                    "volume={volume} name={} err={}",
                    crate::diag::quote(&entry.name),
                    crate::diag::quote(&err.to_string()),
                ),
            ),
        }
        result
    }

    async fn download_entry(
        &self,
        volume: u64,
        entry: &Entry,
        path: &Path,
    ) -> io::Result<(mtp_rs::Storage, Option<ObjectHandle>)> {
        let storage = self
            .device
            .storage(StorageId(volume))
            .await
            .map_err(io::Error::other)?;
        let info = storage
            .get_object_info(ObjectHandle(entry.id))
            .await
            .map_err(io::Error::other)?;
        // WPD omits the storage ID on standalone object lookups.
        if entry.folder
            || !info.is_file()
            || info.filename != entry.name
            || info.size != entry.size
            || (info.storage_id != StorageId::default() && info.storage_id != storage.id())
        {
            return Err(io::Error::other(
                "Reader book changed. Refresh the listing.",
            ));
        }
        if info.storage_id == StorageId::default() {
            object_path(&storage, info.clone()).await?;
        }
        let mut tmp = NamedTempFile::new_in(folder::dest_parent(path)?)?;
        catalogue::transfer(&storage, info.handle, entry.size, &mut tmp).await?;
        tmp.as_file().sync_all()?;
        tmp.persist(path)?;
        Ok((
            storage,
            (info.parent != ObjectHandle::ROOT).then_some(info.parent),
        ))
    }
}

fn is_protected_folder(path: &[(u64, String)], settings: &serde_json::Value) -> bool {
    const PROTECTED_ROOTS: &[&str] = &[
        "documents",
        "document",
        "kindle",
        "books",
        "ebooks",
        "nook",
        "android",
        "sdcard",
        "calibre_companion",
        "wordplayer",
        ".notebooks",
        ".tolino",
        "system",
        "amazon-cover-bug",
        ".bindery-cover-index",
    ];
    const PROTECTED_PATHS: &[&str] = &["NOOK/My Books", "NOOK/My Files"];

    if path.is_empty() {
        return true;
    }
    if path.len() == 1
        && PROTECTED_ROOTS
            .iter()
            .any(|r| path[0].1.eq_ignore_ascii_case(r))
    {
        return true;
    }
    let current: Vec<String> = path
        .iter()
        .map(|(_, name)| name.to_ascii_lowercase())
        .collect();
    let is_prefix_of = |configured: &str| {
        let parts: Vec<String> = configured
            .replace('\\', "/")
            .split('/')
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase)
            .collect();
        parts.len() >= current.len() && parts[..current.len()] == current
    };
    if DEFAULT_PATHS.iter().any(|p| is_prefix_of(p))
        || PROTECTED_PATHS.iter().any(|p| is_prefix_of(p))
    {
        return true;
    }
    if settings["send_to"]
        .as_array()
        .is_some_and(|arr| arr.iter().filter_map(|v| v.as_str()).any(&is_prefix_of))
    {
        return true;
    }
    settings["rules"].as_array().is_some_and(|arr| {
        arr.iter()
            .filter_map(|r| r.get(1).and_then(|v| v.as_str()))
            .any(is_prefix_of)
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use mtp_rs::virtual_device::{VirtualDeviceConfig, VirtualStorageConfig};

    pub(super) fn virtual_reader(
        dir: &Path,
        description: &str,
        capacity: u64,
        (vendor, product): (u16, u16),
    ) -> Reader {
        let device = block_on(MtpDevice::builder().open_virtual(VirtualDeviceConfig {
            storages: vec![VirtualStorageConfig {
                description: description.into(),
                capacity,
                backing_dir: dir.to_owned(),
                read_only: false,
            }],
            event_poll_interval: std::time::Duration::ZERO,
            watch_backing_dirs: false,
            ..Default::default()
        }))
        .unwrap();
        Reader {
            device,
            vendor,
            product,
            catalogue: Default::default(),
            cover_warning: None,
        }
    }

    #[test]
    fn usb_table_selects_quirks_by_exact_vendor_and_product() {
        assert!(KNOWN.ids.windows(2).all(|w| w[0] < w[1]));
        for id in [(0x1949, 0x9981), (0x2080, 0x000f)] {
            assert_eq!(
                device_flags(id.0, id.1),
                BROKEN_MTPGETOBJPROPLIST | LONG_TIMEOUT
            );
        }
        assert_eq!(device_flags(0x04e8, 0x505a), NO_ZERO_READS);
        // Dell DJ (2nd generation) only breaks whole-device queries.
        assert_eq!(device_flags(0x041e, 0x412f), 0);
        assert_eq!(device_flags(0x1949, 0xffff), 0);
    }

    #[test]
    fn virtual_storage_identity_and_readonly_catalogue() {
        use std::fs;
        let root = tempfile::tempdir().unwrap();
        let storages = (0..4)
            .map(|i| {
                let path = root.path().join(i.to_string());
                fs::create_dir_all(path.join("Books")).unwrap();
                fs::write(path.join("Books/title.pdf"), b"pdf fixture").unwrap();
                if i == 0 {
                    fs::write(path.join("driveinfo.calibre"), b"invalid JSON").unwrap();
                }
                VirtualStorageConfig {
                    description: format!("Storage {i}"),
                    capacity: 1_000_000,
                    backing_dir: path,
                    read_only: i == 1,
                }
            })
            .collect();
        let device = Reader {
            device: block_on(MtpDevice::builder().open_virtual(VirtualDeviceConfig {
                storages,
                supports_rename: false,
                watch_backing_dirs: false,
                event_poll_interval: std::time::Duration::ZERO,
                ..Default::default()
            }))
            .unwrap(),
            vendor: 1,
            product: 1,
            cover_warning: None,
            catalogue: Default::default(),
        };
        let vols = device.volumes().unwrap();
        let first = vols.iter().find(|v| v.writable).unwrap();
        let second = vols
            .iter()
            .find(|v| v.writable && v.id != first.id)
            .unwrap();
        let folder = device
            .list(first.id, None)
            .unwrap()
            .into_iter()
            .find(|e| e.name == "Books")
            .unwrap();
        let flash = block_on(device.device.storage(StorageId(first.id))).unwrap();
        let card = block_on(device.device.storage(StorageId(second.id))).unwrap();
        let mut info = block_on(flash.get_object_info(ObjectHandle(folder.id))).unwrap();
        assert!(block_on(object_path(&card, info.clone())).is_err());
        // WPD returns a neutral storage ID for this same lookup.
        info.storage_id = StorageId::default();
        assert_eq!(
            block_on(object_path(&flash, info.clone())).unwrap(),
            ["Books"]
        );
        assert!(block_on(object_path(&card, info)).is_err());
        device
            .rename_storage(first.id, "Before connection")
            .unwrap();
        assert_eq!(
            device.storage_name(first.id).as_deref(),
            Some("Before connection")
        );
        device
            .connect_catalogue_for_library(Some("one"), None)
            .unwrap();
        let mut writable = 0;
        for v in &vols {
            let i = v.label.strip_prefix("Storage ").unwrap();
            let flash = root.path().join(i);
            assert_eq!(device.catalogue(v.id).unwrap().len(), 1);
            if !v.writable {
                assert!(
                    !flash.join("driveinfo.calibre").exists()
                        && !flash.join("metadata.calibre").exists()
                );
                assert!(device.rename_storage(v.id, "New").is_err());
                let storage = block_on(device.device.storage(StorageId(v.id))).unwrap();
                assert!(block_on(device.check_space(&storage, 0)).is_err());
                continue;
            }
            let info = || {
                serde_json::from_slice::<serde_json::Value>(
                    &fs::read(flash.join("driveinfo.calibre")).unwrap(),
                )
                .unwrap()
            };
            let before = info();
            assert_eq!(before["location_code"], ["main", "A", "B"][writable]);
            writable += 1;
            device.rename_storage(v.id, "My reader").unwrap();
            assert_eq!(info()["device_store_uuid"], before["device_store_uuid"]);
            assert_eq!(info()["device_name"], "My reader");
            assert_eq!(info()["last_library_uuid"], "one");
            assert_eq!(info()["location_code"], before["location_code"]);
        }
        assert_eq!(writable, 3);
    }
    #[test]
    fn partial_mtp_listing_cannot_overwrite_an_unreadable_book_or_prune_its_cache() {
        let dir = tempfile::tempdir().unwrap();
        let books = dir.path().join("Books");
        std::fs::create_dir(&books).unwrap();
        let target = books.join("Hidden - Author.txt");
        std::fs::write(&target, b"reader original").unwrap();
        std::fs::write(books.join("Visible.epub"), b"another book").unwrap();
        let cache = dir.path().join("metadata.calibre");
        let before = br#"[{"lpath":"Books/Hidden - Author.txt","uuid":"original"}]"#;
        std::fs::write(&cache, before).unwrap();
        let device = block_on(MtpDevice::builder().open_virtual(VirtualDeviceConfig {
            storages: vec![VirtualStorageConfig {
                description: "Reader".into(),
                capacity: 10_000_000,
                backing_dir: dir.path().to_owned(),
                read_only: false,
            }],
            undescribable_objects: vec!["Books/Hidden - Author.txt".into()],
            event_poll_interval: std::time::Duration::ZERO,
            watch_backing_dirs: false,
            ..Default::default()
        }))
        .unwrap();
        let dev = Reader {
            device,
            vendor: 0,
            product: 0,
            catalogue: Default::default(),
            cover_warning: None,
        };
        let volume = dev.volumes().unwrap()[0].id;
        let folder = dev
            .list(volume, None)
            .unwrap()
            .into_iter()
            .find(|e| e.name == "Books")
            .unwrap();
        let library = tempfile::tempdir().unwrap();
        let file = library.path().join("book.txt");
        std::fs::write(&file, b"new upload").unwrap();
        let book = TransferBook {
            file,
            format: "txt".into(),
            metadata: serde_json::json!({"title":"Hidden","authors":["Author"],"uuid":"replacement"}),
            stored: Default::default(),
            template_fields: Default::default(),
            plugboards: serde_json::Value::Null,
        };
        let err = dev.send(volume, Some(folder.id), &book).unwrap_err();
        assert!(err.to_string().contains("list every file"), "{err}");
        assert!(dev.refresh_catalogue(volume).is_err());
        assert_eq!(std::fs::read(target).unwrap(), b"reader original");
        assert_eq!(std::fs::read(cache).unwrap(), before);
    }

    #[test]
    fn virtual_reader_upload_list_and_download() {
        let dir = tempfile::tempdir().unwrap();
        let library = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("Books")).unwrap();
        let dev = virtual_reader(dir.path(), "Reader", 100_000_000, (0, 0));
        let volume = dev.volumes().unwrap().remove(0).id;
        let folder_id = dev.list(volume, None).unwrap()[0].id;
        let parent = Some(folder_id);
        let source = library.path().join("fixture.txt");
        let data = (0..400_000).map(|i| (i % 251) as u8).collect::<Vec<_>>();
        std::fs::write(&source, &data).unwrap();
        let book = TransferBook {
            stored: Default::default(),
            plugboards: serde_json::Value::Null,
            template_fields: Default::default(),
            file: source,
            format: "txt".into(),
            metadata: serde_json::json!({"title":"MTP fixture","author_sort":"A","authors":["Author"],"uuid":"first-edition"}),
        };
        let storage = block_on(dev.device.storage(StorageId(volume))).unwrap();
        let mut duplicate = block_on(complete_listing(&storage, None)).unwrap();
        let mut alias = duplicate[0].clone();
        alias.filename = "BOOKS".into();
        duplicate.push(alias);
        assert_eq!(
            unique_object(duplicate, "Books").unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        let cache = dir.path().join("metadata.calibre");
        std::fs::write(
            &cache,
            serde_json::json!([{"lpath":"É/Book.txt","size":7,"uuid":"A"}]).to_string(),
        )
        .unwrap();
        assert_eq!(
            block_on(dev.check_replacement(&storage, "é/Book.txt", Some("A"), 7))
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        block_on(dev.check_replacement(&storage, "É/book.txt", Some("A"), 7)).unwrap();
        std::fs::remove_file(cache).unwrap();
        let settings = serde_json::json!({"send_to":["Missing"],"rules":[["epub","Unused"]]});
        let route = block_on(kindle::default_path(&storage, &book, &settings)).unwrap();
        assert_eq!(route[0], "Books");
        let root = serde_json::json!({"rules":[["txt",""]]});
        assert_eq!(
            block_on(kindle::default_path(&storage, &book, &root)).unwrap(),
            ["MTP fixture - Author.txt"]
        );
        let routes = serde_json::json!({"rules":[["txt","First"],["txt","Last"]]});
        assert_eq!(
            block_on(kindle::default_path(&storage, &book, &routes)).unwrap()[0],
            "Last"
        );
        assert_eq!(
            block_on(dev.check_space(&storage, storage.info().free_space - 1))
                .unwrap_err()
                .kind(),
            io::ErrorKind::StorageFull
        );
        dev.send(volume, parent, &book).unwrap();
        // Re-sending an updated version to the same browsed folder overwrites cleanly.
        let updated_data = b"updated MTP book bytes".to_vec();
        std::fs::write(&book.file, &updated_data).unwrap();
        for uuid in [serde_json::Value::Null, serde_json::json!("second-edition")] {
            let mut other = book.clone();
            other.metadata["uuid"] = uuid;
            assert_eq!(
                dev.send(volume, parent, &other).unwrap_err().kind(),
                io::ErrorKind::AlreadyExists
            );
        }
        assert_eq!(
            std::fs::read(dir.path().join("Books/MTP fixture - Author.txt")).unwrap(),
            data
        );
        dev.send(volume, parent, &book).unwrap();
        let entry = dev.list(volume, parent).unwrap().remove(0);
        let output = library.path().join("received.txt");
        let mut stale = entry.clone();
        stale.name = "Previous title.txt".into();
        std::fs::write(&output, b"keep me").unwrap();
        assert!(dev.download(volume, &stale, &output).is_err());
        assert!(dev.stage_import(volume, &stale, &output).is_err());
        assert_eq!(std::fs::read(&output).unwrap(), b"keep me");
        dev.download(volume, &entry, &output).unwrap();
        assert_eq!(std::fs::read(output).unwrap(), updated_data);
        let folders = [(folder_id, "Books".to_string())];
        let mut stale = entry.clone();
        stale.size += 1;
        assert!(dev.remove(volume, &folders, &stale).is_err());
        dev.remove(volume, &folders, &entry).unwrap();
        assert!(dev.list(volume, parent).unwrap().is_empty());

        std::fs::write(dir.path().join("reader-log.txt"), b"log").unwrap();
        for _ in 0..2 {
            dev.send(volume, None, &book).unwrap();
            let books = dev.refresh_catalogue(volume).unwrap();
            assert_eq!(books.len(), 1);
            assert_eq!(books[0].uuid.as_deref(), Some("first-edition"));
        }
        let books = dev.refresh_catalogue(volume).unwrap();
        dev.remove(volume, &[], &books[0].entry).unwrap();
        assert!(dev.refresh_catalogue(volume).unwrap().is_empty());
    }

    #[test]
    fn virtual_reader_send_creates_template_subdirs_and_scans_kfx() {
        folder::run_in_isolated_config(
            "mtp::tests::virtual_reader_send_creates_template_subdirs_and_scans_kfx",
            "BINDERY_MTP_SUBDIRS_KFX_CHILD",
            |cfg| {
                std::fs::write(cfg.join("mtp_devices.json"), b"{").unwrap();
                assert!(readers().is_err());
                std::fs::write(
                    cfg.join("mtp_devices.json"),
                    serde_json::to_vec(&serde_json::json!({
                        "blacklist":[[123,456]], "format_map": ["txt"], "send_to": ["Books"],
                        "send_template": "{author_sort}/{title} - {authors}"
                    }))
                    .unwrap(),
                )
                .unwrap();
                let dir = tempfile::tempdir().unwrap();
                let library = tempfile::tempdir().unwrap();
                std::fs::create_dir(dir.path().join("Books")).unwrap();
                for ext in ["mbp", "tan", "rar", "zip", "xml"] {
                    std::fs::write(dir.path().join(format!("Books/ignored.{ext}")), b"sidecar")
                        .unwrap();
                }
                std::fs::create_dir(dir.path().join("DCIM")).unwrap();
                // Place a KFX file in Books to verify MTP catalogue KFX metadata path runs cleanly
                std::fs::write(dir.path().join("Books/Dune - Frank Herbert.kfx"), b"stub").unwrap();
                let dev = virtual_reader(dir.path(), "Reader", 100_000_000, (0, 0));
                let serial = dev.serial_number().unwrap();
                let path = cfg.join("mtp_devices.json");
                let original = std::fs::read(&path).unwrap();
                for invalid in [
                    serde_json::json!(false),
                    serde_json::json!("bad"),
                    serde_json::json!([]),
                ] {
                    let mut prefs = serde_json::json!({});
                    prefs[format!("device-{serial}")] = invalid;
                    std::fs::write(&path, serde_json::to_vec(&prefs).unwrap()).unwrap();
                    assert_eq!(
                        dev.settings().unwrap_err().kind(),
                        io::ErrorKind::InvalidData
                    );
                }
                std::fs::write(&path, original).unwrap();
                dev.record_connection().unwrap();
                let before = folder::config_file("mtp_devices.json").unwrap();
                let record = &before["history"][serial];
                assert!(chrono::DateTime::parse_from_rfc3339(record[1].as_str().unwrap()).is_ok());
                set_ignored(serial, true).unwrap();
                set_ignored(serial, true).unwrap();
                let prefs = folder::config_file("mtp_devices.json").unwrap();
                assert_eq!(prefs["blacklist"], serde_json::json!([[123, 456], serial]));
                assert!(is_blacklisted(&prefs, 0, 0, Some(serial)));
                assert_eq!(
                    ignored_readers().unwrap(),
                    vec![(serial.to_owned(), record[0].as_str().unwrap().to_owned())]
                );
                set_ignored(serial, false).unwrap();
                assert!(ignored_readers().unwrap().is_empty());
                assert_eq!(folder::config_file("mtp_devices.json").unwrap(), before);
                let volume = dev.volumes().unwrap().remove(0).id;
                let folders = dev.list(volume, None).unwrap();
                let folder_id = folders.iter().find(|f| f.name == "Books").unwrap().id;
                let ignored = folders.iter().find(|f| f.name == "DCIM").unwrap().id;
                let source = library.path().join("book.txt");
                std::fs::write(&source, b"hello").unwrap();
                let book = TransferBook {
                    stored: Default::default(),
                    plugboards: serde_json::Value::Null,
                    template_fields: Default::default(),
                    file: source,
                    format: "txt".into(),
                    metadata: serde_json::json!({
                        "title": "Subdir Book",
                        "author_sort": "Herbert, Frank",
                        "authors": ["Frank Herbert"]
                    }),
                };
                let err = dev.send(volume, Some(ignored), &book).unwrap_err();
                assert!(err.to_string().contains("ignored reader folder"));
                assert_eq!(
                    std::fs::read_dir(dir.path().join("DCIM")).unwrap().count(),
                    0
                );
                dev.send(volume, Some(folder_id), &book).unwrap();
                assert!(
                    dir.path()
                        .join("Books/Herbert, Frank/Subdir Book - Frank Herbert.txt")
                        .is_file()
                );
                // The original has no UUID. A default send targeting this browsed
                // folder must refuse replacement even when the incoming UUID is set.
                let mut replacement = book;
                replacement.metadata["uuid"] = serde_json::json!("other");
                std::fs::write(&replacement.file, b"different").unwrap();
                let err = dev.send_default(volume, &replacement).unwrap_err();
                assert_eq!(err.kind(), io::ErrorKind::AlreadyExists, "{err}");
                assert_eq!(
                    std::fs::read(
                        dir.path()
                            .join("Books/Herbert, Frank/Subdir Book - Frank Herbert.txt")
                    )
                    .unwrap(),
                    b"hello"
                );
                let books = dev.refresh_catalogue(volume).unwrap();
                assert!(
                    !books
                        .iter()
                        .any(|book| book.filename.starts_with("ignored."))
                );
                assert!(
                    books
                        .iter()
                        .any(|b| b.title == "Dune" && b.authors == ["Frank Herbert"])
                );
            },
        );
    }

    #[test]
    fn mtp_blacklist_matches_tuples_serials_vid_pid_and_wpd_ids() {
        let prefs = serde_json::json!({
            "blacklist": [
                [0x1949, 0x9981, "G0012345"],
                [0x2080, 0x0005],
                "SERIAL-ONLY",
                "device-PREFIXED-SER",
                "1234:abcd",
                "\\\\?\\usb#vid_04e8&pid_6860#R58M123456#{6ac27878}"
            ]
        });
        assert!(is_blacklisted(&prefs, 0x1949, 0x9981, Some("G0012345")));
        assert!(!is_blacklisted(&prefs, 0x1949, 0x9981, Some("G0099999")));
        assert!(is_blacklisted(&prefs, 0x2080, 0x0005, Some("ANY")));
        assert!(is_blacklisted(&prefs, 0x2080, 0x0005, None));
        assert!(is_blacklisted(&prefs, 0x0001, 0x0002, Some("SERIAL-ONLY")));
        assert!(is_blacklisted(&prefs, 0x0001, 0x0002, Some("PREFIXED-SER")));
        assert!(is_blacklisted(&prefs, 0x1234, 0xabcd, None));
        assert!(is_blacklisted(&prefs, 0x04e8, 0x6860, Some("R58M123456")));
        assert!(is_blacklisted(&prefs, 0x04e8, 0x6860, Some("r58m123456")));
        assert!(!is_blacklisted(&prefs, 0x04e8, 0x6860, Some("OTHER")));
        assert!(!is_blacklisted(&prefs, 0x2237, 0x4236, Some("KOBO123")));

        // WPD PnP matching must use exact instance segments, never substrings of VID/PID/serial/GUID.
        for non_match in [
            "1234",
            "R58M",
            "04e8",
            "vid_04e8",
            "6860",
            "pid_6860",
            "6ac27878",
            "{6ac27878}",
            "usb",
        ] {
            assert!(
                !is_blacklisted(&prefs, 0x04e8, 0x6860, Some(non_match)),
                "unexpected WPD blacklist match for {non_match:?}"
            );
            assert!(
                !blacklist_entry_matches_serial(
                    &serde_json::json!(r"\\?\usb#vid_04e8&pid_6860#R58M123456#{6ac27878}"),
                    non_match
                ),
                "unexpected WPD serial match for {non_match:?}"
            );
        }
        assert!(blacklist_entry_matches_serial(
            &serde_json::json!("USB#VID_04E8&PID_6860#R58M123456#{6ac27878}"),
            "r58m123456"
        ));
    }

    #[test]
    fn virtual_kindle_cover_index_matches_calibre_and_cleans_up_legacy_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let lib_dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("documents")).unwrap();
        std::fs::create_dir_all(dir.path().join("system/thumbnails")).unwrap();

        // Build a minimal MOBI with ASIN + CDE + cover.jpg beside it
        let mobi_path = lib_dir.path().join("book.mobi");
        let mobi =
            crate::kindle::tests::build_test_mobi(10_000, &[(113, b"B00MTPCOV1"), (501, b"EBOK")]);
        std::fs::write(&mobi_path, mobi).unwrap();

        let img = image::RgbImage::from_pixel(60, 90, image::Rgb([120, 80, 200]));
        let mut jpg = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut jpg, image::ImageFormat::Jpeg)
            .unwrap();
        std::fs::write(lib_dir.path().join("cover.jpg"), jpg.into_inner()).unwrap();

        let dev = virtual_reader(dir.path(), "Kindle", 100_000_000, (0x1949, 0x9981));
        let volume = dev.volumes().unwrap().remove(0).id;
        let book = TransferBook {
            stored: Default::default(),
            plugboards: serde_json::Value::Null,
            template_fields: Default::default(),
            file: mobi_path,
            format: "mobi".into(),
            metadata: serde_json::json!({
                "title": "Cover Test",
                "author_sort": "Author",
                "authors": ["Author"]
            }),
        };
        dev.send_default(volume, &book).unwrap();

        let cache = dir.path().join("amazon-cover-bug");
        let system = dir.path().join("system/thumbnails");
        let key = "thumbnail_B00MTPCOV1_EBOK_portrait.jpg";
        assert!(cache.join(key).is_file());
        assert!(system.join(key).is_file());
        assert!(!dir.path().join(".bindery-cover-index").exists());
        let root_entries = dev.list(volume, None).unwrap();
        assert!(!root_entries.iter().any(|e| e.name == "amazon-cover-bug"));

        // Removing the book cleans up cover artwork and index file
        let docs = root_entries
            .into_iter()
            .find(|e| e.name == "documents")
            .unwrap();
        let mobi_entry = dev
            .list(volume, Some(docs.id))
            .unwrap()
            .into_iter()
            .find(|e| e.name.ends_with(".mobi"))
            .unwrap();
        use sha1::{Digest, Sha1};
        let relative = format!("documents/{}", mobi_entry.name.to_lowercase());
        let hash = format!("{:x}", Sha1::digest(relative.as_bytes()));
        assert_eq!(std::fs::read_to_string(cache.join(&hash)).unwrap(), key);
        // Restoring a missing thumbnail must never copy the index into system/thumbnails.
        let storage = block_on(dev.device.storage(StorageId(volume))).unwrap();
        let sibling = "documents/second edition.mobi";
        let sibling_hash = format!("{:x}", Sha1::digest(sibling.as_bytes()));
        block_on(async {
            let sys = kindle::directory_from(
                &storage,
                None,
                &["system".into(), "thumbnails".into()],
                false,
            )
            .await
            .unwrap();
            let cover = named_object(&storage, sys, key).await.unwrap().unwrap();
            storage.delete(cover.handle).await.unwrap();
            kindle::restore(&storage, false).await.unwrap();
            assert!(system.join(key).is_file());
            assert!(!system.join(&hash).exists());
            let legacy =
                kindle::directory_from(&storage, None, &[".bindery-cover-index".into()], true)
                    .await
                    .unwrap();
            for name in [&hash, &sibling_hash] {
                kindle::put_bytes(&storage, legacy, name, key.as_bytes().to_vec(), false)
                    .await
                    .unwrap();
            }
        });
        dev.remove(volume, &[(docs.id, "documents".into())], &mobi_entry)
            .unwrap();
        let legacy = dir.path().join(".bindery-cover-index");
        assert!(!cache.join(&hash).exists());
        assert!(!legacy.join(&hash).exists());
        assert!(cache.join(key).is_file());
        assert!(system.join(key).is_file());
        block_on(kindle::remove_cover(&storage, sibling)).unwrap();
        assert!(!legacy.join(sibling_hash).exists());
        assert!(!cache.join(key).exists());
        assert!(!system.join(key).exists());
    }

    #[test]
    fn virtual_kindle_remove_updates_catalogue_even_when_cover_cleanup_fails() {
        use sha1::{Digest, Sha1};

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("documents")).unwrap();
        std::fs::create_dir_all(dir.path().join(".bindery-cover-index")).unwrap();
        std::fs::write(dir.path().join("documents/Book.mobi"), b"stub mobi").unwrap();
        let notes = dir.path().join("documents/Book.sdr/notes");
        std::fs::create_dir_all(notes.parent().unwrap()).unwrap();
        std::fs::write(&notes, b"personal annotations").unwrap();
        let library = tempfile::tempdir().unwrap();
        let source = library.path().join("book.epub");
        std::fs::write(
            &source,
            include_bytes!("../../formats/tests/fixtures/harbour.epub"),
        )
        .unwrap();
        let assets = dir.path().join("documents/Book.sdr/assets");
        std::fs::create_dir_all(&assets).unwrap();
        bindery_formats::convert(&source, &assets.join("metadata.kfx")).unwrap();
        std::fs::write(dir.path().join("documents/Book.kfx"), b"stub kfx").unwrap();
        std::fs::create_dir_all(assets.join("parts")).unwrap();
        std::fs::write(assets.join("parts/part.kfx"), b"nested").unwrap();
        std::fs::write(assets.join("Book.kfx"), b"other container").unwrap();
        std::fs::write(assets.join("voucher"), b"fixture").unwrap();
        std::fs::write(assets.join("notes.txt"), b"private").unwrap();
        // Plant an invalid cover index so kindle::remove_cover returns Err
        let index_name = format!("{:x}", Sha1::digest(b"documents/book.mobi"));
        std::fs::write(
            dir.path().join(".bindery-cover-index").join(index_name),
            b"not-a-valid-thumbnail-key",
        )
        .unwrap();

        let dev = virtual_reader(dir.path(), "Kindle", 100_000_000, (0x1949, 0x9981));
        let volume = dev.volumes().unwrap().remove(0).id;
        assert_eq!(dev.catalogue(volume).unwrap().len(), 2);

        let docs = dev
            .list(volume, None)
            .unwrap()
            .into_iter()
            .find(|e| e.name == "documents")
            .unwrap();
        let entry = dev
            .list(volume, Some(docs.id))
            .unwrap()
            .into_iter()
            .find(|e| e.name == "Book.mobi")
            .unwrap();

        let err = dev
            .remove(volume, &[(docs.id, "documents".into())], &entry)
            .unwrap_err();
        assert!(err.to_string().contains("cover cleanup was incomplete"));
        assert_eq!(std::fs::read(&notes).unwrap(), b"personal annotations");
        let remaining = dev.catalogue(volume).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].title, "Harbour Ledger");
        let entry = dev
            .list(volume, Some(docs.id))
            .unwrap()
            .into_iter()
            .find(|e| e.name == "Book.kfx")
            .unwrap();
        let staging = tempfile::tempdir().unwrap();
        let mtp = dev
            .stage_import(volume, &entry, &staging.path().join("Book.kfx"))
            .unwrap();
        let mounted = crate::stage_mounted(
            &dir.path().join("documents/Book.kfx"),
            &library.path().join("Book.kfx"),
        )
        .unwrap();
        for path in [mtp, mounted] {
            let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
            assert_eq!(zip.len(), 5);
            for name in [
                "Book.kfx",
                "Book.sdr/assets/Book.kfx",
                "Book.sdr/assets/metadata.kfx",
                "Book.sdr/assets/parts/part.kfx",
                "Book.sdr/assets/voucher",
            ] {
                assert!(zip.by_name(name).is_ok(), "{name}");
            }
            let root = tempfile::tempdir().unwrap();
            bindery_catalogue::create(root.path()).unwrap();
            let (id, warning) = bindery_catalogue::import_file(root.path(), &path).unwrap();
            assert!(warning.is_none());
            assert_eq!(
                bindery_catalogue::metadata(root.path(), id).unwrap()["title"],
                "Harbour Ledger"
            );
            assert_eq!(
                bindery_formats::read_metadata(&path).unwrap().title,
                "Harbour Ledger"
            );
        }
    }

    #[test]
    fn reader_settings_ignores_explicit_null_overrides_in_mtp_devices_json() {
        folder::run_in_isolated_config(
            "mtp::tests::reader_settings_ignores_explicit_null_overrides_in_mtp_devices_json",
            "BINDERY_MTP_NULL_PREFS_CHILD",
            |cfg| {
                std::fs::write(
                    cfg.join("mtp_devices.json"),
                    serde_json::to_vec(&serde_json::json!({
                        "format_map": null,
                        "send_to": null
                    }))
                    .unwrap(),
                )
                .unwrap();
                let dir = tempfile::tempdir().unwrap();
                let reader = virtual_reader(dir.path(), "Reader", 1_000_000, (0x1234, 0x5678));
                let settings = reader.settings().unwrap();
                assert!(settings["format_map"].is_array());
                assert!(settings["send_to"].is_array());
                let formats = reader.formats().unwrap();
                assert!(formats.iter().any(|f| f == "epub"));
            },
        );
    }

    #[test]
    fn download_supports_bare_relative_destination_filename() {
        folder::run_in_isolated_config(
            "mtp::tests::download_supports_bare_relative_destination_filename",
            "BINDERY_MTP_BARE_DOWNLOAD_CHILD",
            |out_dir| {
                std::env::set_current_dir(out_dir).unwrap();
                let storage_dir = tempfile::tempdir().unwrap();
                std::fs::write(storage_dir.path().join("book.txt"), b"downloaded payload").unwrap();
                let reader =
                    virtual_reader(storage_dir.path(), "Reader", 1_000_000, (0x1234, 0x5678));
                let vol = reader.volumes().unwrap()[0].id;
                let entry = reader
                    .list(vol, None)
                    .unwrap()
                    .into_iter()
                    .find(|e| e.name == "book.txt")
                    .unwrap();
                reader
                    .download(vol, &entry, Path::new("bare-book.txt"))
                    .unwrap();
                assert_eq!(
                    std::fs::read(out_dir.join("bare-book.txt")).unwrap(),
                    b"downloaded payload"
                );
            },
        );
    }

    #[test]
    fn mtp_plugboard_embeds_in_file_without_mutating_metadata_calibre() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("harbour.epub");
        std::fs::write(
            &src,
            include_bytes!("../../formats/tests/fixtures/harbour.epub"),
        )
        .unwrap();
        let storage_dir = dir.path().join("Device");
        std::fs::create_dir_all(storage_dir.join("Books")).unwrap();
        let reader = virtual_reader(&storage_dir, "Reader", 10_000_000, (0x1234, 0x5678));
        let vol = reader.volumes().unwrap()[0].id;
        let book = TransferBook {
            file: src,
            format: "epub".into(),
            metadata: serde_json::json!({
                "title": "Harbour Ledger",
                "authors": ["Ada"],
                "uuid": "mtp-pb-uuid"
            }),
            plugboards: serde_json::json!({
                "epub": {"MTP_DEVICE": [["MTP_PB: {title}", "title"]]}
            }),
            stored: Default::default(),
            template_fields: Default::default(),
        };
        reader.send_default(vol, &book).unwrap();
        let books = reader.refresh_catalogue(vol).unwrap();
        assert_eq!(books.len(), 1);
        assert_eq!(books[0].title, "Harbour Ledger");
        let on_device = storage_dir.join("Books").join(&books[0].filename);
        let embedded = bindery_formats::read_metadata(&on_device).unwrap();
        assert_eq!(embedded.title, "MTP_PB: Harbour Ledger");
    }

    #[test]
    fn remove_prunes_empty_template_dirs_without_deleting_protected_or_unreadable_folders() {
        let dir = tempfile::tempdir().unwrap();
        let nook_author = dir.path().join("NOOK/My Books/Author");
        std::fs::create_dir_all(&nook_author).unwrap();
        std::fs::write(nook_author.join("Book.epub"), b"book").unwrap();

        let partial = dir.path().join("Books/Partial");
        std::fs::create_dir_all(&partial).unwrap();
        std::fs::write(partial.join("Visible.epub"), b"visible").unwrap();
        std::fs::write(partial.join("Unreadable.epub"), b"hidden").unwrap();

        let scribe = dir.path().join(".notebooks/uuid123");
        std::fs::create_dir_all(&scribe).unwrap();
        std::fs::write(scribe.join("nbk"), b"notebook").unwrap();

        let device = block_on(MtpDevice::builder().open_virtual(VirtualDeviceConfig {
            storages: vec![VirtualStorageConfig {
                description: "Reader".into(),
                capacity: 10_000_000,
                backing_dir: dir.path().to_owned(),
                read_only: false,
            }],
            undescribable_objects: vec!["Books/Partial/Unreadable.epub".into()],
            event_poll_interval: std::time::Duration::ZERO,
            watch_backing_dirs: false,
            ..Default::default()
        }))
        .unwrap();
        let dev = Reader {
            device,
            vendor: 0x2080,
            product: 0x000f,
            catalogue: Default::default(),
            cover_warning: None,
        };
        let vol = dev.volumes().unwrap()[0].id;

        // 1. Removing the last book under NOOK/My Books/Author prunes Author but keeps NOOK/My Books.
        let nook = dev
            .list(vol, None)
            .unwrap()
            .into_iter()
            .find(|e| e.name == "NOOK")
            .unwrap();
        let my_books = dev
            .list(vol, Some(nook.id))
            .unwrap()
            .into_iter()
            .find(|e| e.name == "My Books")
            .unwrap();
        let author = dev
            .list(vol, Some(my_books.id))
            .unwrap()
            .into_iter()
            .find(|e| e.name == "Author")
            .unwrap();
        let book = dev
            .list(vol, Some(author.id))
            .unwrap()
            .into_iter()
            .find(|e| e.name == "Book.epub")
            .unwrap();
        let _ = dev.remove(
            vol,
            &[
                (nook.id, "NOOK".into()),
                (my_books.id, "My Books".into()),
                (author.id, "Author".into()),
            ],
            &book,
        );
        assert!(!nook_author.exists());
        assert!(dir.path().join("NOOK/My Books").is_dir());

        // 2. Removing the only visible book in Books/Partial must NOT prune Partial because an unreadable sibling exists.
        let books_dir = dev
            .list(vol, None)
            .unwrap()
            .into_iter()
            .find(|e| e.name == "Books")
            .unwrap();
        let partial_dir = dev
            .list(vol, Some(books_dir.id))
            .unwrap()
            .into_iter()
            .find(|e| e.name == "Partial")
            .unwrap();
        let visible = dev
            .list(vol, Some(partial_dir.id))
            .unwrap()
            .into_iter()
            .find(|e| e.name == "Visible.epub")
            .unwrap();
        let _ = dev.remove(
            vol,
            &[
                (books_dir.id, "Books".into()),
                (partial_dir.id, "Partial".into()),
            ],
            &visible,
        );
        assert!(partial.is_dir());
        assert!(partial.join("Unreadable.epub").is_file());

        // 3. Protected folder check keeps .notebooks intact while allowing empty notebook subdir pruning.
        let settings = serde_json::json!({"send_to": ["Custom/Sub"]});
        assert!(is_protected_folder(&[(1, ".notebooks".into())], &settings));
        assert!(!is_protected_folder(
            &[(1, ".notebooks".into()), (2, "uuid123".into())],
            &settings
        ));
        assert!(is_protected_folder(
            &[(1, "Custom".into()), (2, "Sub".into())],
            &settings
        ));
        assert!(!is_protected_folder(
            &[
                (1, "Custom".into()),
                (2, "Sub".into()),
                (3, "Author".into())
            ],
            &settings
        ));
    }

    #[test]
    fn kindle_remove_deletes_unshared_sdr_sidecar_and_prunes_empty_parent_folder() {
        let dir = tempfile::tempdir().unwrap();
        let solo_dir = dir.path().join("documents/Author One");
        std::fs::create_dir_all(solo_dir.join("Solo.sdr/assets/parts")).unwrap();
        std::fs::write(solo_dir.join("Solo.azw3"), b"solo book").unwrap();
        std::fs::write(solo_dir.join("Solo.sdr/Solo.apnx"), b"apnx").unwrap();
        std::fs::write(solo_dir.join("Solo.sdr/assets/parts/part.kfx"), b"asset").unwrap();

        let shared_dir = dir.path().join("documents/Author Two");
        std::fs::create_dir_all(shared_dir.join("two.sdr/nested")).unwrap();
        std::fs::write(shared_dir.join("Two.azw3"), b"azw3 copy").unwrap();
        std::fs::write(shared_dir.join("TWO.pdf"), b"pdf copy").unwrap();
        std::fs::write(shared_dir.join("two.sdr/nested/notes.dat"), b"notes").unwrap();

        let kindle = virtual_reader(dir.path(), "Kindle", 10_000_000, (0x1949, 0x9981));
        let vol = kindle.volumes().unwrap()[0].id;
        let docs = kindle
            .list(vol, None)
            .unwrap()
            .into_iter()
            .find(|e| e.name == "documents")
            .unwrap();

        // 1. Unshared .sdr is recursively deleted BEFORE pruning, so Author One is pruned cleanly.
        let author_one = kindle
            .list(vol, Some(docs.id))
            .unwrap()
            .into_iter()
            .find(|e| e.name == "Author One")
            .unwrap();
        let solo = kindle
            .list(vol, Some(author_one.id))
            .unwrap()
            .into_iter()
            .find(|e| e.name == "Solo.azw3")
            .unwrap();
        kindle
            .remove(
                vol,
                &[
                    (docs.id, "documents".into()),
                    (author_one.id, "Author One".into()),
                ],
                &solo,
            )
            .unwrap();
        assert!(!solo_dir.exists());
        assert!(dir.path().join("documents").is_dir());

        // 2. Shared case-insensitive stem preserves .sdr while another ebook exists,
        //    then deletes .sdr and prunes Author Two when the last sibling is deleted.
        let author_two = kindle
            .list(vol, Some(docs.id))
            .unwrap()
            .into_iter()
            .find(|e| e.name == "Author Two")
            .unwrap();
        let two_azw3 = kindle
            .list(vol, Some(author_two.id))
            .unwrap()
            .into_iter()
            .find(|e| e.name == "Two.azw3")
            .unwrap();
        let two_pdf = kindle
            .list(vol, Some(author_two.id))
            .unwrap()
            .into_iter()
            .find(|e| e.name == "TWO.pdf")
            .unwrap();
        kindle
            .remove(
                vol,
                &[
                    (docs.id, "documents".into()),
                    (author_two.id, "Author Two".into()),
                ],
                &two_azw3,
            )
            .unwrap();
        assert!(!shared_dir.join("Two.azw3").exists());
        assert!(shared_dir.join("TWO.pdf").is_file());
        assert!(shared_dir.join("two.sdr/nested/notes.dat").is_file());

        kindle
            .remove(
                vol,
                &[
                    (docs.id, "documents".into()),
                    (author_two.id, "Author Two".into()),
                ],
                &two_pdf,
            )
            .unwrap();
        assert!(!shared_dir.exists());

        // 3. Sidecar deletion errors are non-fatal: the book is deleted and remove() succeeds.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let locked_root = tempfile::tempdir().unwrap();
            let locked_dir = locked_root.path().join("documents/Locked");
            let sdr_dir = locked_dir.join("Broken.sdr");
            std::fs::create_dir_all(&sdr_dir).unwrap();
            std::fs::write(locked_dir.join("Broken.azw3"), b"book").unwrap();
            std::fs::write(sdr_dir.join("locked.dat"), b"locked").unwrap();
            std::fs::set_permissions(&sdr_dir, std::fs::Permissions::from_mode(0o555)).unwrap();

            let locked_kindle =
                virtual_reader(locked_root.path(), "Kindle", 10_000_000, (0x1949, 0x9981));
            let lvol = locked_kindle.volumes().unwrap()[0].id;
            let ldocs = locked_kindle
                .list(lvol, None)
                .unwrap()
                .into_iter()
                .find(|e| e.name == "documents")
                .unwrap();
            let locked = locked_kindle
                .list(lvol, Some(ldocs.id))
                .unwrap()
                .into_iter()
                .find(|e| e.name == "Locked")
                .unwrap();
            let broken = locked_kindle
                .list(lvol, Some(locked.id))
                .unwrap()
                .into_iter()
                .find(|e| e.name == "Broken.azw3")
                .unwrap();
            let remove_result = locked_kindle.remove(
                lvol,
                &[(ldocs.id, "documents".into()), (locked.id, "Locked".into())],
                &broken,
            );
            std::fs::set_permissions(&sdr_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
            remove_result.unwrap();
            assert!(!locked_dir.join("Broken.azw3").exists());
            assert!(sdr_dir.join("locked.dat").is_file());
            assert!(locked_kindle.catalogue(lvol).unwrap().is_empty());
        }

        // 4. Non-Kindle MTP devices must NOT delete .sdr folders.
        let nook_dir = tempfile::tempdir().unwrap();
        let nook_author = nook_dir.path().join("Books/Author");
        std::fs::create_dir_all(nook_author.join("Keep.sdr")).unwrap();
        std::fs::write(nook_author.join("Keep.epub"), b"epub").unwrap();
        std::fs::write(nook_author.join("Keep.sdr/notes.txt"), b"keep").unwrap();
        let nook = virtual_reader(nook_dir.path(), "Nook", 10_000_000, (0x2080, 0x000f));
        let nvol = nook.volumes().unwrap()[0].id;
        let books_dir = nook
            .list(nvol, None)
            .unwrap()
            .into_iter()
            .find(|e| e.name == "Books")
            .unwrap();
        let author_dir = nook
            .list(nvol, Some(books_dir.id))
            .unwrap()
            .into_iter()
            .find(|e| e.name == "Author")
            .unwrap();
        let keep = nook
            .list(nvol, Some(author_dir.id))
            .unwrap()
            .into_iter()
            .find(|e| e.name == "Keep.epub")
            .unwrap();
        nook.remove(
            nvol,
            &[
                (books_dir.id, "Books".into()),
                (author_dir.id, "Author".into()),
            ],
            &keep,
        )
        .unwrap();
        assert!(!nook_author.join("Keep.epub").exists());
        assert!(nook_author.join("Keep.sdr/notes.txt").is_file());
    }
}
