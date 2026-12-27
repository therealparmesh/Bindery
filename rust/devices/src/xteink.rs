//! Embedded driver for the XTEINK X4 stock firmware file manager.
//! The X4 Pro uses the separate SmartDevice listener.
mod transport;
use crate::{TransferBook, folder};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;
pub use transport::{Entry, Reader, address, filename_with_ext, folder_path};
use unicase::UniCase;

const FORMATS: [&str; 2] = ["epub", "txt"];

pub fn send_formats() -> Vec<String> {
    FORMATS.into_iter().map(String::from).collect()
}

fn supported(ext: &str) -> bool {
    FORMATS.iter().any(|f| ext.eq_ignore_ascii_case(f))
}

const SETTINGS: &str = "plugins/xteink_wifi.json";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn config() -> io::Result<PathBuf> {
    bindery_catalogue::preferences::config_dir()
        .ok_or_else(|| io::Error::other("No Bindery settings directory"))
}
fn nullable_directory<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_else(|| "/".into()))
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(deserialize_with = "folder::nullable_text")]
    pub endpoint: String,
    #[serde(deserialize_with = "nullable_directory")]
    pub directory: String,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            endpoint: String::new(),
            directory: "/".into(),
        }
    }
}
impl Settings {
    pub fn load() -> io::Result<Self> {
        folder::read_json(&config()?.join(SETTINGS))
    }
    pub fn save(&self) -> io::Result<Self> {
        let endpoint = self.endpoint.trim();
        if !endpoint.is_empty() {
            address(endpoint)?;
        }
        let clean = Self {
            endpoint: endpoint.into(),
            directory: folder_path(&self.directory)?,
        };
        folder::edit_config_json(SETTINGS, |settings| {
            settings.insert("endpoint".into(), clean.endpoint.clone().into());
            settings.insert("directory".into(), clean.directory.clone().into());
            Ok(())
        })?;
        Ok(clean)
    }
}
#[derive(Debug, Clone)]
pub struct Book {
    pub path: String,
    pub title: String,
    pub authors: Vec<String>,
    pub uuid: Option<String>,
    pub size: Option<u64>,
}
impl Book {
    /// This driver never derives a database ID from a numeric filename suffix.
    /// Match UUID first, then normalized title and author (or author sort), as
    /// the original calibre DeviceManager does.
    pub fn library_id(&self, root: &Path) -> io::Result<Option<i64>> {
        use rusqlite::{OpenFlags, OptionalExtension};
        let db =
            crate::folder::open_sqlite(&root.join("metadata.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(io::Error::other)?;
        if let Some(uuid) = self
            .uuid
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return db
                .query_row(
                    "SELECT id FROM books WHERE uuid=? COLLATE NOCASE",
                    [uuid],
                    |r| r.get(0),
                )
                .optional()
                .map_err(io::Error::other);
        }
        fn clean(s: &str) -> String {
            s.to_lowercase()
                .chars()
                .filter(|c| c.is_alphanumeric())
                .collect()
        }
        let title = clean(&self.title);
        let joined = clean(&self.authors.join(" & "));
        let mut authors = vec![joined];
        authors.extend(self.authors.iter().map(|a| clean(a)));
        let mut stmt=db.prepare("SELECT b.id,b.title,b.author_sort,(SELECT group_concat(name, ' & ') FROM (SELECT a.name FROM books_authors_link l JOIN authors a ON a.id=l.author WHERE l.book=b.id ORDER BY l.id)) FROM books b ORDER BY b.id DESC").map_err(io::Error::other)?;
        let mut rows = stmt.query([]).map_err(io::Error::other)?;
        while let Some(row) = rows.next().map_err(io::Error::other)? {
            if clean(&row.get::<_, String>(1).map_err(io::Error::other)?) != title {
                continue;
            }
            let sort = row
                .get::<_, Option<String>>(2)
                .map_err(io::Error::other)?
                .unwrap_or_default();
            let names = row
                .get::<_, Option<String>>(3)
                .map_err(io::Error::other)?
                .unwrap_or_default();
            if [names, sort]
                .iter()
                .map(|s| clean(s))
                .any(|s| !s.is_empty() && authors.contains(&s))
            {
                return row.get(0).map(Some).map_err(io::Error::other);
            }
        }
        Ok(None)
    }
}
#[derive(Clone)]
pub struct Session {
    pub reader: Reader,
    catalog: PathBuf,
}
impl Session {
    pub fn open(endpoint: &str) -> io::Result<Self> {
        let reader = Reader::find(endpoint)?;
        crate::diag::record(
            "xteink",
            "open_ok",
            format_args!(
                "endpoint={} id={}",
                crate::diag::quote(endpoint),
                crate::diag::quote(&reader.identity),
            ),
        );
        let key = hex(&Sha256::digest(reader.identity.as_bytes()));
        let catalog = config()?
            .join("plugins/xteink_wifi_books")
            .join(format!("{key}.json"));
        Ok(Self { reader, catalog })
    }
    pub fn books(&self) -> io::Result<Vec<Book>> {
        self.reader.check(3)?;
        let mut cache: BTreeMap<String, Value> = folder::read_json(&self.catalog)?;
        // FAT32 can preserve different casing for any component of the path.
        // Never guess which record to use when an old catalogue has aliases.
        let mut index = HashMap::with_capacity(cache.len());
        for key in cache.keys() {
            index
                .entry(UniCase::new(key.as_str()))
                .and_modify(|v| *v = None)
                .or_insert(Some(key));
        }
        let mut dirs = vec![String::from("/")];
        let mut result = Vec::new();
        let mut seen = HashSet::new();
        while let Some(dir) = dirs.pop() {
            for e in self.reader.files(&dir)? {
                let path = transport::join(&dir, &e.name);
                if e.folder {
                    if !e.name.starts_with('.')
                        && !matches!(
                            path.to_ascii_lowercase().as_str(),
                            "/xtcache" | "/system" | "/system volume information" | "/$recycle.bin"
                        )
                    {
                        dirs.push(path)
                    }
                    continue;
                }
                if e.name.starts_with("._") {
                    continue;
                }
                let Some((stem, ext)) = e.name.rsplit_once('.') else {
                    continue;
                };
                if !supported(ext) {
                    continue;
                }
                let (title, authors) = stem.split_once(" - ").unwrap_or((stem, ""));
                let mut book = Book {
                    path: path.clone(),
                    title: title.to_owned(),
                    authors: if authors.is_empty() {
                        vec!["Unknown".into()]
                    } else {
                        authors.split(" & ").map(String::from).collect()
                    },
                    size: e.size,
                    uuid: None,
                };
                if let Some(&Some(key)) = index.get(&UniCase::new(path.as_str()))
                    && let Some(c) = cache.get(key)
                    && (e.size.is_none() || c["size"].as_u64() == e.size)
                {
                    seen.insert(key.clone());
                    if e.size.is_some()
                        && let Some(title) = c["title"].as_str()
                        && let Ok(authors) = serde_json::from_value(c["authors"].clone())
                    {
                        book.title = title.into();
                        book.authors = authors;
                        book.uuid = c["uuid"].as_str().map(str::to_owned);
                    }
                }
                result.push(book)
            }
        }
        let old = cache.len();
        cache.retain(|path, _| seen.contains(path));
        if cache.len() != old {
            folder::save_json(&self.catalog, &cache)?;
        }
        Ok(result)
    }
    pub fn send(&self, dir: &str, book: &TransferBook) -> io::Result<String> {
        if !supported(&book.format) {
            return Err(io::Error::other("Send an EPUB or TXT to this reader."));
        }
        self.reader.check(3)?;
        let prepared = book.prepared_for("XteinkCalibrePlugin")?;
        let title = prepared.metadata["title"].as_str().unwrap_or("Untitled");
        crate::diag::record(
            "xteink",
            "send_start",
            format_args!(
                "dir={} fmt={} title={}",
                crate::diag::quote(dir),
                book.format,
                crate::diag::quote(title),
            ),
        );
        let authors: Vec<String> = prepared.metadata["authors"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        let label = [title, &authors.join(" & ")]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" - ");
        let ext = book.format.to_ascii_lowercase();
        let leaf = filename_with_ext(&label, &ext);
        let dir_path = folder_path(dir)?;
        let path = transport::join(&dir_path, &leaf);
        let mut cache: BTreeMap<String, Value> = folder::read_json(&self.catalog)?;
        let mut matches = cache
            .iter()
            .filter(|(key, _)| UniCase::new(key.as_str()) == UniCase::new(path.as_str()));
        let prior = matches.next().filter(|_| matches.next().is_none());
        let (actual_dir, actual_name, size, sha256) = self.reader.upload_checked(
            dir,
            &leaf,
            &prepared.path,
            book.metadata["uuid"].as_str(),
            prior.map(|(_, row)| row),
        )?;
        let actual_path = transport::join(&actual_dir, &actual_name);
        if let Some((key, _)) = prior {
            let key = key.clone();
            cache.remove(&key);
        }
        cache.insert(
            actual_path.clone(),
            serde_json::json!({
                "title": title, "authors": authors, "uuid": prepared.metadata["uuid"],
                "size": size, "sha256": sha256,
            }),
        );
        folder::save_json(&self.catalog, &cache).map_err(|e| {
            io::Error::other(format!(
                "Sent {actual_path}, but could not save the reader catalogue. {e}"
            ))
        })?;
        crate::diag::record(
            "xteink",
            "send_ok",
            format_args!("path={} bytes={size}", crate::diag::quote(&actual_path)),
        );
        Ok(actual_path)
    }
    pub fn download(&self, remote: &str, dest: &Path) -> io::Result<()> {
        self.reader.check(3)?;
        let (dir, name) = split_file(remote)?;
        let entry = self
            .reader
            .lookup(dir, name)?
            .filter(|e| !e.folder)
            .ok_or_else(|| io::Error::other(format!("Book no longer present at {remote}.")))?;
        let actual = transport::join(dir, &entry.name);
        let mut tmp = NamedTempFile::new_in(folder::dest_parent(dest)?)?;
        self.reader.download(&actual, entry.size, &mut tmp)?;
        tmp.as_file().sync_all()?;
        tmp.persist(dest)?;
        crate::diag::record(
            "xteink",
            "download_ok",
            format_args!(
                "remote={} size={:?}",
                crate::diag::quote(&actual),
                entry.size
            ),
        );
        Ok(())
    }
    pub fn remove(&self, dir: &str, entry: &Entry) -> io::Result<()> {
        let dir = folder_path(dir)?;
        self.reader.check(3)?;
        let mut cache: BTreeMap<String, Value> = folder::read_json(&self.catalog)?;
        let path = transport::join(&dir, &entry.name);
        let old = cache.len();
        cache.retain(|p, _| {
            !Path::new(p).ancestors().any(|a| {
                a.to_str()
                    .is_some_and(|s| UniCase::new(s) == UniCase::new(path.as_str()))
            })
        });
        self.reader.delete(&dir, entry)?;
        if cache.len() != old {
            folder::save_json(&self.catalog, &cache).map_err(|e| {
                io::Error::other(format!(
                    "Removed {path}, but could not save the reader catalogue. {e}"
                ))
            })?;
        }
        crate::diag::record(
            "xteink",
            "remove_ok",
            format_args!("path={}", crate::diag::quote(&path)),
        );
        Ok(())
    }
}
pub fn split_file(path: &str) -> io::Result<(&str, &str)> {
    let (dir, name) = path
        .rsplit_once('/')
        .filter(|_| path.starts_with('/'))
        .ok_or_else(|| io::Error::other("Invalid reader file path"))?;
    if !path[1..].split('/').all(|part| {
        !matches!(part, "" | "." | "..")
            && !part.bytes().any(|b| b < 0x20 || matches!(b, b'\\' | 0x7f))
    }) {
        return Err(io::Error::other("Invalid reader file path"));
    }
    Ok((if dir.is_empty() { "/" } else { dir }, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_id_does_not_fall_back_across_mismatched_uuid() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        bindery_catalogue::create(&lib).unwrap();
        let src = dir.path().join("dune.txt");
        std::fs::write(&src, "body").unwrap();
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
        let lib_uuid: String = rusqlite::Connection::open(lib.join("metadata.db"))
            .unwrap()
            .query_row("SELECT uuid FROM books WHERE id=?", [id], |r| r.get(0))
            .unwrap();

        let matched = Book {
            path: "/Dune.txt".into(),
            title: "Different Title".into(),
            authors: vec!["Other".into()],
            uuid: Some(lib_uuid),
            size: Some(4),
        };
        assert_eq!(matched.library_id(&lib).unwrap(), Some(id));

        let other_lib = Book {
            path: "/Dune.txt".into(),
            title: "Dune".into(),
            authors: vec!["Frank Herbert".into()],
            uuid: Some("00000000-0000-0000-0000-000000000000".into()),
            size: Some(4),
        };
        assert_eq!(other_lib.library_id(&lib).unwrap(), None);

        let no_uuid = Book {
            path: "/Dune.txt".into(),
            title: "Dune".into(),
            authors: vec!["Frank Herbert".into()],
            uuid: Some("   ".into()),
            size: Some(4),
        };
        assert_eq!(no_uuid.library_id(&lib).unwrap(), Some(id));
    }

    #[test]
    fn settings_deserialize_tolerates_null_endpoint_and_directory() {
        let both_null: Settings =
            serde_json::from_str(r#"{"endpoint": null, "directory": null}"#).unwrap();
        assert_eq!(both_null.endpoint, "");
        assert_eq!(both_null.directory, "/");

        let only_endpoint_null: Settings = serde_json::from_str(r#"{"endpoint": null}"#).unwrap();
        assert_eq!(only_endpoint_null.endpoint, "");
        assert_eq!(only_endpoint_null.directory, "/");

        let only_dir_null: Settings =
            serde_json::from_str(r#"{"endpoint": "192.168.3.3", "directory": null}"#).unwrap();
        assert_eq!(only_dir_null.endpoint, "192.168.3.3");
        assert_eq!(only_dir_null.directory, "/");

        let populated: Settings =
            serde_json::from_str(r#"{"endpoint": "192.168.3.3", "directory": "/Books"}"#).unwrap();
        assert_eq!(populated.endpoint, "192.168.3.3");
        assert_eq!(populated.directory, "/Books");
    }

    fn spawn_mock_xteink(
        files: std::sync::Arc<std::sync::Mutex<BTreeMap<String, Vec<u8>>>>,
    ) -> (
        String,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        std::thread::JoinHandle<()>,
    ) {
        use std::{
            io::{Read, Write},
            net::TcpListener,
            sync::{
                Arc,
                atomic::{AtomicBool, Ordering},
            },
            time::Duration,
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let handle = std::thread::spawn(move || {
            while !stop_flag.load(Ordering::Acquire) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let header_end = loop {
                    let Ok(n) = stream.read(&mut buf) else {
                        break None;
                    };
                    if n == 0 {
                        break None;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        break Some(pos + 4);
                    }
                };
                let Some(header_end) = header_end else {
                    continue;
                };
                let header_text = String::from_utf8_lossy(&raw[..header_end]).into_owned();
                let mut lines = header_text.lines();
                let first = lines.next().unwrap_or_default();
                let mut parts = first.split_whitespace();
                let method = parts.next().unwrap_or_default();
                let target = parts.next().unwrap_or_default();
                let content_len: usize = lines
                    .find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                while raw.len() < header_end + content_len {
                    let Ok(n) = stream.read(&mut buf) else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                }
                let body = &raw[header_end..raw.len().min(header_end + content_len)];
                let (status, payload) = if method == "GET" && target == "/status" {
                    (
                        "200 OK",
                        br#"{"type":"x4","isOk":true,"id":"UNIT-X4"}"#.to_vec(),
                    )
                } else if method == "GET" && target.starts_with("/list") {
                    let list: Vec<Value> = files
                        .lock()
                        .unwrap()
                        .iter()
                        .map(|(path, data)| {
                            serde_json::json!({
                                "name": path.trim_start_matches('/'),
                                "type": "file",
                                "size": data.len(),
                            })
                        })
                        .collect();
                    ("200 OK", serde_json::to_vec(&list).unwrap())
                } else if method == "POST" && target == "/edit" {
                    let body_str = String::from_utf8_lossy(body);
                    let marker = "filename=\"";
                    let start = body_str.find(marker).unwrap() + marker.len();
                    let end = body_str[start..].find('"').unwrap() + start;
                    let remote_path = body_str[start..end].to_owned();
                    let data_start = body.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
                    let boundary_end = body
                        .windows(4)
                        .rposition(|w| w == b"\r\n--")
                        .unwrap_or(body.len());
                    files
                        .lock()
                        .unwrap()
                        .insert(remote_path, body[data_start..boundary_end].to_vec());
                    ("200 OK", b"OK".to_vec())
                } else if method == "GET" {
                    match files.lock().unwrap().get(target).cloned() {
                        Some(data) => ("200 OK", data),
                        None => ("404 Not Found", Vec::new()),
                    }
                } else {
                    ("404 Not Found", Vec::new())
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(&payload);
            }
        });
        (format!("http://{addr}"), stop, handle)
    }

    #[test]
    fn session_books_retains_metadata_without_uuid_and_upload_checked_allows_null_sha256() {
        use std::sync::{Arc, Mutex, atomic::Ordering};

        let files = Arc::new(Mutex::new(BTreeMap::from([(
            "/Legacy.txt".to_owned(),
            b"OLD".to_vec(),
        )])));
        let (url, stop, handle) = spawn_mock_xteink(files.clone());

        let reader = Reader::find(&url).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let catalog = tmp.path().join("catalog.json");
        folder::save_json(
            &catalog,
            &serde_json::json!({
                "/Legacy.txt": {
                    "title": "Cached Legacy Title",
                    "authors": ["Legacy Author"],
                    "size": 3
                }
            }),
        )
        .unwrap();
        let session = Session {
            reader: reader.clone(),
            catalog,
        };
        let books = session.books().unwrap();
        assert_eq!(books.len(), 1);
        assert_eq!(books[0].title, "Cached Legacy Title");
        assert_eq!(books[0].authors, vec!["Legacy Author"]);
        assert_eq!(books[0].uuid, None);

        let src = tmp.path().join("Legacy.txt");
        std::fs::write(&src, b"NEW CONTENT").unwrap();

        // A mismatched string sha256 still refuses overwrite.
        let mismatch = reader
            .upload_checked(
                "/",
                "Legacy.txt",
                &src,
                Some("u-legacy"),
                Some(&serde_json::json!({
                    "uuid": "u-legacy",
                    "size": 3,
                    "sha256": "0000000000000000000000000000000000000000000000000000000000000000"
                })),
            )
            .unwrap_err();
        assert_eq!(mismatch.kind(), io::ErrorKind::AlreadyExists);

        // Legacy cache entry with `"sha256": null` must allow re-upload cleanly.
        let (dir, name, size, _) = reader
            .upload_checked(
                "/",
                "Legacy.txt",
                &src,
                Some("u-legacy"),
                Some(&serde_json::json!({
                    "uuid": "u-legacy",
                    "size": 3,
                    "sha256": null
                })),
            )
            .unwrap();
        assert_eq!(dir, "/");
        assert_eq!(name, "Legacy.txt");
        assert_eq!(size, 11);
        assert_eq!(files.lock().unwrap()["/Legacy.txt"], b"NEW CONTENT");

        stop.store(true, Ordering::Release);
        handle.join().unwrap();
    }
}
