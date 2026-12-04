//! MTP storage and object handles stay tied to a selected device session.
use crate::{EXTENSIONS, TransferBook, folder};
mod kindle;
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
        let vendor = MtpDevice::list_devices()
            .map_err(io::Error::other)?
            .into_iter()
            .find(|d| d.location_id == location)
            .ok_or_else(|| io::Error::other("MTP reader disconnected"))?
            .vendor_id;
        let mut device = Self {
            device: block_on(MtpDevice::open_by_location(location)).map_err(io::Error::other)?,
            vendor,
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
    fn kindle_settings(&self) -> io::Result<serde_json::Value> {
        let prefs = folder::config_file("mtp_devices.json")?;
        let mut settings =
            prefs[format!("device-{}", self.device.device_info().serial_number)].clone();
        if settings["rules"].is_null() {
            settings["rules"] = prefs["rules"].clone();
        }
        if settings["send_template"].is_null() {
            settings["send_template"] = prefs["send_template"].clone();
        }
        Ok(settings)
    }
    pub fn formats(&self) -> io::Result<Vec<String>> {
        if self.is_kindle() {
            return Ok(kindle::formats(&self.kindle_settings()?));
        }
        Ok(EXTENSIONS.clone())
    }
    pub fn restore_covers(&self) -> io::Result<()> {
        if self.is_kindle() {
            block_on(async {
                for volume in self.device.storages().await.map_err(io::Error::other)? {
                    if volume.info().is_writable {
                        kindle::restore(&volume).await?
                    }
                }
                Ok::<(), io::Error>(())
            })?
        }
        Ok(())
    }
    pub fn volumes(&self) -> io::Result<Vec<Volume>> {
        Ok(block_on(self.device.storages())
            .map_err(io::Error::other)?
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
            if self.is_kindle() {
                let settings = self.kindle_settings()?;
                if !kindle::formats(&settings)
                    .iter()
                    .any(|f| book.format.eq_ignore_ascii_case(f))
                {
                    return Err(io::Error::other(
                        "This library format is not accepted by the MTP Kindle",
                    ));
                }
                return kindle::send(&storage, book, &settings).await;
            }
            let prepared = book.prepared()?;
            let name = folder::default_name(book)?;
            let name = Path::new(&name)
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| io::Error::other("Invalid MTP book name"))?;
            kindle::put_file(
                &storage,
                parent.map(ObjectHandle),
                name,
                &prepared.path,
                false,
            )
            .await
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
    #[ignore = "run tests/kindle.py to build the independent calibre fixture"]
    fn virtual_kindle_transfers_stock_books_and_sidecars() {
        let root =
            std::path::PathBuf::from(std::env::var_os("CALIBRE_MTP_KINDLE_FIXTURE").unwrap());
        let backing = root.join("mtp");
        for folder in ["documents", "books"] {
            std::fs::create_dir_all(backing.join(folder)).unwrap();
        }
        let open = || {
            let device = block_on(MtpDevice::builder().open_virtual(VirtualDeviceConfig {
                storages: vec![VirtualStorageConfig {
                    description: "Kindle".into(),
                    capacity: 100_000_000,
                    backing_dir: backing.clone(),
                    read_only: false,
                }],
                event_poll_interval: std::time::Duration::ZERO,
                watch_backing_dirs: false,
                ..Default::default()
            }))
            .unwrap();
            Reader {
                device,
                vendor: 0x1949,
                cover_warning: None,
            }
        };
        let dev = open();
        let formats = dev.formats().unwrap();
        let expected: Vec<String> =
            serde_json::from_slice(&std::fs::read(root.join("formats.json")).unwrap()).unwrap();
        assert_eq!(formats, expected);
        let volume = dev.volumes().unwrap().remove(0).id;
        let book = TransferBook::from_library(&root.join("library"), 1, &formats).unwrap();
        dev.send(volume, None, &book).unwrap();
        dev.send(volume, None, &book).unwrap();
        let docs = dev
            .list(volume, None)
            .unwrap()
            .into_iter()
            .find(|e| e.name == "documents")
            .unwrap();
        let books = dev.list(volume, Some(docs.id)).unwrap();
        assert_eq!(books.len(), 1);
        dev.download(volume, &books[0], &root.join("mtp-downloaded.mobi"))
            .unwrap();
        for id in [2, 3] {
            let kfx = TransferBook::from_library(&root.join("library"), id, &formats).unwrap();
            assert_eq!(kfx.format, "kfx");
            dev.send(volume, None, &kfx).unwrap();
        }
        drop(dev);
        let cover = std::fs::read_dir(backing.join("system/thumbnails"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        std::fs::write(&cover, b"firmware replacement").unwrap();
        let dev = open();
        dev.restore_covers().unwrap();
        assert_eq!(
            std::fs::read(&cover).unwrap(),
            std::fs::read(
                backing
                    .join("amazon-cover-bug")
                    .join(cover.file_name().unwrap())
            )
            .unwrap()
        );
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
            cover_warning: None,
        };
        let volume = dev.volumes().unwrap().remove(0).id;
        let parent = Some(dev.list(volume, None).unwrap()[0].id);
        let source = library.path().join("fixture.txt");
        let data = (0..400_000).map(|i| (i % 251) as u8).collect::<Vec<_>>();
        std::fs::write(&source, &data).unwrap();
        let book = TransferBook {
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
    }
}
