//! MTP Kindle model defaults, storage routing, cover index, and APNX sidecars.
use crate::{TransferBook, covers, folder, kindle::Mobi};
use bytes::Bytes;
use futures_lite::{Stream, stream};
use mtp_rs::{ByteRange, NewObjectInfo, ObjectHandle, Storage};
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::{
    fs::File,
    io::{self, Read},
    path::{Component, Path},
};
use uuid::Uuid;

fn components(path: &str) -> io::Result<Vec<String>> {
    let normalized = path.replace('\\', "/");
    let trimmed = normalized.trim_matches('/');
    if trimmed.is_empty()
        || trimmed.split('/').any(|c| matches!(c, "." | ".."))
        || !Path::new(trimmed)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(io::Error::other("Invalid MTP destination folder"));
    }
    Ok(trimmed
        .split('/')
        .filter(|c| !c.is_empty())
        .map(str::to_owned)
        .collect())
}
fn list(v: &Value) -> Option<Vec<String>> {
    serde_json::from_value(v.clone()).ok()
}
pub(super) async fn directory_from(
    storage: &Storage,
    mut parent: Option<ObjectHandle>,
    parts: &[String],
    create: bool,
) -> io::Result<Option<ObjectHandle>> {
    for name in parts {
        if let Some(found) = super::named_object(storage, parent, name).await? {
            if !found.is_folder() {
                return Err(io::Error::other("The MTP destination is not a folder"));
            }
            parent = Some(found.handle)
        } else if create {
            parent = Some(
                storage
                    .create_folder(parent, name)
                    .await
                    .map_err(io::Error::other)?,
            )
        } else {
            return Ok(None);
        }
    }
    Ok(parent)
}

struct BookTarget<'a> {
    reader: &'a super::Reader,
    path: &'a str,
    uuid: Option<&'a str>,
}

fn file_chunks(mut file: File) -> impl Stream<Item = io::Result<Bytes>> + Unpin + Send {
    stream::iter(std::iter::from_fn(move || {
        let mut data = vec![0; 128 * 1024];
        match file.read(&mut data) {
            Ok(0) => None,
            Ok(n) => {
                data.truncate(n);
                Some(Ok(Bytes::from(data)))
            }
            Err(e) => Some(Err(e)),
        }
    }))
}

async fn replace_without_rename<F, S>(
    storage: &Storage,
    parent: Option<ObjectHandle>,
    old: &mtp_rs::mtp::ObjectInfo,
    name: &str,
    len: u64,
    open: &F,
) -> io::Result<()>
where
    F: Fn() -> io::Result<S>,
    S: Stream<Item = io::Result<Bytes>> + Unpin + Send,
{
    let input = open()?;
    let mut backup = tempfile::NamedTempFile::new()?;
    super::catalogue::transfer(storage, old.handle, old.size, backup.as_file_mut()).await?;
    backup.as_file().sync_all()?;
    // Open the restore stream while the original is still on the reader.
    // A local open failure after deletion could discard the only copy.
    let restore_file = backup.reopen()?;
    storage.delete(old.handle).await.map_err(io::Error::other)?;
    match storage
        .upload(parent, NewObjectInfo::file(name, len), input)
        .await
    {
        Ok(_) => Ok(()),
        Err(e) => {
            if let Some(handle) = e.partial {
                let _ = storage.delete(handle).await;
            }
            if let Err(restore) = storage
                .upload(
                    parent,
                    NewObjectInfo::file(&old.filename, old.size),
                    file_chunks(restore_file),
                )
                .await
            {
                let (_, path) = backup.keep().map_err(io::Error::other)?;
                return Err(io::Error::other(format!(
                    "Could not update {name} ({e}) or restore it ({restore}). Original saved at {}",
                    path.display()
                )));
            }
            Err(io::Error::other(e.to_string()))
        }
    }
}

