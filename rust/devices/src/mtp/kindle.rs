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
    if path.is_empty()
        || path.contains('\\')
        || !Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(io::Error::other("Invalid MTP destination folder"));
    }
    Ok(path
        .split('/')
        .filter(|c| !c.is_empty())
        .map(str::to_owned)
        .collect())
}
fn list(v: &Value) -> Option<Vec<String>> {
    serde_json::from_value(v.clone()).ok()
}
async fn directory(
    storage: &Storage,
    parts: &[String],
    create: bool,
) -> io::Result<Option<ObjectHandle>> {
    let mut parent = None;
    for name in parts {
        let objects = storage
            .list_objects(parent)
            .await
            .map_err(io::Error::other)?;
        if let Some(found) = objects
            .iter()
            .find(|e| e.filename.eq_ignore_ascii_case(name))
        {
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

async fn put<S>(
    storage: &Storage,
    parent: Option<ObjectHandle>,
    name: &str,
    len: u64,
    input: S,
    replace: bool,
) -> io::Result<()>
where
    S: Stream<Item = io::Result<Bytes>> + Unpin + Send,
{
    let objects = storage
        .list_objects(parent)
        .await
        .map_err(io::Error::other)?;
    let old = objects
        .iter()
        .find(|e| e.filename.eq_ignore_ascii_case(name));
    if old.is_some_and(|e| e.is_folder()) || (old.is_some() && !replace) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "An object with this name already exists in the selected reader folder",
        ));
    }
    let temp = if old.is_some() {
        format!("rune-{}.part", Uuid::new_v4())
    } else {
        name.into()
    };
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
        let backup = format!("rune-{}.backup", Uuid::new_v4());
        if let Err(e) = storage.rename(old.handle, &backup).await {
            let _ = storage.delete(new).await;
            return Err(io::Error::other(e));
        }
        if let Err(e) = storage.rename(new, name).await {
            let _ = storage.rename(old.handle, &old.filename).await;
            let _ = storage.delete(new).await;
            return Err(io::Error::other(e));
        }
        storage.delete(old.handle).await.map_err(io::Error::other)?;
    }
    Ok(())
}

pub(super) async fn put_file(
    storage: &Storage,
    parent: Option<ObjectHandle>,
    name: &str,
    path: &Path,
    replace: bool,
) -> io::Result<()> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let chunks = stream::iter(std::iter::from_fn(move || {
        let mut data = vec![0; 128 * 1024];
        match file.read(&mut data) {
            Ok(0) => None,
            Ok(n) => {
                data.truncate(n);
                Some(Ok(Bytes::from(data)))
            }
            Err(e) => Some(Err(e)),
        }
    }));
    put(storage, parent, name, len, chunks, replace).await
}
async fn put_bytes(
    storage: &Storage,
    parent: Option<ObjectHandle>,
    name: &str,
    bytes: Vec<u8>,
) -> io::Result<()> {
    put(
        storage,
        parent,
        name,
        bytes.len() as u64,
        stream::iter([Ok(Bytes::from(bytes))]),
        true,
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
        v.iter().find(|r| {
            r[0].as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(&book.format))
        })
    }) && let Some(path) = rule[1].as_str()
    {
        prefix = Some(components(path)?)
    }
    if prefix.is_none() {
        for path in list(&settings["send_to"])
            .unwrap_or_else(|| ["documents", "kindle", "books"].map(str::to_owned).into())
        {
            let parts = components(&path)?;
            if directory(storage, &parts, false).await?.is_some() {
                prefix = Some(parts);
                break;
            }
        }
    }
    let mut prefix = prefix.unwrap_or_else(|| vec!["Books".into()]);
    let template = settings["send_template"]
        .as_str()
        .unwrap_or("{title} - {authors}");
    prefix.extend(components(
        &book.relative_name(template, template.contains('/'))?,
    )?);
    Ok(prefix)
}
pub(super) async fn send(
    storage: &Storage,
    book: &TransferBook,
    settings: &Value,
    kindle: bool,
) -> io::Result<()> {
    let path = default_path(storage, book, settings).await?;
    let folded = path.iter().map(|s| s.to_lowercase()).collect::<Vec<_>>();
    let excluded = settings["ignored_folders"][storage.id().0.to_string()].as_array();
    let ignored = folded.iter().enumerate().any(|(i, d)| {
        (kindle && d.ends_with(".sdr"))
            || excluded.is_some_and(|rules| {
                rules
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|s| s.to_lowercase() == folded[..=i].join("/"))
            })
    }) || (excluded.is_none()
        && folded
            .first()
            .is_some_and(|d| d == "system" || (d.starts_with('.') && d != ".tolino")));
    if ignored {
        return Err(io::Error::other(
            "The configured MTP destination is an ignored reader folder",
        ));
    }
    let (name, parents) = path
        .split_last()
        .ok_or_else(|| io::Error::other("Missing Kindle book name"))?;
    let parent = directory(storage, parents, true).await?;
    let prepared = book.prepared()?;
    put_file(storage, parent, name, &prepared.path, true).await?;
    if !kindle {
        return Ok(());
    }
    extras(storage, book, &path, name, parents, &prepared.path)
        .await
        .map_err(|e| {
            io::Error::other(format!(
                "Book sent. Kindle cover or page-number update was incomplete: {e}"
            ))
        })
}

