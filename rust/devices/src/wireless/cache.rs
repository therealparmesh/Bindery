//! Reuse the last complete wireless inventory of each reader and library.
//! A missing, stale or unreadable cache always falls back to the reader.
use crate::DeviceBook;
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::{collections::HashMap, fs, io, path::PathBuf, time::Duration};
use tempfile::NamedTempFile;

#[derive(Default)]
pub(super) struct BookCache {
    device: String,
    file: Option<PathBuf>,
    pub books: HashMap<String, Value>,
}

fn directory() -> Option<PathBuf> {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let base = env("BINDERY_CACHE_DIRECTORY")
        .or_else(|| env("CALIBRE_CACHE_DIRECTORY"))
        .or_else(|| {
            if cfg!(windows) {
                env("LOCALAPPDATA").map(|p| p.join("bindery/cache"))
            } else if cfg!(target_os = "macos") {
                env("HOME").map(|p| p.join("Library/Caches/bindery"))
            } else {
                env("XDG_CACHE_HOME")
                    .or_else(|| env("HOME").map(|p| p.join(".cache")))
                    .map(|p| p.join("bindery"))
            }
        })?;
    Some(base.join("wireless"))
}

fn collection_memberships<'a>(
    updated: &'a [Value],
    collections: &'a super::peer::Collections,
) -> HashMap<&'a str, Vec<&'a str>> {
    let mut memberships: HashMap<_, Vec<&str>> = updated
        .iter()
        .filter_map(|book| book["lpath"].as_str().map(|path| (path, Vec::new())))
        .collect();
    if memberships.is_empty() {
        return memberships;
    }
    for (name, paths) in collections {
        for path in paths {
            if let Some(names) = memberships.get_mut(path.as_str()) {
                names.push(name);
            }
        }
    }
    memberships
}

pub(super) fn remember_collections_in_slice(
    inventory: &mut [Value],
    updated: &[Value],
    collections: &super::peer::Collections,
) {
    let memberships = collection_memberships(updated, collections);
    if memberships.is_empty() {
        return;
    }
    for book in inventory {
        if let Some(names) = book["lpath"]
            .as_str()
            .and_then(|path| memberships.get(path))
        {
            book["device_collections"] = serde_json::json!(names);
        }
    }
}

impl BookCache {
    pub(super) fn select(&mut self, device: &str, library: &str) {
        let key = format!(
            "{:x}",
            Sha1::digest(serde_json::to_vec(&(device, library)).unwrap_or_default())
        );
        if self.device == key {
            return;
        }
        self.device = key;
        self.books.clear();
        self.file = directory().map(|d| d.join(format!("{}.json", self.device)));
        let Some(file) = self.file.as_ref() else {
            return;
        };
        if let Ok(m) = fs::symlink_metadata(file)
            && m.file_type().is_file()
            && m.len() <= 128 * 1024 * 1024
            && m.modified()
                .and_then(|t| t.elapsed().map_err(io::Error::other))
                .is_ok_and(|age| age <= Duration::from_secs(30 * 86400))
            && let Ok(f) = fs::File::open(file)
            && let Ok(books) = serde_json::from_reader(f)
        {
            self.books = books;
        }
    }
    pub(super) fn device_books(&self) -> Vec<DeviceBook> {
        let mut books: Vec<DeviceBook> = self
            .books
            .values()
            .filter_map(|v| DeviceBook::from_metadata(v).ok())
            .collect();
        books.sort_by(|a, b| a.path.cmp(&b.path));
        books
    }
    pub(super) fn remember_collections(
        &mut self,
        uploaded: &[Value],
        collections: &super::peer::Collections,
    ) {
        for (path, names) in collection_memberships(uploaded, collections) {
            if let Some(book) = self.books.get_mut(path) {
                book["device_collections"] = serde_json::json!(names);
            }
        }
    }

    pub(super) fn persist(&self) -> io::Result<()> {
        let Some(file) = self.file.as_ref() else {
            return Ok(());
        };
        let dir = file.parent().unwrap();
        fs::create_dir_all(dir)?;
        let mut tmp = NamedTempFile::new_in(dir)?;
        serde_json::to_writer(tmp.as_file_mut(), &self.books)?;
        tmp.as_file().sync_all()?;
        tmp.persist(file)?;
        Ok(())
    }
}