async fn put<F, S>(
    storage: &Storage,
    parent: Option<ObjectHandle>,
    name: &str,
    len: u64,
    open: F,
    book: Option<BookTarget<'_>>,
    supports_rename: bool,
) -> io::Result<()>
where
    F: Fn() -> io::Result<S>,
    S: Stream<Item = io::Result<Bytes>> + Unpin + Send,
{
    let existing = super::named_object(storage, parent, name).await?;
    let old = existing.as_ref();
    if old.is_some_and(|e| e.is_folder()) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "An object with this name already exists in the selected reader folder",
        ));
    }
    if let Some(old) = old
        && let Some(book) = book
    {
        book.reader
            .check_replacement(storage, book.path, book.uuid, old.size)
            .await?;
    }
    if let Some(old) = old
        && !supports_rename
    {
        return replace_without_rename(storage, parent, old, name, len, &open).await;
    }
    let temp = if old.is_some() {
        format!("bindery-{}.part", Uuid::new_v4())
    } else {
        name.into()
    };
    let input = open()?;
    let new = match storage
        .upload(parent, NewObjectInfo::file(&temp, len), input)
        .await
    {
        Ok(v) => v,
        Err(e) => {
            if let Some(handle) = e.partial {
                let _ = storage.delete(handle).await;
            }
            return Err(io::Error::other(e.to_string()));
        }
    };
    if let Some(old) = old {
        let backup = format!("bindery-{}.backup", Uuid::new_v4());
        if storage.rename(old.handle, &backup).await.is_err() {
            // Some MTP devices (including 12th-gen Kindles and Windows WPD) advertise
            // SetObjectPropValue but reject filename renames. Clean up the staged copy
            // and fall back to local-backup + delete + upload.
            let _ = storage.delete(new).await;
            return replace_without_rename(storage, parent, old, name, len, &open).await;
        }
        if let Err(e) = storage.rename(new, name).await {
            let restored = storage.rename(old.handle, &old.filename).await;
            let _ = storage.delete(new).await;
            if let Err(restore) = restored {
                return Err(io::Error::other(format!(
                    "Could not replace {name} ({e}) or restore its name ({restore}). Look for {backup} in the same folder on the reader."
                )));
            }
            return replace_without_rename(storage, parent, old, name, len, &open).await;
        }
        storage.delete(old.handle).await.map_err(io::Error::other)?;
    }
    Ok(())
}

pub(super) async fn put_book(
    reader: &super::Reader,
    storage: &Storage,
    parent: Option<ObjectHandle>,
    destination: &[String],
    path: &Path,
    uuid: Option<&str>,
) -> io::Result<()> {
    let name = destination
        .last()
        .ok_or_else(|| io::Error::other("Missing MTP book name"))?;
    let len = std::fs::metadata(path)?.len();
    let target = BookTarget {
        reader,
        path: &destination.join("/"),
        uuid,
    };
    put(
        storage,
        parent,
        name,
        len,
        || Ok(file_chunks(File::open(path)?)),
        Some(target),
        reader.device.supports_rename(),
    )
    .await
}
pub(super) async fn put_bytes(
    storage: &Storage,
    parent: Option<ObjectHandle>,
    name: &str,
    bytes: Vec<u8>,
    supports_rename: bool,
) -> io::Result<()> {
    let len = bytes.len() as u64;
    let bytes = Bytes::from(bytes);
    put(
        storage,
        parent,
        name,
        len,
        move || Ok(stream::iter([Ok(bytes.clone())])),
        None,
        supports_rename,
    )
    .await
}

