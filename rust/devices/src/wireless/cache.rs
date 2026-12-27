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
    collections: &'a super::peer::Collections,
) -> HashMap<&'a str, Vec<&'a str>> {
    let mut memberships: HashMap<&'a str, Vec<&'a str>> = HashMap::new();
    for (name, paths) in collections {
        for path in paths {
            memberships.entry(path.as_str()).or_default().push(name);
        }
    }
    memberships
}

fn apply_collections<'a>(
    books: impl IntoIterator<Item = &'a mut Value>,
    collections: &super::peer::Collections,
) {
    let memberships = collection_memberships(collections);
    for book in books {
        if let Some(path) = book["lpath"].as_str().filter(|s| !s.is_empty()) {
            let names = memberships.get(path).map(Vec::as_slice).unwrap_or(&[]);
            book["device_collections"] = serde_json::json!(names);
        }
    }
}

pub(super) fn remember_collections_in_slice(
    inventory: &mut [Value],
    collections: &super::peer::Collections,
) {
    apply_collections(inventory.iter_mut(), collections);
}

impl BookCache {
    #[cfg(test)]
    pub(super) fn select_in_memory(&mut self, device: &str, library: &str) {
        self.device = format!(
            "{:x}",
            Sha1::digest(serde_json::to_vec(&(device, library)).unwrap_or_default())
        );
        self.books.clear();
        self.file = None;
    }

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
        let Some(file) = self.file.clone() else {
            return;
        };
        self.load_file(&file);
    }
    fn load_file(&mut self, file: &std::path::Path) {
        if let Ok(m) = fs::symlink_metadata(file)
            && m.file_type().is_file()
            && m.len() <= 128 * 1024 * 1024
            && m.modified()
                .and_then(|t| t.elapsed().map_err(io::Error::other))
                .is_ok_and(|age| age <= Duration::from_secs(30 * 86400))
            && let Ok(bytes) = fs::read(file)
            && let Ok(books) = serde_json::from_slice::<HashMap<String, Value>>(
                crate::folder::strip_utf8_bom(&bytes),
            )
        {
            self.books = books
                .into_iter()
                .map(|(path, book)| (crate::normalize_lpath(&path), book))
                .collect();
        }
    }
    pub(super) fn get(&self, path: &str) -> Option<&Value> {
        let normalized = crate::normalize_lpath(path);
        self.books.get(&normalized).or_else(|| self.books.get(path))
    }
    pub(super) fn insert(&mut self, path: &str, book: Value) -> Option<Value> {
        self.books.insert(crate::normalize_lpath(path), book)
    }
    pub(super) fn remove(&mut self, path: &str) -> Option<Value> {
        let normalized = crate::normalize_lpath(path);
        self.books
            .remove(&normalized)
            .or_else(|| self.books.remove(path))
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
    pub(super) fn remember_collections(&mut self, collections: &super::peer::Collections) {
        apply_collections(self.books.values_mut(), collections);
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn book_cache_normalizes_backslash_lpaths_on_insert_lookup_remove_and_load() {
        let mut cache = BookCache::default();
        cache.insert(
            r"Author\Sub\Book.epub",
            json!({"lpath": r"Author\Sub\Book.epub", "title": "Book", "uuid": "u1"}),
        );
        assert!(cache.books.contains_key("Author/Sub/Book.epub"));
        assert_eq!(cache.get("Author/Sub/Book.epub").unwrap()["uuid"], "u1");
        assert_eq!(cache.get(r"Author\Sub\Book.epub").unwrap()["uuid"], "u1");
        assert!(cache.remove(r"Author\Sub\Book.epub").is_some());
        assert!(cache.books.is_empty());

        let tmp = tempfile::tempdir().unwrap();
        let wireless_dir = tmp.path().join("wireless");
        fs::create_dir_all(&wireless_dir).unwrap();
        let key = format!(
            "{:x}",
            Sha1::digest(serde_json::to_vec(&("dev-1", "lib-1")).unwrap())
        );
        let file = wireless_dir.join(format!("{key}.json"));
        fs::write(
            &file,
            serde_json::to_vec(&json!({
                r"Author\Legacy.epub": {"lpath": r"Author\Legacy.epub", "title": "Legacy", "uuid": "u-leg"}
            }))
            .unwrap(),
        )
        .unwrap();

        let mut loaded = BookCache::default();
        loaded.load_file(&file);
        assert!(loaded.books.contains_key("Author/Legacy.epub"));
        assert_eq!(loaded.get("Author/Legacy.epub").unwrap()["uuid"], "u-leg");
        assert_eq!(loaded.get(r"Author\Legacy.epub").unwrap()["uuid"], "u-leg");

        // UTF-8 BOM-prefixed wireless cache file must load cleanly too.
        let bom_file = wireless_dir.join("bom.json");
        let mut bom_bytes = b"\xEF\xBB\xBF".to_vec();
        bom_bytes.extend_from_slice(
            &serde_json::to_vec(&json!({
                "Author/Bom.epub": {"lpath": "Author/Bom.epub", "title": "Bom", "uuid": "u-bom"}
            }))
            .unwrap(),
        );
        fs::write(&bom_file, bom_bytes).unwrap();
        let mut bom_cache = BookCache::default();
        bom_cache.load_file(&bom_file);
        assert_eq!(bom_cache.get("Author/Bom.epub").unwrap()["uuid"], "u-bom");
    }
}
