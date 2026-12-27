//! The two calibre files live on the reader, separately on each writable storage.
use super::{
    Entry, Reader, kindle,
    metadata::{embedded, filename},
};
use crate::{
    TransferBook,
    device_cache::{default_fields, merge_embedded, record, update},
};
use futures_lite::future::block_on;
use mtp_rs::{ByteRange, DeviceInfo, ObjectHandle, Storage, StorageId, StorageInfo, StorageType};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::{self, Write},
    path::Path,
    sync::{Arc, Mutex},
};

#[derive(Clone)]
pub struct CatalogueBook {
    pub entry: Entry,
    pub folders: Vec<(u64, String)>,
    pub filename: String,
    pub title: String,
    pub authors: Vec<String>,
    pub uuid: Option<String>,
    pub application_id: Option<i64>,
}
#[derive(Default)]
pub(super) struct Session {
    pub(super) operation: Mutex<()>,
    books: Mutex<HashMap<u64, Vec<CatalogueBook>>>,
    names: Mutex<HashMap<u64, String>>,
    library_uuid: Mutex<Option<String>>,
}
pub(super) type Catalogues = Arc<Session>;

pub(super) fn storage_key(info: &StorageInfo) -> Cow<'_, str> {
    info.wpd_object_id
        .as_deref()
        .map(Cow::Borrowed)
        .unwrap_or_else(|| Cow::Owned(info.id.0.to_string()))
}

// Sort storages deterministically, then promote the first writable non-removable
// storage (including StorageType::Undefined internal flash) ahead of removable cards.
pub(super) fn order_storages<T>(rows: &mut [T], info: impl Fn(&T) -> &StorageInfo) {
    if rows.iter().all(|r| info(r).wpd_object_id.is_some()) {
        rows.sort_by(|a, b| info(a).wpd_object_id.cmp(&info(b).wpd_object_id));
    } else {
        rows.sort_by_key(|r| info(r).id.0);
    }
    let any_writable = rows.iter().any(|r| info(r).is_writable);
    let is_removable = |s: &StorageInfo| {
        matches!(
            s.storage_type,
            StorageType::RemovableRam | StorageType::RemovableRom
        )
    };
    let is_preferred = |s: &StorageInfo| (!any_writable || s.is_writable) && !is_removable(s);
    if rows.first().is_some_and(|r| !is_preferred(info(r))) {
        if let Some(index) = rows.iter().position(|r| is_preferred(info(r))) {
            rows.swap(0, index);
        } else if any_writable
            && rows.first().is_some_and(|r| !info(r).is_writable)
            && let Some(index) = rows.iter().position(|r| info(r).is_writable)
        {
            rows.swap(0, index);
        }
    }
}
fn stamp_identity(info: &mut Value, device: &DeviceInfo, storage: &StorageInfo) {
    if info["device_store_uuid"].as_str().is_none_or(str::is_empty) {
        info["device_store_uuid"] = json!(uuid::Uuid::new_v4().to_string());
    }
    if info["device_name"].as_str().is_none_or(str::is_empty) {
        info["device_name"] = json!(super::history::friendly_name(device));
    }
    if storage.wpd_object_id.is_some() || !cfg!(windows) || info["mtp_prefix"].is_null() {
        info["mtp_prefix"] = json!(format!("mtp:::{}:::", storage_key(storage)));
    }
}

pub(super) fn ignored(path: &[String], volume: &str, kindle: bool, settings: &Value) -> bool {
    let path: Vec<_> = path.iter().map(|s| s.to_lowercase()).collect();
    if kindle && path.last().is_some_and(|s| s.ends_with(".sdr")) {
        return true;
    }
    if let Some(excluded) = settings["ignored_folders"][volume].as_array() {
        let here = path.join("/");
        return excluded
            .iter()
            .filter_map(Value::as_str)
            .any(|s| crate::normalize_lpath(s).trim_matches('/').to_lowercase() == here);
    }
    let Some(first) = path.first().map(String::as_str) else {
        return false;
    };
    match first {
        "alarms"
        | "dcim"
        | "movies"
        | "music"
        | "notifications"
        | "screenshots"
        | "pictures"
        | "ringtones"
        | "samsung"
        | "sony"
        | "htc"
        | "bluetooth"
        | "fonts"
        | "games"
        | "lost.dir"
        | "video"
        | "whatsapp"
        | "image"
        | "com.zinio.mobile.android.reader" => true,
        "system" => !kindle || path.get(1).is_some_and(|s| s != "thumbnails"),
        "android" => {
            path.get(1).is_some_and(|s| s != "data")
                || path.get(2).is_some_and(|s| s != "com.amazon.kindle")
        }
        s => s.starts_with('.') && !matches!(s, ".notebooks" | ".tolino"),
    }
}