pub(super) async fn default_path(
    storage: &Storage,
    book: &TransferBook,
    settings: &Value,
) -> io::Result<Vec<String>> {
    let mut prefix = None;
    if let Some(rule) = settings["rules"].as_array().and_then(|v| {
        v.iter().rev().find(|r| {
            r[0].as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(&book.format))
        })
    }) && let Some(path) = rule[1].as_str()
    {
        prefix = Some(if path.is_empty() {
            Vec::new()
        } else {
            components(path)?
        })
    }
    let send_to = list(&settings["send_to"])
        .unwrap_or_else(|| ["documents", "kindle", "books"].map(str::to_owned).into());
    if prefix.is_none() {
        for path in &send_to {
            if path.trim().is_empty() {
                continue;
            }
            let parts = components(path)?;
            if directory_from(storage, None, &parts, false)
                .await?
                .is_some()
            {
                prefix = Some(parts);
                break;
            }
        }
    }
    let mut prefix = prefix.unwrap_or_else(|| vec!["Books".into()]);
    prefix.extend(upload_parts(book, settings, &prefix)?);
    Ok(prefix)
}

/// Return the relative components below the selected MTP routing directory.
pub fn upload_parts(
    book: &TransferBook,
    settings: &Value,
    parents: &[String],
) -> io::Result<Vec<String>> {
    let prefix_len: usize =
        parents.iter().map(|p| p.chars().count()).sum::<usize>() + parents.len().saturating_sub(1);
    let budget = 230usize.saturating_sub(prefix_len);
    if budget < 8 {
        return Err(io::Error::other(
            "The configured MTP folder leaves too little room for a book filename.",
        ));
    }
    let template = settings["send_template"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("{title} - {authors}");
    let rel_parts = components(&book.upload_name(template, template.contains('/'), true, 230)?)?;
    folder::fit_path(budget, &rel_parts)
}
/// Check the full path before creating template subdirectories. An ignored
/// ancestor would make a successful upload disappear from the next listing.
pub(super) fn check_destination(
    storage: &Storage,
    path: &[String],
    kindle: bool,
    settings: &Value,
) -> io::Result<()> {
    let storage_key = super::catalogue::storage_key(storage.info());
    let ignored = (1..path.len())
        .any(|n| super::catalogue::ignored(&path[..n], &storage_key, kindle, settings));
    if ignored {
        return Err(io::Error::other(
            "The MTP destination is an ignored reader folder",
        ));
    }
    Ok(())
}

pub(super) async fn send(
    storage: &Storage,
    book: &TransferBook,
    settings: &Value,
    reader: &super::Reader,
) -> io::Result<(Vec<String>, Option<io::Error>)> {
    let kindle = reader.is_kindle();
    let path = default_path(storage, book, settings).await?;
    check_destination(storage, &path, kindle, settings)?;
    let (name, parents) = path
        .split_last()
        .ok_or_else(|| io::Error::other("Missing Kindle book name"))?;
    let prepared = book.prepared_for("MTP_DEVICE")?;
    let payload_len = prepared.path.metadata()?.len();
    reader.check_space(storage, payload_len).await?;
    let parent = directory_from(storage, None, parents, true).await?;
    put_book(
        reader,
        storage,
        parent,
        &path,
        &prepared.path,
        book.metadata["uuid"].as_str(),
    )
    .await?;
    if !kindle {
        return Ok((path, None));
    }
    let extras_err = extras(
        storage,
        book,
        &path,
        name,
        parents,
        &prepared.path,
        reader.device.supports_rename(),
    )
    .await
    .err()
    .map(|e| {
        io::Error::other(format!(
            "Book sent. Kindle cover or page-number update was incomplete: {e}"
        ))
    });
    Ok((path, extras_err))
}

async fn extras(
    storage: &Storage,
    book: &TransferBook,
    path: &[String],
    name: &str,
    parents: &[String],
    prepared: &Path,
    supports_rename: bool,
) -> io::Result<()> {
    let mobi = Mobi::read(prepared)?;
    // Thumbnail caching is optional and must not block APNX page-map upload.
    let cover_result: io::Result<()> = async {
        if let Some(key) = crate::kindle::cover_for(prepared, &book.format, mobi.as_ref())?
            && let Some(t) = covers::thumbnail(&book.file, None, 500, 75)?
        {
            let sys = directory_from(storage, None, &["system".into(), "thumbnails".into()], true)
                .await?;
            let cache = directory_from(storage, None, &["amazon-cover-bug".into()], true).await?;
            put_bytes(storage, sys, &key, t.jpeg.clone(), supports_rename).await?;
            put_bytes(storage, cache, &key, t.jpeg, supports_rename).await?;
            let hash = format!(
                "{:x}",
                Sha1::digest(path.join("/").to_lowercase().as_bytes())
            );
            // Calibre looks up the thumbnail here when removing an MTP book.
            put_bytes(storage, cache, &hash, key.into_bytes(), supports_rename).await?;
        }
        Ok(())
    }
    .await;
    let prefs = folder::config_file("device_drivers_KINDLE2.py.json")?;
    let opts = &prefs["extra_customization"];
    let overwrite_apnx = opts[4].as_bool().unwrap_or(true);
    let apnx = if let Some(m) = &mobi
        && matches!(
            book.format.to_ascii_lowercase().as_str(),
            "mobi" | "azw3" | "azw" | "prc"
        )
        && opts[0].as_bool().unwrap_or(true)
        && m.length > 0
    {
        Some(m.apnx(book, opts, prepared)?)
    } else {
        None
    };
    if let Some(map) = apnx {
        let stem = name.rsplit_once('.').map(|s| s.0).unwrap_or(name);
        let mut dirs = parents.to_vec();
        dirs.push(format!("{stem}.sdr"));
        let dir = directory_from(storage, None, &dirs, true).await?;
        let apnx_name = format!("{stem}.apnx");
        let exists = if overwrite_apnx {
            false
        } else {
            super::complete_listing(storage, dir)
                .await?
                .iter()
                .any(|o| o.is_file() && o.filename.eq_ignore_ascii_case(&apnx_name))
        };
        if !exists {
            put_bytes(storage, dir, &apnx_name, map, supports_rename).await?;
        }
    }
    cover_result
}

pub(super) async fn remove_cover(storage: &Storage, path: &str) -> io::Result<()> {
    let index_name = format!("{:x}", Sha1::digest(path.to_lowercase().as_bytes()));
    let index_dir = directory_from(storage, None, &[".bindery-cover-index".into()], false).await?;
    let cache = directory_from(storage, None, &["amazon-cover-bug".into()], false).await?;
    let mut index_files = Vec::new();
    if let Some(dir) = index_dir {
        index_files.extend(super::complete_listing(storage, Some(dir)).await?);
    }
    let cache_files = if let Some(dir) = cache {
        super::complete_listing(storage, Some(dir)).await?
    } else {
        Vec::new()
    };
    let index = cache_files
        .iter()
        .chain(index_files.iter())
        .find(|f| f.is_file() && f.filename == index_name)
        .cloned();
    let Some(index) = index else {
        return Ok(());
    };
    if index.size > 512 {
        return Err(io::Error::other("Invalid Kindle cover index size"));
    }
    let mut input = storage
        .download(index.handle, ByteRange::Full)
        .await
        .map_err(io::Error::other)?;
    let mut data = Vec::new();
    while let Some(chunk) = input.next_chunk().await {
        data.extend(chunk.map_err(io::Error::other)?);
        if data.len() as u64 > index.size {
            return Err(io::Error::other("Kindle cover index changed"));
        }
    }
    drop(input);
    let key = std::str::from_utf8(&data).map_err(io::Error::other)?;
    if data.len() as u64 != index.size
        || !key.starts_with("thumbnail_")
        || !key.ends_with("_portrait.jpg")
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return Err(io::Error::other("Invalid Kindle cover index"));
    }
    // The same path may have an older Bindery index and a Calibre index.
    // Only a different book path counts as a shared cover.
    let mut shared = false;
    for other in index_files.iter().chain(cache_files.iter()).filter(|o| {
        o.is_file()
            && o.handle != index.handle
            && o.filename.len() == 40
            && o.filename.bytes().all(|b| b.is_ascii_hexdigit())
            && o.size == index.size
    }) {
        let mut read = storage
            .download(other.handle, ByteRange::Full)
            .await
            .map_err(io::Error::other)?;
        let mut offset = 0;
        let mut matches = true;
        while let Some(chunk) = read.next_chunk().await {
            let chunk = chunk.map_err(io::Error::other)?;
            if data
                .get(offset..)
                .is_none_or(|rest| !rest.starts_with(&chunk))
            {
                matches = false;
                break;
            }
            offset += chunk.len();
        }
        drop(read);
        if matches && offset == data.len() {
            if other.filename == index_name {
                storage
                    .delete(other.handle)
                    .await
                    .map_err(io::Error::other)?;
            } else {
                shared = true;
            }
        }
    }
    if shared {
        return storage.delete(index.handle).await.map_err(io::Error::other);
    }
    if let Some(sys) = directory_from(
        storage,
        None,
        &["system".into(), "thumbnails".into()],
        false,
    )
    .await?
        && let Some(cover) = super::complete_listing(storage, Some(sys))
            .await?
            .iter()
            .find(|f| f.is_file() && f.filename == key)
    {
        storage
            .delete(cover.handle)
            .await
            .map_err(io::Error::other)?;
    }
    if let Some(cover) = cache_files
        .iter()
        .find(|f| f.is_file() && f.filename == key)
    {
        storage
            .delete(cover.handle)
            .await
            .map_err(io::Error::other)?;
    }
    storage.delete(index.handle).await.map_err(io::Error::other)
}

