//! MTP storage and object handles stay tied to a selected device session.
use crate::{EXTENSIONS, TransferBook, folder};
mod catalogue;
mod kindle;
mod metadata;
pub use catalogue::CatalogueBook;
use futures_lite::future::block_on;
use mtp_rs::{ByteRange, MtpDevice, ObjectHandle, StorageId};
use std::{
    io::{self, Write},
    path::Path,
};
use tempfile::NamedTempFile;

#[derive(Clone)]
pub struct ReaderInfo {
    pub location: u64,
    pub label: String,
}

pub fn readers() -> io::Result<Vec<ReaderInfo>> {
    Ok(MtpDevice::list_devices()
        .map_err(io::Error::other)?
        .into_iter()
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
        let descriptor = MtpDevice::list_devices()
            .map_err(io::Error::other)?
            .into_iter()
            .find(|d| d.location_id == location)
            .ok_or_else(|| io::Error::other("MTP reader disconnected"))?;
        let mut last_err = None;
        let mut opened = None;
        for attempt in 0..3u64 {
            match block_on(MtpDevice::open_by_location(location)) {
                Ok(dev) => {
                    opened = Some(dev);
                    break;
                }
                Err(e) => {
                    last_err = Some(e);
                    if attempt < 2 {
                        std::thread::sleep(std::time::Duration::from_millis(150 * (attempt + 1)));
                    }
                }
            }
        }
        let mut device = Self {
            device: opened.ok_or_else(|| io::Error::other(last_err.expect("MTP open error")))?,
            vendor: descriptor.vendor_id,
            product: descriptor.product_id,
            catalogue: Default::default(),
            cover_warning: None,
        };
        if let Err(e) = device.restore_covers() {
            device.cover_warning = Some(format!(
                "Connected. Some cached Kindle covers could not be restored: {e}"
            ));
        }
        Ok(device)
    }
    pub fn is_kindle(&self) -> bool {
        self.vendor == 0x1949
    }
    fn settings(&self) -> io::Result<serde_json::Value> {
        let prefs = folder::config_file("mtp_devices.json")?;
        let mut settings =
            prefs[format!("device-{}", self.device.device_info().serial_number)].clone();
        let generic_formats = &["epub", "azw3", "mobi", "pdf"][..];
        let generic_paths = &[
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
        ][..];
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
            ("send_to", paths, generic_paths),
        ] {
            if settings[key].is_null() {
                settings[key] = model
                    .map(|s| serde_json::json!(s))
                    .or_else(|| prefs.get(key).cloned())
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
        metadata::library_fields(root, id, &mut book, self.is_kindle())?;
        Ok(book)
    }
    pub fn formats(&self) -> io::Result<Vec<String>> {
        serde_json::from_value(self.settings()?["format_map"].clone()).map_err(io::Error::other)
    }
    pub fn send_default(&self, volume: u64, book: &TransferBook) -> io::Result<()> {
        let settings = self.settings()?;
        if !self
            .formats()?
            .iter()
            .any(|s| s.eq_ignore_ascii_case(&book.format))
        {
            return Err(io::Error::other(
                "The reader does not accept this library format",
            ));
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
            let payload_len = book.file.metadata()?.len();
            let free = storage.info().free_space;
            if free > 0 && payload_len > free {
                return Err(io::Error::other(
                    "There is insufficient free space on reader storage",
                ));
            }
            let (path, meta) = kindle::send(
                &storage,
                book,
                &settings,
                self.is_kindle(),
                self.device.supports_rename(),
            )
            .await?;
            let mut sent_book = book.clone();
            sent_book.metadata = meta;
            self.after_transfer(&storage, Some((&path.join("/"), &sent_book)), "sent")
                .await
        })
    }
    pub fn restore_covers(&self) -> io::Result<()> {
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
                                    "system" | "amazon-cover-bug" | ".notebooks"
                                )));
                    }
                    Path::new(&r.filename)
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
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
            let mut path = Vec::new();
            let mut ancestor = parent.map(ObjectHandle);
            let mut seen = std::collections::HashSet::new();
            while let Some(handle) = ancestor {
                if !seen.insert(handle) {
                    return Err(io::Error::other("Cycle in MTP folder parents"));
                }
                let info = storage
                    .get_object_info(handle)
                    .await
                    .map_err(io::Error::other)?;
                path.push(info.filename);
                ancestor = (info.parent != ObjectHandle::ROOT).then_some(info.parent);
            }
            path.reverse();
            let settings = self.settings()?;
            let prepared = book.prepared_for("MTP_DEVICE")?;
            let payload_len = prepared.path.metadata()?.len();
            let free = storage.info().free_space;
            if free > 0 && payload_len > free {
                return Err(io::Error::other(
                    "There is insufficient free space on reader storage",
                ));
            }
            let template = settings["send_template"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("{title} - {authors}");
            let rel = book.relative_name(template, template.contains('/'))?;
            let parts: Vec<String> = rel
                .split('/')
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            let (name, subdirs) = parts
                .split_last()
                .ok_or_else(|| io::Error::other("Invalid MTP book name"))?;
            let target_parent =
                kindle::directory_from(&storage, parent.map(ObjectHandle), subdirs, true).await?;
            kindle::put_file(
                &storage,
                target_parent,
                name,
                &prepared.path,
                false,
                self.device.supports_rename(),
            )
            .await?;
            path.extend(subdirs.iter().cloned());
            path.push(name.clone());
            let mut sent_book = book.clone();
            sent_book.metadata = prepared.metadata;
            self.after_transfer(&storage, Some((&path.join("/"), &sent_book)), "sent")
                .await
        })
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
            if self.is_kindle() {
                let stem = entry
                    .name
                    .rsplit_once('.')
                    .map(|(s, _)| s)
                    .unwrap_or(&entry.name);
                let sdr_name = format!("{stem}.sdr");
                if let Some(sdr) = rows
                    .iter()
                    .find(|r| r.is_folder() && r.filename.eq_ignore_ascii_case(&sdr_name))
                {
                    let _ = storage.delete(sdr.handle).await;
                }
                let path = folders
                    .iter()
                    .map(|(_, name)| name.as_str())
                    .chain(std::iter::once(entry.name.as_str()))
                    .collect::<Vec<_>>()
                    .join("/");
                kindle::remove_cover(&storage, &path).await.map_err(|e| {
                    io::Error::other(format!(
                        "Book removed. Kindle cover cleanup was incomplete: {e}"
                    ))
                })?;
            }
            self.after_transfer(&storage, None, "removed").await
        })
    }
    pub fn download(&self, volume: u64, entry: &Entry, path: &Path) -> io::Result<()> {
        block_on(async {
            let storage = self
                .device
                .storage(StorageId(volume))
                .await
                .map_err(io::Error::other)?;
            let mut transfer = storage
                .download(ObjectHandle(entry.id), ByteRange::Full)
                .await
                .map_err(io::Error::other)?;
            let mut tmp = NamedTempFile::new_in(
                path.parent()
                    .ok_or_else(|| io::Error::other("Select a destination file"))?,
            )?;
            let mut size = 0;
            while let Some(bytes) = transfer.next_chunk().await {
                let bytes = bytes.map_err(io::Error::other)?;
                tmp.write_all(&bytes)?;
                size += bytes.len() as u64;
            }
            if size != entry.size {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "MTP book size changed during transfer",
                ));
            }
            tmp.as_file().sync_all()?;
            tmp.persist(path)?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mtp_rs::virtual_device::{VirtualDeviceConfig, VirtualStorageConfig};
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
        device.connect_catalogue(Some("one")).unwrap();
        let vols = device.volumes().unwrap();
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
        }
        assert_eq!(writable, 3);
    }
    #[test]
    fn virtual_reader_upload_list_and_download() {
        let dir = tempfile::tempdir().unwrap();
        let library = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("Books")).unwrap();
        let device = block_on(MtpDevice::builder().open_virtual(VirtualDeviceConfig {
            storages: vec![VirtualStorageConfig {
                description: "Reader".into(),
                capacity: 100_000_000,
                backing_dir: dir.path().to_owned(),
                read_only: false,
            }],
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
            metadata: serde_json::json!({"title":"MTP fixture","author_sort":"A","authors":["Author"]}),
        };
        dev.send(volume, parent, &book).unwrap();
        assert_eq!(
            dev.send(volume, parent, &book).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        let entry = dev.list(volume, parent).unwrap().remove(0);
        let output = library.path().join("received.txt");
        dev.download(volume, &entry, &output).unwrap();
        assert_eq!(std::fs::read(output).unwrap(), data);
        let folders = [(folder_id, "Books".to_string())];
        let mut stale = entry.clone();
        stale.size += 1;
        assert!(dev.remove(volume, &folders, &stale).is_err());
        dev.remove(volume, &folders, &entry).unwrap();
        assert!(dev.list(volume, parent).unwrap().is_empty());
    }

    #[test]
    fn virtual_reader_send_creates_template_subdirs_and_scans_kfx() {
        let child = "BINDERY_MTP_SUBDIRS_KFX_CHILD";
        if std::env::var_os(child).is_none() {
            let cfg = tempfile::tempdir().unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "mtp::tests::virtual_reader_send_creates_template_subdirs_and_scans_kfx",
                    "--nocapture",
                ])
                .env(child, "1")
                .env("BINDERY_CONFIG_DIRECTORY", cfg.path())
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let cfg = std::path::PathBuf::from(std::env::var_os("BINDERY_CONFIG_DIRECTORY").unwrap());
        std::fs::write(
            cfg.join("mtp_devices.json"),
            serde_json::to_vec(&serde_json::json!({
                "send_template": "{author_sort}/{title} - {authors}"
            }))
            .unwrap(),
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let library = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("Books")).unwrap();
        // Place a KFX file in Books to verify MTP catalogue KFX metadata path runs cleanly
        std::fs::write(dir.path().join("Books/Dune - Frank Herbert.kfx"), b"stub").unwrap();
        let device = block_on(MtpDevice::builder().open_virtual(VirtualDeviceConfig {
            storages: vec![VirtualStorageConfig {
                description: "Reader".into(),
                capacity: 100_000_000,
                backing_dir: dir.path().to_owned(),
                read_only: false,
            }],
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
        let volume = dev.volumes().unwrap().remove(0).id;
        let folder_id = dev.list(volume, None).unwrap()[0].id;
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
        dev.send(volume, Some(folder_id), &book).unwrap();
        assert!(
            dir.path()
                .join("Books/Herbert, Frank/Subdir Book - Frank Herbert.txt")
                .is_file()
        );
        let books = dev.refresh_catalogue(volume).unwrap();
        assert!(
            books
                .iter()
                .any(|b| b.title == "Dune" && b.authors == ["Frank Herbert"])
        );
    }
}