pub(super) async fn transfer(
    storage: &Storage,
    handle: ObjectHandle,
    size: u64,
    out: &mut impl Write,
) -> io::Result<()> {
    let mut stream = storage
        .download(handle, ByteRange::Full)
        .await
        .map_err(io::Error::other)?;
    let mut count = 0;
    while let Some(bytes) = stream.next_chunk().await {
        let bytes = bytes.map_err(io::Error::other)?;
        out.write_all(&bytes)?;
        count += bytes.len() as u64;
    }
    if count != size {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "MTP object changed during download",
        ));
    }
    Ok(())
}

async fn json_file(
    storage: &Storage,
    parent: Option<ObjectHandle>,
    name: &str,
) -> io::Result<Value> {
    let Some(obj) = super::named_object(storage, parent, name).await? else {
        return Ok(Value::Null);
    };
    let mut bytes = Vec::with_capacity(usize::try_from(obj.size).unwrap_or(0).min(1024 * 1024));
    transfer(storage, obj.handle, obj.size, &mut bytes).await?;
    let slice = crate::folder::strip_utf8_bom(&bytes);
    if slice.iter().all(u8::is_ascii_whitespace) {
        return Ok(Value::Null);
    }
    match serde_json::from_slice(slice) {
        Ok(value) => Ok(value),
        Err(error) if error.is_io() => Err(io::Error::other(error)),
        Err(_) => Ok(Value::Null),
    }
}