async fn delete_folder_recursive(storage: &Storage, root: ObjectHandle) -> io::Result<()> {
    let mut seen = std::collections::HashSet::new();
    let mut stack = vec![(root, false)];
    while let Some((handle, expanded)) = stack.pop() {
        if expanded {
            storage.delete(handle).await.map_err(io::Error::other)?;
            continue;
        }
        if !seen.insert(handle) {
            return Err(io::Error::other("Cycle in MTP sidecar folder"));
        }
        stack.push((handle, true));
        for child in super::complete_listing(storage, Some(handle)).await? {
            if child.is_folder() {
                stack.push((child.handle, false));
            } else {
                storage
                    .delete(child.handle)
                    .await
                    .map_err(io::Error::other)?;
            }
        }
    }
    Ok(())
}

/// Remove a Kindle `<stem>.sdr` sidecar folder and its contents when no other
/// sibling ebook in `parent` shares the same case-insensitive stem.
pub(super) async fn remove_sidecar(
    storage: &Storage,
    parent: Option<ObjectHandle>,
    filename: &str,
) -> io::Result<()> {
    let Some((stem, _)) = filename.rsplit_once('.').filter(|(s, _)| !s.is_empty()) else {
        return Ok(());
    };
    let lower_stem = stem.to_lowercase();
    let siblings = super::complete_listing(storage, parent).await?;
    let shared_stem = siblings.iter().any(|obj| {
        obj.is_file()
            && super::is_ebook_filename(&obj.filename)
            && obj
                .filename
                .rsplit_once('.')
                .is_some_and(|(s, _)| !s.is_empty() && s.to_lowercase() == lower_stem)
    });
    if shared_stem {
        return Ok(());
    }
    let sidecar_name = format!("{lower_stem}.sdr");
    let Some(sidecar) = siblings
        .into_iter()
        .find(|obj| obj.is_folder() && obj.filename.to_lowercase() == sidecar_name)
    else {
        return Ok(());
    };
    delete_folder_recursive(storage, sidecar.handle).await
}