async fn extras(
    storage: &Storage,
    book: &TransferBook,
    path: &[String],
    name: &str,
    parents: &[String],
    prepared: &Path,
) -> io::Result<()> {
    let mobi = Mobi::read(prepared)?;
    if let Some(key) = crate::kindle::cover_for(book, mobi.as_ref())?
        && let Some(t) = covers::thumbnail(&book.file, None, 500, 75)?
    {
        let sys = directory(storage, &["system".into(), "thumbnails".into()], true).await?;
        let cache = directory(storage, &["amazon-cover-bug".into()], true).await?;
        put_bytes(storage, sys, &key, t.jpeg.clone()).await?;
        put_bytes(storage, cache, &key, t.jpeg).await?;
        let hash = format!(
            "{:x}",
            Sha1::digest(path.join("/").to_lowercase().as_bytes())
        );
        put_bytes(storage, cache, &hash, key.into_bytes()).await?;
    }
    let prefs = folder::config_file("device_drivers_KINDLE2.py.json")?;
    let opts = &prefs["extra_customization"];
    let apnx = if let Some(m) = &mobi
        && opts[0].as_bool().unwrap_or(true)
        && m.length > 0
    {
        Some(m.apnx(book, opts, true)?)
    } else {
        None
    };
    if let Some(map) = apnx {
        let stem = name.rsplit_once('.').map(|s| s.0).unwrap_or(name);
        let mut dirs = parents.to_vec();
        dirs.push(format!("{stem}.sdr"));
        let dir = directory(storage, &dirs, true).await?;
        put_bytes(storage, dir, &format!("{stem}.apnx"), map).await?;
    }
    Ok(())
}

pub(super) async fn remove_cover(storage: &Storage, path: &str) -> io::Result<()> {
    let Some(cache) = directory(storage, &["amazon-cover-bug".into()], false).await? else {
        return Ok(());
    };
    let files = storage
        .list_objects(Some(cache))
        .await
        .map_err(io::Error::other)?;
    let index_name = format!("{:x}", Sha1::digest(path.to_lowercase().as_bytes()));
    let Some(index) = files
        .iter()
        .find(|f| f.is_file() && f.filename == index_name)
    else {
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
    // Another edition can share the same cover identity. Keep its artwork.
    for other in files.iter().filter(|o| {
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
            return storage.delete(index.handle).await.map_err(io::Error::other);
        }
    }
    if let Some(sys) = directory(storage, &["system".into(), "thumbnails".into()], false).await?
        && let Some(cover) = storage
            .list_objects(Some(sys))
            .await
            .map_err(io::Error::other)?
            .iter()
            .find(|f| f.is_file() && f.filename == key)
    {
        storage
            .delete(cover.handle)
            .await
            .map_err(io::Error::other)?;
    }
    if let Some(cover) = files.iter().find(|f| f.is_file() && f.filename == key) {
        storage
            .delete(cover.handle)
            .await
            .map_err(io::Error::other)?;
    }
    storage.delete(index.handle).await.map_err(io::Error::other)
}

pub(super) async fn restore(storage: &Storage) -> io::Result<()> {
    let Some(sys) = directory(storage, &["system".into(), "thumbnails".into()], false).await?
    else {
        return Ok(());
    };
    let Some(cache) = directory(storage, &["amazon-cover-bug".into()], false).await? else {
        return Ok(());
    };
    let current = storage
        .list_objects(Some(sys))
        .await
        .map_err(io::Error::other)?;
    for known in storage
        .list_objects(Some(cache))
        .await
        .map_err(io::Error::other)?
    {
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
        put_bytes(storage, Some(sys), &known.filename, bytes).await?;
    }
    Ok(())
}