impl Reader {
    pub(super) fn operation(&self) -> io::Result<std::sync::MutexGuard<'_, ()>> {
        self.catalogue
            .operation
            .lock()
            .map_err(|_| io::Error::other("MTP session was interrupted"))
    }
    pub fn catalogue(&self, volume: u64) -> io::Result<Vec<CatalogueBook>> {
        let saved = self
            .catalogue
            .books
            .lock()
            .map_err(|_| io::Error::other("MTP catalogue session was interrupted"))?
            .get(&volume)
            .cloned();
        match saved {
            Some(books) => Ok(books),
            None => self.refresh_catalogue(volume),
        }
    }

    /// Return already-cached catalogue books for `volume` without triggering a
    /// recursive MTP walk on cache miss.
    pub fn cached_catalogue(&self, volume: u64) -> Vec<CatalogueBook> {
        self.catalogue
            .books
            .lock()
            .ok()
            .and_then(|books| books.get(&volume).cloned())
            .unwrap_or_default()
    }
    async fn cache_parent(&self, storage: &Storage) -> io::Result<Option<ObjectHandle>> {
        let name = match (self.vendor, self.product) {
            (0x2080, _) => "NOOK",
            (0x2207, 0x31 | 0x11 | 0x07 | 0x17) => {
                for name in ["Document", "Documents"] {
                    let folder =
                        kindle::directory_from(storage, None, &[name.into()], false).await?;
                    if folder.is_some() {
                        return Ok(folder);
                    }
                }
                "Document"
            }
            _ => return Ok(None),
        };
        kindle::directory_from(storage, None, &[name.into()], storage.info().is_writable).await
    }

    // Read the current volume's catalogue only when an object already exists.
    pub(super) async fn check_replacement(
        &self,
        storage: &Storage,
        path: &str,
        incoming: Option<&str>,
        size: u64,
    ) -> io::Result<()> {
        let parent = self.cache_parent(storage).await?;
        let rows = json_file(storage, parent, "metadata.calibre").await?;
        let target_norm = crate::normalize_lpath(path);
        let mut matches = rows.as_array().into_iter().flatten().filter(|row| {
            row["lpath"]
                .as_str()
                .is_some_and(|p| crate::normalize_lpath(p).eq_ignore_ascii_case(&target_norm))
        });
        let existing = matches
            .next()
            .filter(|row| row["size"].as_u64().is_none_or(|n| n == size))
            .and_then(|row| row["uuid"].as_str())
            .filter(|_| matches.next().is_none());
        crate::require_same_book(path, incoming, existing)
    }

    async fn put_catalogue_file(
        &self,
        storage: &Storage,
        parent: Option<ObjectHandle>,
        name: &str,
        bytes: Vec<u8>,
    ) -> io::Result<()> {
        kindle::put_bytes(storage, parent, name, bytes, self.device.supports_rename()).await
    }
    pub fn storage_name(&self, volume: u64) -> Option<String> {
        self.catalogue.names.lock().ok()?.get(&volume).cloned()
    }

    pub(super) async fn writable_storages(&self) -> io::Result<Vec<Storage>> {
        let mut storages = self.device.storages().await.map_err(io::Error::other)?;
        storages.retain(|s| s.info().is_writable);
        order_storages(&mut storages, Storage::info);
        Ok(storages)
    }

    async fn update_drive_info(
        &self,
        storage: &Storage,
        location: &str,
        library_uuid: Option<&str>,
        name: Option<&str>,
    ) -> io::Result<()> {
        let parent = self.cache_parent(storage).await?;
        let mut info = json_file(storage, parent, "driveinfo.calibre").await?;
        if !info.is_object() {
            info = json!({});
        }
        let volume = storage.id().0;
        if let Some(name) = name {
            info["device_name"] = json!(name);
        }
        if let Some(uuid) = library_uuid {
            info["last_library_uuid"] = json!(uuid);
        } else if info.get("last_library_uuid").is_none() {
            info["last_library_uuid"] = Value::Null;
        }
        stamp_identity(&mut info, self.device.device_info(), storage.info());
        info["location_code"] = json!(location);
        info["date_last_connected"] = json!(chrono::Utc::now().to_rfc3339());
        info["calibre_version"] = json!(crate::CALIBRE_COMPAT_VERSION);
        self.put_catalogue_file(
            storage,
            parent,
            "driveinfo.calibre",
            serde_json::to_vec(&info)?,
        )
        .await?;
        self.catalogue
            .names
            .lock()
            .map_err(|_| io::Error::other("MTP session was interrupted"))?
            .insert(
                volume,
                info["device_name"].as_str().unwrap_or_default().to_owned(),
            );
        Ok(())
    }

    pub fn rename_storage(&self, volume: u64, name: &str) -> io::Result<()> {
        if name.trim().is_empty() {
            return Err(io::Error::other("Enter a storage name"));
        }
        let _operation = self.operation()?;
        block_on(async {
            let storages = self.writable_storages().await?;
            let (storage, location) = storages
                .iter()
                .zip(["main", "A", "B"])
                .find(|(s, _)| s.id().0 == volume)
                .ok_or_else(|| io::Error::other("Reader storage is read-only or unavailable"))?;
            let library = self
                .catalogue
                .library_uuid
                .lock()
                .map_err(|_| io::Error::other("MTP session was interrupted"))?
                .clone();
            self.update_drive_info(storage, location, library.as_deref(), Some(name))
                .await
        })
    }

    pub fn connect_catalogue(&self, library_uuid: Option<&str>) -> io::Result<()> {
        self.connect_catalogue_for_library(library_uuid, None)
    }

    pub fn connect_catalogue_for_library(
        &self,
        library_uuid: Option<&str>,
        library: Option<&Path>,
    ) -> io::Result<()> {
        let _operation = self.operation()?;
        *self
            .catalogue
            .library_uuid
            .lock()
            .map_err(|_| io::Error::other("MTP session was interrupted"))? =
            library_uuid.map(str::to_owned);
        block_on(async {
            for (storage, location) in self
                .writable_storages()
                .await?
                .iter()
                .zip(["main", "A", "B"])
            {
                self.update_drive_info(storage, location, library_uuid, None)
                    .await?;
                self.sync_catalogue_with_library(storage, None, library)
                    .await?;
            }
            Ok(())
        })
    }

    pub fn update_metadata(
        &self,
        volume: u64,
        library: &Path,
        book_ids: &[i64],
    ) -> io::Result<usize> {
        if book_ids.is_empty() {
            return Ok(0);
        }
        let library = library.canonicalize()?;
        let _operation = self.operation()?;
        block_on(async {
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
            let parent = self.cache_parent(&storage).await?;
            let cache = json_file(&storage, parent, "metadata.calibre").await?;
            let Some(mut records) = cache.as_array().cloned() else {
                return Ok(0);
            };
            if records.is_empty() {
                return Ok(0);
            }
            let (updated, _) = crate::folder::apply_library_updates_to_records(
                &mut records,
                &library,
                Some(book_ids),
                false,
            )?;
            if updated > 0 {
                self.put_catalogue_file(
                    &storage,
                    parent,
                    "metadata.calibre",
                    serde_json::to_vec(&records)?,
                )
                .await?;
                let by_lpath: HashMap<String, (String, Vec<String>)> = records
                    .iter()
                    .filter_map(|row| {
                        let lpath =
                            crate::normalize_lpath(row["lpath"].as_str()?).to_ascii_lowercase();
                        let title = row["title"].as_str().unwrap_or("Unknown").to_owned();
                        let authors =
                            serde_json::from_value(row["authors"].clone()).unwrap_or_default();
                        Some((lpath, (title, authors)))
                    })
                    .collect();
                if let Some(cached_books) = self
                    .catalogue
                    .books
                    .lock()
                    .map_err(|_| io::Error::other("MTP catalogue session was interrupted"))?
                    .get_mut(&volume)
                {
                    for book in cached_books.iter_mut() {
                        let mut parts: Vec<&str> =
                            book.folders.iter().map(|(_, s)| s.as_str()).collect();
                        parts.push(&book.filename);
                        let key = parts.join("/").to_ascii_lowercase();
                        if let Some((title, authors)) = by_lpath.get(&key) {
                            book.title.clone_from(title);
                            book.authors.clone_from(authors);
                        }
                    }
                    cached_books.sort_by_cached_key(|b| b.title.to_lowercase());
                }
            }
            Ok(updated)
        })
    }
    pub fn refresh_catalogue(&self, volume: u64) -> io::Result<Vec<CatalogueBook>> {
        let _operation = self.operation()?;
        block_on(async {
            let storage = self
                .device
                .storage(StorageId(volume))
                .await
                .map_err(io::Error::other)?;
            self.sync_catalogue(&storage, None).await?;
            Ok(self
                .catalogue
                .books
                .lock()
                .map_err(|_| io::Error::other("MTP catalogue session was interrupted"))?
                .get(&volume)
                .cloned()
                .unwrap_or_default())
        })
    }

    pub(super) async fn after_transfer(
        &self,
        storage: &Storage,
        sent: Option<(&str, &TransferBook)>,
        action: &str,
    ) -> io::Result<()> {
        self.sync_catalogue(storage, sent).await.map_err(|e| {
            io::Error::other(format!(
                "Book {action}. The reader catalogue could not be updated: {e}"
            ))
        })
    }

    async fn sync_catalogue(
        &self,
        storage: &Storage,
        sent: Option<(&str, &TransferBook)>,
    ) -> io::Result<()> {
        self.sync_catalogue_with_library(storage, sent, None).await
    }

    async fn sync_catalogue_with_library(
        &self,
        storage: &Storage,
        sent: Option<(&str, &TransferBook)>,
        library: Option<&Path>,
    ) -> io::Result<()> {
        let parent = self.cache_parent(storage).await?;
        let missing_subfolder = parent.is_none()
            && matches!(
                (self.vendor, self.product),
                (0x2080, _) | (0x2207, 0x31 | 0x11 | 0x07 | 0x17)
            );
        let cache = if missing_subfolder {
            Value::Null
        } else {
            json_file(storage, parent, "metadata.calibre").await?
        };
        // Match the object lookup in kindle::directory_from and put. A reader
        // may have distinct non-ASCII paths that Unicode folding would merge.
        let mut previous = BTreeMap::new();
        for row in cache.as_array().into_iter().flatten() {
            if let Some(path) = row["lpath"].as_str() {
                // A refresh must never resolve conflicting identities by row order.
                previous
                    .entry(crate::normalize_lpath(path).to_ascii_lowercase())
                    .and_modify(|old: &mut Value| old["uuid"] = Value::Null)
                    .or_insert_with(|| row.clone());
            }
        }
        let settings = self.settings()?;
        let storage_key = storage_key(storage.info());
        let pattern = crate::device_cache::filename_pattern(settings["send_template"].as_str());
        let sent = sent.map(|(path, b)| (path.to_ascii_lowercase(), b));
        let mut dirty = false;
        let mut records = Vec::new();
        let mut books = Vec::new();
        let mut stack: Vec<Vec<(u64, String)>> = vec![vec![]];
        let mut visited = HashSet::new();
        while let Some(folders) = stack.pop() {
            let directory = folders.last().map(|(id, _)| ObjectHandle(*id));
            let names: Vec<_> = folders.iter().map(|(_, s)| s.clone()).collect();
            for obj in super::complete_listing(storage, directory).await? {
                if !filename(&obj.filename) {
                    continue;
                }
                let mut path = names.clone();
                path.push(obj.filename.clone());
                if obj.is_folder() {
                    if !ignored(&path, &storage_key, self.is_kindle(), &settings)
                        && visited.insert(obj.handle)
                    {
                        let mut children = folders.clone();
                        children.push((obj.handle.0, obj.filename));
                        stack.push(children);
                    }
                    continue;
                }
                let name = if obj.filename == "nbk"
                    && names.len() >= 2
                    && names[names.len() - 2] == ".notebooks"
                {
                    let notebook = names
                        .last()
                        .unwrap()
                        .replace("!!notebook", "")
                        .replace("!!", " ");
                    format!("Scribe {notebook} Notebook.kfx")
                } else {
                    if !super::is_ebook_filename(&obj.filename) {
                        continue;
                    }
                    obj.filename.clone()
                };
                *path.last_mut().unwrap() = name.clone();
                let lpath = path.join("/");
                let key = lpath.to_ascii_lowercase();
                let incoming = sent.as_ref().filter(|(p, _)| p == &key);
                // Ignore root-level text logs, but keep books explicitly sent there
                // so their cached identity survives a refresh and permits re-sending.
                if names.is_empty()
                    && key.ends_with(".txt")
                    && incoming.is_none()
                    && !previous.get(&key).is_some_and(|row| {
                        row["size"].as_u64() == Some(obj.size)
                            && row["uuid"].as_str().is_some_and(|id| !id.is_empty())
                    })
                {
                    continue;
                }
                let entry = Entry {
                    id: obj.handle.0,
                    name: obj.filename,
                    size: obj.size,
                    folder: false,
                };
                let mut row = previous.remove(&key).unwrap_or_else(record);
                if !row.is_object() {
                    row = record();
                }
                if let Value::Object(fields) = &mut row {
                    for (key, default) in default_fields() {
                        fields.entry(key.clone()).or_insert_with(|| default.clone());
                    }
                }
                if let Some((_, book)) = incoming {
                    row = record();
                    update(&mut row, &book.metadata);
                    row["lpath"] = json!(&lpath);
                    dirty = true;
                } else if row["size"].as_u64() != Some(obj.size) {
                    let metadata = embedded(
                        storage,
                        &entry,
                        &name,
                        &pattern,
                        self.is_kindle().then_some(directory),
                    )
                    .await?;
                    if row["size"].is_u64() {
                        // Re-scanning a changed file cannot establish its old identity.
                        row["uuid"] = Value::Null;
                        row["application_id"] = Value::Null;
                    }
                    merge_embedded(&mut row, metadata);
                    dirty = true;
                }
                row["size"] = json!(obj.size);
                if row["lpath"].as_str() != Some(lpath.as_str()) {
                    row["lpath"] = json!(lpath);
                    dirty = true;
                }
                let uuid = row["uuid"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                let application_id = uuid.as_ref().and_then(|_| row["application_id"].as_i64());
                books.push(CatalogueBook {
                    entry,
                    folders: folders.clone(),
                    filename: name,
                    title: row["title"].as_str().unwrap_or("Unknown").into(),
                    authors: serde_json::from_value(row["authors"].clone()).unwrap_or_default(),
                    uuid,
                    application_id,
                });
                records.push(row);
            }
        }
        if sent.is_none()
            && let Some(lib) = library
            && lib.join("metadata.db").is_file()
            && crate::folder::config_file("global.py.json")
                .ok()
                .and_then(|g| g["manage_device_metadata"].as_str().map(str::to_owned))
                .as_deref()
                == Some("on_connect")
        {
            let lib = lib.canonicalize()?;
            let (updated, _) =
                crate::folder::apply_library_updates_to_records(&mut records, &lib, None, true)?;
            if updated > 0 {
                dirty = true;
                for (book, row) in books.iter_mut().zip(records.iter()) {
                    book.title = row["title"].as_str().unwrap_or("Unknown").into();
                    book.authors =
                        serde_json::from_value(row["authors"].clone()).unwrap_or_default();
                }
            }
        }
        if storage.info().is_writable && (dirty || !previous.is_empty()) {
            self.put_catalogue_file(
                storage,
                parent,
                "metadata.calibre",
                serde_json::to_vec(&records)?,
            )
            .await?;
        }
        books.sort_by_cached_key(|b| b.title.to_lowercase());
        self.catalogue
            .books
            .lock()
            .map_err(|_| io::Error::other("MTP catalogue session was interrupted"))?
            .insert(storage.id().0, books);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn usb_storage_ordering_promotes_fixed_flash_after_numeric_sort() {
        let mut card = StorageInfo::default();
        card.id = StorageId(5);
        card.storage_type = StorageType::RemovableRam;
        let mut main = StorageInfo::default();
        main.id = StorageId(10);
        main.storage_type = StorageType::FixedRam;
        let mut card2 = card.clone();
        card2.id = StorageId(1);
        let mut volumes = [card, main, card2];
        order_storages(&mut volumes, |v| v);
        assert_eq!(volumes.map(|v| v.id.0), [10, 5, 1]);

        let mut ro_fixed = StorageInfo::default();
        ro_fixed.id = StorageId(1);
        ro_fixed.storage_type = StorageType::FixedRom;
        ro_fixed.is_writable = false;
        let mut rw_card = StorageInfo::default();
        rw_card.id = StorageId(2);
        rw_card.storage_type = StorageType::RemovableRam;
        rw_card.is_writable = true;
        let mut mixed = [ro_fixed, rw_card];
        order_storages(&mut mixed, |v| v);
        assert_eq!(mixed.map(|v| v.id.0), [2, 1]);
    }

    #[test]
    fn wpd_storage_ordering_and_identity_stamping() {
        let mut s_card = StorageInfo::default();
        s_card.wpd_object_id = Some("s2".into());
        s_card.storage_type = StorageType::RemovableRam;
        let mut s_main = StorageInfo::default();
        s_main.wpd_object_id = Some("s1".into());
        s_main.storage_type = StorageType::FixedRam;
        let mut volumes = vec![s_card, s_main];
        order_storages(&mut volumes, |v| v);
        assert_eq!(volumes[0].wpd_object_id.as_deref(), Some("s1"));
        assert_eq!(volumes[1].wpd_object_id.as_deref(), Some("s2"));

        let mut device = DeviceInfo::default();
        device.friendly_name = Some("Kindle Paperwhite".into());
        device.model = "Kindle".into();
        let mut info = json!({});
        stamp_identity(&mut info, &device, &volumes[0]);
        assert_eq!(info["device_name"], "Kindle Paperwhite");
        assert!(uuid::Uuid::parse_str(info["device_store_uuid"].as_str().unwrap()).is_ok());

        let mut blank = json!({"device_store_uuid": "", "device_name": ""});
        stamp_identity(&mut blank, &device, &volumes[0]);
        assert_eq!(blank["device_name"], "Kindle Paperwhite");
        assert!(uuid::Uuid::parse_str(blank["device_store_uuid"].as_str().unwrap()).is_ok());
    }

    #[test]
    fn metadata_calibre_preserves_original_case_lpath_and_upgrades_lowercased_cache() {
        use mtp_rs::virtual_device::{VirtualDeviceConfig, VirtualStorageConfig};

        let dir = tempfile::tempdir().unwrap();
        let lib = tempfile::tempdir().unwrap();
        let books_dir = dir.path().join("Books");
        std::fs::create_dir_all(books_dir.join("Ursula K Le Guin")).unwrap();
        std::fs::write(
            books_dir.join("Ursula K Le Guin/Left Hand - Ursula K Le Guin.txt"),
            b"scanned book",
        )
        .unwrap();

        let src = lib.path().join("dune.txt");
        std::fs::write(&src, b"dune messiah payload").unwrap();

        let device = block_on(
            mtp_rs::MtpDevice::builder().open_virtual(VirtualDeviceConfig {
                storages: vec![VirtualStorageConfig {
                    description: "Reader".into(),
                    capacity: 10_000_000,
                    backing_dir: dir.path().to_owned(),
                    read_only: false,
                }],
                event_poll_interval: std::time::Duration::ZERO,
                watch_backing_dirs: false,
                ..Default::default()
            }),
        )
        .unwrap();
        let reader = Reader {
            device,
            vendor: 0x1234,
            product: 0x5678,
            catalogue: Default::default(),
            cover_warning: None,
        };
        let vol = reader.volumes().unwrap()[0].id;
        let folder_id = reader
            .list(vol, None)
            .unwrap()
            .into_iter()
            .find(|e| e.name == "Books")
            .unwrap()
            .id;
        let book = TransferBook {
            file: src,
            format: "txt".into(),
            metadata: json!({
                "title": "Dune Messiah",
                "authors": ["Frank Herbert"],
                "uuid": "dune-messiah-uuid",
                "application_id": 42
            }),
            stored: Default::default(),
            template_fields: Default::default(),
            plugboards: Value::Null,
        };
        reader.send(vol, Some(folder_id), &book).unwrap();

        let cache_path = dir.path().join("metadata.calibre");
        let read_cache = || -> Vec<Value> {
            serde_json::from_slice(&std::fs::read(&cache_path).unwrap()).unwrap()
        };
        let rows = read_cache();
        let sent_lpath = "Books/Dune Messiah - Frank Herbert.txt";
        let scanned_lpath = "Books/Ursula K Le Guin/Left Hand - Ursula K Le Guin.txt";
        assert!(rows.iter().any(|r| r["lpath"] == sent_lpath), "{rows:?}");
        assert!(rows.iter().any(|r| r["lpath"] == scanned_lpath), "{rows:?}");

        // Downgrade cached lpaths to lowercase (simulating pre-9.21 cache) and verify refresh upgrades them.
        let mut downgraded = rows;
        for row in &mut downgraded {
            if let Some(p) = row["lpath"].as_str() {
                row["lpath"] = json!(p.to_ascii_lowercase());
            }
        }
        std::fs::write(&cache_path, serde_json::to_vec(&downgraded).unwrap()).unwrap();

        let refreshed = reader.refresh_catalogue(vol).unwrap();
        assert_eq!(refreshed.len(), 2);
        let upgraded = read_cache();
        let dune_row = upgraded
            .iter()
            .find(|r| r["lpath"] == sent_lpath)
            .expect("sent book lpath upgraded to original case");
        assert_eq!(dune_row["uuid"], "dune-messiah-uuid");
        assert_eq!(dune_row["application_id"], 42);
        assert!(
            upgraded.iter().any(|r| r["lpath"] == scanned_lpath),
            "{upgraded:?}"
        );

        // Case-insensitive replacement check continues to work after upgrade.
        reader.send(vol, Some(folder_id), &book).unwrap();
    }

    #[test]
    fn mtp_ignored_folders_bom_json_and_backslash_lpath_compat() {
        let settings = json!({
            "ignored_folders": {
                "vol1": ["/Download/", "Books\\Temp\\", "/System/Cache"]
            }
        });
        assert!(ignored(&["Download".into()], "vol1", false, &settings));
        assert!(ignored(
            &["Books".into(), "Temp".into()],
            "vol1",
            false,
            &settings
        ));
        assert!(ignored(
            &["System".into(), "Cache".into()],
            "vol1",
            false,
            &settings
        ));
        assert!(!ignored(&["Books".into()], "vol1", false, &settings));

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Books")).unwrap();
        let file = dir.path().join("Books/Dune.txt");
        std::fs::write(&file, b"hello dune").unwrap();
        // UTF-8 BOM-prefixed metadata.calibre with Windows backslash lpath.
        let mut cache = b"\xEF\xBB\xBF".to_vec();
        cache.extend_from_slice(
            serde_json::to_string(&json!([{
                "lpath": "Books\\Dune.txt",
                "title": "Dune",
                "authors": ["Frank Herbert"],
                "uuid": "uuid-mtp-win",
                "size": 10
            }]))
            .unwrap()
            .as_bytes(),
        );
        std::fs::write(dir.path().join("metadata.calibre"), cache).unwrap();
        std::fs::write(
            dir.path().join("driveinfo.calibre"),
            b"\xEF\xBB\xBF{\"device_name\":\"Old\",\"last_library_uuid\":\"keep-uuid\"}",
        )
        .unwrap();

        let reader = super::super::tests::virtual_reader(dir.path(), "Reader", 10_000_000, (1, 1));
        let vol = reader.volumes().unwrap()[0].id;
        let books = reader.refresh_catalogue(vol).unwrap();
        assert_eq!(books.len(), 1);
        assert_eq!(books[0].uuid.as_deref(), Some("uuid-mtp-win"));
        // Renaming without setting library_uuid preserves existing last_library_uuid.
        reader.rename_storage(vol, "Renamed").unwrap();
        let drive: Value =
            serde_json::from_slice(&std::fs::read(dir.path().join("driveinfo.calibre")).unwrap())
                .unwrap();
        assert_eq!(drive["device_name"], "Renamed");
        assert_eq!(drive["last_library_uuid"], "keep-uuid");
    }

    #[test]
    fn mtp_on_connect_and_manual_update_metadata_sync_catalogue() {
        crate::folder::run_in_isolated_config(
            "mtp::catalogue::tests::mtp_on_connect_and_manual_update_metadata_sync_catalogue",
            "BINDERY_MTP_META_SYNC_CHILD",
            |cfg| {
                let tmp = tempfile::tempdir().unwrap();
                let lib = tmp.path().join("Lib");
                let mtp_dir = tmp.path().join("MtpRoot");
                std::fs::create_dir_all(mtp_dir.join("Books")).unwrap();
                bindery_catalogue::create(&lib).unwrap();
                let src = tmp.path().join("dune.txt");
                std::fs::write(&src, b"dune text body").unwrap();
                let id = bindery_catalogue::add(
                    &lib,
                    &src,
                    &bindery_catalogue::Import {
                        title: "Dune".into(),
                        authors: vec!["Frank Herbert".into()],
                        ..Default::default()
                    },
                )
                .unwrap();

                let reader = super::super::tests::virtual_reader(
                    &mtp_dir,
                    "Reader",
                    10_000_000,
                    (0x1234, 0x5678),
                );
                let vol = reader.volumes().unwrap()[0].id;
                let folder_id = reader
                    .list(vol, None)
                    .unwrap()
                    .into_iter()
                    .find(|e| e.name == "Books")
                    .unwrap()
                    .id;
                let book = TransferBook::from_library(&lib, id, &["txt".into()]).unwrap();
                reader.send(vol, Some(folder_id), &book).unwrap();

                // Edit library metadata and verify manual update_metadata updates metadata.calibre.
                let mut edits = BTreeMap::new();
                edits.insert("title".into(), "Dune (Manual Sync)".into());
                edits.insert("publisher".into(), "Chilton".into());
                bindery_catalogue::edit(&lib, id, &edits, None).unwrap();

                assert_eq!(reader.update_metadata(vol, &lib, &[id]).unwrap(), 1);
                let rows: Vec<Value> = serde_json::from_slice(
                    &std::fs::read(mtp_dir.join("metadata.calibre")).unwrap(),
                )
                .unwrap();
                assert_eq!(rows[0]["title"], "Dune (Manual Sync)");
                assert_eq!(rows[0]["publisher"], "Chilton");

                // Edit again and verify connect_catalogue_for_library syncs in on_connect mode.
                edits.insert("title".into(), "Dune (On Connect)".into());
                bindery_catalogue::edit(&lib, id, &edits, None).unwrap();
                std::fs::write(
                    cfg.join("global.py.json"),
                    br#"{"manage_device_metadata":"on_connect"}"#,
                )
                .unwrap();

                reader
                    .connect_catalogue_for_library(Some("lib-uuid"), Some(&lib))
                    .unwrap();
                let rows: Vec<Value> = serde_json::from_slice(
                    &std::fs::read(mtp_dir.join("metadata.calibre")).unwrap(),
                )
                .unwrap();
                assert_eq!(rows[0]["title"], "Dune (On Connect)");
                let cached = reader.catalogue.books.lock().unwrap()[&vol].clone();
                assert_eq!(cached[0].title, "Dune (On Connect)");
            },
        );
    }
}