pub(super) async fn restore(storage: &Storage, supports_rename: bool) -> io::Result<()> {
    let Some(sys) = directory_from(
        storage,
        None,
        &["system".into(), "thumbnails".into()],
        false,
    )
    .await?
    else {
        return Ok(());
    };
    let Some(cache) = directory_from(storage, None, &["amazon-cover-bug".into()], false).await?
    else {
        return Ok(());
    };
    let current = super::complete_listing(storage, Some(sys)).await?;
    let mut first_err: Option<io::Error> = None;
    for known in super::complete_listing(storage, Some(cache)).await? {
        if known.is_folder()
            || !known.filename.starts_with("thumbnail_")
            || !known.filename.ends_with("_portrait.jpg")
            || known.size > 16 * 1024 * 1024
        {
            continue;
        }
        if current
            .iter()
            .any(|e| e.filename == known.filename && e.size == known.size)
        {
            continue;
        }
        let step: io::Result<()> = async {
            let mut transfer = storage
                .download(known.handle, ByteRange::Full)
                .await
                .map_err(io::Error::other)?;
            let mut bytes = Vec::with_capacity(known.size as usize);
            while let Some(chunk) = transfer.next_chunk().await {
                bytes.extend(chunk.map_err(io::Error::other)?);
                if bytes.len() as u64 > known.size {
                    return Err(io::Error::other("Invalid MTP thumbnail length"));
                }
            }
            if bytes.len() as u64 != known.size {
                return Err(io::Error::other("Interrupted MTP cover restoration"));
            }
            put_bytes(storage, Some(sys), &known.filename, bytes, supports_rename).await
        }
        .await;
        if let Err(err) = step
            && first_err.is_none()
        {
            first_err = Some(err);
        }
    }
    if let Some(err) = first_err {
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mtp_rs::{
        MtpDevice,
        virtual_device::{VirtualDeviceConfig, VirtualStorageConfig},
    };

    #[test]
    fn components_rejects_dot_and_parent_segments() {
        for invalid in [
            "",
            "/",
            ".",
            "..",
            "./Books",
            "../Books",
            "Books/.",
            "Books/./",
            "Books/./Fiction",
            "Books/./.",
            "Books\\.",
            "Books\\.\\Fiction",
            "Books/../Fiction",
            "Books/..",
            "/Books/./Fiction/",
        ] {
            assert!(
                components(invalid).is_err(),
                "expected {invalid:?} to be rejected"
            );
        }
        assert_eq!(components("Books").unwrap(), ["Books"]);
        assert_eq!(components("/Books/Fiction/").unwrap(), ["Books", "Fiction"]);
        assert_eq!(
            components("Books\\.hidden\\First... Last").unwrap(),
            ["Books", ".hidden", "First... Last"]
        );
    }

    #[test]
    fn failed_replacement_preserves_the_only_copy_with_and_without_rename() {
        for supports_rename in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let file = root.path().join("metadata.calibre");
            let original = b"original catalogue";
            std::fs::write(&file, original).unwrap();
            futures_lite::future::block_on(async {
                let dev = MtpDevice::builder()
                    .open_virtual(VirtualDeviceConfig {
                        supports_rename,
                        storages: vec![VirtualStorageConfig {
                            description: "Main".into(),
                            capacity: 1_000_000,
                            backing_dir: root.path().into(),
                            read_only: false,
                        }],
                        watch_backing_dirs: false,
                        ..Default::default()
                    })
                    .await
                    .unwrap();
                let storage = dev.storages().await.unwrap().remove(0);
                let result = put(
                    &storage,
                    None,
                    "metadata.calibre",
                    20,
                    || {
                        Ok(stream::iter([
                            Ok(Bytes::from_static(b"partial")),
                            Err(io::Error::other("simulated source read failure")),
                        ]))
                    },
                    None,
                    supports_rename,
                )
                .await;
                assert!(result.is_err());
                assert_eq!(
                    std::fs::read(&file).unwrap(),
                    original,
                    "rename={supports_rename}"
                );
                assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
            });
        }
    }
}
