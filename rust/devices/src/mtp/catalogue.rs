//! The two calibre files live on the reader, separately on each writable storage.
use super::{
    Entry, Reader, kindle,
    metadata::{embedded, filename, merge_embedded, record, update},
};
use crate::{EXTENSIONS, TransferBook};
use futures_lite::future::block_on;
use mtp_rs::{ByteRange, ObjectHandle, Storage, StorageId};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::File,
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
}
#[derive(Default)]
pub(super) struct Session {
    pub(super) operation: Mutex<()>,
    books: Mutex<HashMap<u64, Vec<CatalogueBook>>>,
    names: Mutex<HashMap<u64, String>>,
}
pub(super) type Catalogues = Arc<Session>;

pub(super) fn ignored(path: &[String], volume: u64, kindle: bool, settings: &Value) -> bool {
    let path: Vec<_> = path.iter().map(|s| s.to_lowercase()).collect();
    if kindle && path.last().is_some_and(|s| s.ends_with(".sdr")) {
        return true;
    }
    if let Some(excluded) = settings["ignored_folders"][volume.to_string()].as_array() {
        let here = path.join("/");
        return excluded
            .iter()
            .filter_map(Value::as_str)
            .any(|s| s.to_lowercase() == here);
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
    out: &mut File,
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
    let rows = storage
        .list_objects(parent)
        .await
        .map_err(io::Error::other)?;
    let Some(obj) = rows.iter().find(|r| r.filename.eq_ignore_ascii_case(name)) else {
        return Ok(Value::Null);
    };
    let mut file = tempfile::tempfile()?;
    transfer(storage, obj.handle, obj.size, &mut file).await?;
    std::io::Seek::rewind(&mut file)?;
    match serde_json::from_reader(file) {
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
    async fn cache_parent(&self, storage: &Storage) -> io::Result<Option<ObjectHandle>> {
        let name = match (self.vendor, self.product) {
            (0x2080, _) => "NOOK",
            (0x2207, 0x31 | 0x11 | 0x07 | 0x17) => {
                for name in ["Document", "Documents"] {
                    let folder = kindle::directory(storage, &[name.into()], false).await?;
                    if folder.is_some() {
                        return Ok(folder);
                    }
                }
                "Document"
            }
            _ => return Ok(None),
        };
        kindle::directory(storage, &[name.into()], storage.info().is_writable).await
    }

    async fn put_catalogue_file(
        &self,
        storage: &Storage,
        parent: Option<ObjectHandle>,
        name: &str,
        bytes: Vec<u8>,
    ) -> io::Result<()> {
        if self.device.supports_rename() {
            return kindle::put_bytes(storage, parent, name, bytes).await;
        }
        let existing = storage
            .list_objects(parent)
            .await
            .map_err(io::Error::other)?
            .into_iter()
            .find(|e| e.filename.eq_ignore_ascii_case(name));
        let Some(previous) = existing else {
            return kindle::put_bytes(storage, parent, name, bytes).await;
        };
        if !previous.is_file() {
            return Err(io::Error::other(
                "Reader catalogue name is occupied by a folder",
            ));
        }
        // Some MTP readers allow replacement only by deleting the previous object.
        // Keep a verified local copy until either the new file or the original is in place.
        let mut backup = tempfile::NamedTempFile::new()?;
        transfer(
            storage,
            previous.handle,
            previous.size,
            backup.as_file_mut(),
        )
        .await?;
        backup.as_file().sync_all()?;
        storage
            .delete(previous.handle)
            .await
            .map_err(io::Error::other)?;
        if let Err(update) = kindle::put_bytes(storage, parent, name, bytes).await {
            if let Err(restore) =
                kindle::put_file(storage, parent, &previous.filename, backup.path(), false).await
            {
                let (_, path) = backup.keep().map_err(io::Error::other)?;
                return Err(io::Error::other(format!(
                    "Could not update {name} ({update}) or restore it ({restore}). Original saved at {}",
                    path.display()
                )));
            }
            return Err(update);
        }
        Ok(())
    }
    pub fn storage_name(&self, volume: u64) -> Option<String> {
        self.catalogue.names.lock().ok()?.get(&volume).cloned()
    }

    pub fn rename_storage(&self, volume: u64, name: &str) -> io::Result<()> {
        if name.trim().is_empty() {
            return Err(io::Error::other("Enter a storage name"));
        }
        let _operation = self.operation()?;
        block_on(async {
            let storage = self
                .device
                .storage(StorageId(volume))
                .await
                .map_err(io::Error::other)?;
            if !storage.info().is_writable {
                return Err(io::Error::other("Reader storage is read-only"));
            }
            let parent = self.cache_parent(&storage).await?;
            let mut info = json_file(&storage, parent, "driveinfo.calibre").await?;
            if !info.is_object() || info["device_store_uuid"].is_null() {
                return Err(io::Error::other(
                    "Reconnect the reader to load its storage identity",
                ));
            }
            info["device_name"] = json!(name);
            info["date_last_connected"] = json!(chrono::Utc::now().to_rfc3339());
            self.put_catalogue_file(
                &storage,
                parent,
                "driveinfo.calibre",
                serde_json::to_vec(&info)?,
            )
            .await?;
            self.catalogue
                .names
                .lock()
                .map_err(|_| io::Error::other("MTP session was interrupted"))?
                .insert(volume, name.to_owned());
            Ok(())
        })
    }

    pub fn connect_catalogue(&self, library_uuid: Option<&str>) -> io::Result<()> {
        let _operation = self.operation()?;
        block_on(async {
            let storages = self.device.storages().await.map_err(io::Error::other)?;
            for (storage, location) in storages
                .iter()
                .filter(|s| s.info().is_writable)
                .zip(["main", "A", "B"])
            {
                let parent = self.cache_parent(storage).await?;
                let mut info = json_file(storage, parent, "driveinfo.calibre").await?;
                if !info.is_object() {
                    info = json!({});
                }
                if info["device_store_uuid"].is_null() {
                    info["device_store_uuid"] = json!(uuid::Uuid::new_v4().to_string());
                }
                if info["device_name"].is_null() {
                    let model = &self.device.device_info().model;
                    info["device_name"] = json!(if model.is_empty() {
                        "Unknown MTP device"
                    } else {
                        model
                    });
                }
                info["location_code"] = json!(location);
                info["last_library_uuid"] = json!(library_uuid);
                info["date_last_connected"] = json!(chrono::Utc::now().to_rfc3339());
                info["calibre_version"] = json!("9.20.0");
                if !cfg!(windows) || info["mtp_prefix"].is_null() {
                    info["mtp_prefix"] = json!(format!("mtp:::{}:::", storage.id().0));
                }
                self.put_catalogue_file(
                    storage,
                    parent,
                    "driveinfo.calibre",
                    serde_json::to_vec(&info)?,
                )
                .await?;
                if let Some(name) = info["device_name"].as_str() {
                    self.catalogue
                        .names
                        .lock()
                        .map_err(|_| io::Error::other("MTP session was interrupted"))?
                        .insert(storage.id().0, name.to_owned());
                }
                self.sync_catalogue(storage, None).await?;
            }
            Ok(())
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
        let mut previous: BTreeMap<_, _> = cache
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| Some((v["lpath"].as_str()?.to_lowercase(), v.clone())))
            .collect();
        let settings = self.settings()?;
        let pattern = super::metadata::filename_pattern(settings["send_template"].as_str());
        let sent = sent.map(|(path, b)| (path.to_lowercase(), b));
        let mut dirty = false;
        let mut records = Vec::new();
        let mut books = Vec::new();
        let mut stack: Vec<Vec<(u64, String)>> = vec![vec![]];
        let mut visited = HashSet::new();
        while let Some(folders) = stack.pop() {
            let directory = folders.last().map(|(id, _)| ObjectHandle(*id));
            let names: Vec<_> = folders.iter().map(|(_, s)| s.clone()).collect();
            for obj in storage
                .list_objects(directory)
                .await
                .map_err(io::Error::other)?
            {
                if !filename(&obj.filename) {
                    continue;
                }
                let mut path = names.clone();
                path.push(obj.filename.clone());
                if obj.is_folder() {
                    if !ignored(&path, storage.id().0, self.is_kindle(), &settings)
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
                    let ext = Path::new(&obj.filename)
                        .extension()
                        .and_then(|s| s.to_str())
                        .unwrap_or("");
                    if obj.filename.starts_with("._")
                        || (names.is_empty() && ext.eq_ignore_ascii_case("txt"))
                        || !EXTENSIONS.iter().any(|s| s.eq_ignore_ascii_case(ext))
                    {
                        continue;
                    }
                    obj.filename.clone()
                };
                *path.last_mut().unwrap() = name.clone();
                let key = path.join("/").to_lowercase();
                let entry = Entry {
                    id: obj.handle.0,
                    name: obj.filename,
                    size: obj.size,
                    folder: false,
                };
                let mut row = previous.remove(&key).unwrap_or_else(record);
                if let Value::Object(fields) = &mut row {
                    for (key, default) in record().as_object().unwrap() {
                        fields.entry(key).or_insert_with(|| default.clone());
                    }
                }
                if let Some((_, book)) = sent.as_ref().filter(|(p, _)| p == &key) {
                    row = record();
                    update(&mut row, &book.metadata);
                    row["lpath"] = json!(key);
                    dirty = true;
                } else if row["size"].as_u64() != Some(obj.size) {
                    let metadata = embedded(storage, &entry, &name, &pattern).await?;
                    merge_embedded(&mut row, metadata);
                    dirty = true;
                }
                row["size"] = json!(obj.size);
                if row["lpath"].as_str().is_none_or(str::is_empty) {
                    row["lpath"] = json!(key);
                }
                books.push(CatalogueBook {
                    entry,
                    folders: folders.clone(),
                    filename: name,
                    title: row["title"].as_str().unwrap_or("Unknown").into(),
                    authors: serde_json::from_value(row["authors"].clone()).unwrap_or_default(),
                });
                records.push(row);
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
