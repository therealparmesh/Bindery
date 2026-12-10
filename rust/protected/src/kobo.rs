//! Open the Kobo database read-only and process only locally downloaded titles.
use super::*;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::Serialize;
use std::{
    collections::HashMap,
    fs,
    io::{ErrorKind, Seek, copy},
    path::{Component, PathBuf},
};
#[derive(Clone, Debug, Serialize)]
pub struct Book {
    pub id: String,
    pub title: String,
    pub author: String,
    pub series: String,
    pub protected: bool,
    pub downloaded: bool,
}
pub struct Library {
    root: PathBuf,
    db: Connection,
    has_keys: bool,
}
impl Library {
    pub fn open(selected: &Path) -> Result<Self> {
        let selected = selected.canonicalize()?;
        let candidates = [
            "Kobo.sqlite",
            "KoboReader.sqlite",
            ".kobo/KoboReader.sqlite",
        ];
        let path = if selected.is_file() {
            selected
        } else {
            let path = candidates
                .iter()
                .map(|n| selected.join(n))
                .find(|p| p.is_file())
                .ok_or("Select a Kobo Desktop library folder or a mounted Kobo reader")?
                .canonicalize()?;
            if !path.starts_with(&selected) {
                return Err("Kobo database is outside the selected folder".into());
            }
            path
        };
        let root = path.parent().ok_or("Invalid Kobo library")?.to_owned();
        let db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF;")?;
        db.prepare("SELECT ContentID,Title,Attribution,Series FROM content LIMIT 0")?;
        let has_keys = db
            .query_row(
                "SELECT 1 FROM sqlite_schema WHERE name='content_keys' AND type='table'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .is_some();
        let library = Self { root, db, has_keys };
        library.download_directory()?;
        Ok(library)
    }
    fn download_directory(&self) -> Result<Option<PathBuf>> {
        let path = self.root.join("kepub");
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            other => other?,
        };
        let directory = path.canonicalize()?;
        if !directory.starts_with(&self.root) || !directory.is_dir() {
            return Err("Invalid Kobo book folder or folder outside the library".into());
        }
        Ok(Some(directory))
    }
    fn file(directory: Option<&Path>, id: &str) -> Result<Option<PathBuf>> {
        if !matches!(
            Path::new(id).components().collect::<Vec<_>>().as_slice(),
            [Component::Normal(_)]
        ) || id.contains(['/', '\\'])
        {
            return Err("Invalid Kobo volume identifier".into());
        }
        let Some(directory) = directory else {
            return Ok(None);
        };
        let path = directory.join(id);
        if fs::symlink_metadata(&path).is_ok_and(|s| s.is_symlink()) {
            return Err("A Kobo book points outside the library".into());
        }
        Ok(Some(path))
    }
    pub fn books(&self) -> Result<Vec<Book>> {
        let mut ids = HashSet::new();
        if self.has_keys {
            let mut s = self
                .db
                .prepare("SELECT DISTINCT volumeid FROM content_keys WHERE volumeid IS NOT NULL")?;
            for id in s.query_map([], |r| r.get::<_, String>(0))? {
                ids.insert(id?);
            }
        }
        let protected = ids.clone();
        let directory = self.download_directory()?;
        if let Some(directory) = &directory {
            for entry in fs::read_dir(directory)? {
                let entry = entry?;
                if entry.file_type()?.is_file()
                    && let Some(id) = entry.file_name().to_str()
                {
                    ids.insert(id.into());
                }
            }
        }
        let mut s = self
            .db
            .prepare("SELECT Title,Attribution,Series FROM content WHERE ContentID=?1 LIMIT 1")?;
        let mut books = Vec::new();
        for id in ids {
            let Ok(file) = Self::file(directory.as_deref(), &id) else {
                continue;
            };
            if let Some((title, author, series)) = s
                .query_row([&id], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    ))
                })
                .optional()?
            {
                books.push(Book {
                    protected: protected.contains(&id),
                    downloaded: file.is_some_and(|p| p.is_file()),
                    id,
                    title,
                    author,
                    series,
                })
            }
        }
        books.sort_by(|a, b| a.title.cmp(&b.title).then(a.id.cmp(&b.id)));
        Ok(books)
    }
    pub fn prepare(&self, id: &str, key_file: Option<&Path>) -> Result<TempPath> {
        let directory = self.download_directory()?;
        let file =
            Self::file(directory.as_deref(), id)?.ok_or("This Kobo title is not downloaded")?;
        let mut keys = HashMap::new();
        if self.has_keys {
            let mut stmt = self
                .db
                .prepare("SELECT elementid, elementkey FROM content_keys WHERE volumeid=?1")?;
            for row in stmt.query_map([id], |r| {
                let encoded = r.get_ref(1)?.as_bytes()?.to_vec();
                Ok((r.get::<_, String>(0)?, encoded))
            })? {
                let (name, wrapped) = row?;
                keys.insert(name, decode64(&wrapped)?);
            }
        }
        let mut zip = ZipArchive::new(File::open(&file)?)?;
        if keys.is_empty() {
            super::adobe::check_clear_manifest(&mut zip)?;
            xml(&mut zip, "META-INF/container.xml")?;
            let mut source = zip.into_inner();
            source.rewind()?;
            let mut temp = temporary(".epub")?;
            copy(&mut source, temp.as_file_mut())?;
            temp.as_file().sync_all()?;
            return Ok(temp.into_temp_path());
        }
        let key =
            key_bytes(key_file.ok_or("Choose the exported Kobo account key for this title")?)?;
        let wrapping = Zeroizing::new(parse_key(&key)?);
        for k in keys.values_mut() {
            aes_blocks(&wrapping, k, None)?;
            if k.len() != 16 {
                return Err("Invalid Kobo page key".into());
            }
        }
        let names = keys.keys().cloned().collect();
        rewrite(zip, &names, |name, mut data| {
            aes_blocks(&keys[name], &mut data, None)?;
            unpad(&mut data)?;
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".xhtml") || lower.ends_with(".html") {
                let bom = data.starts_with(&[0xff, 0xfe]) || data.starts_with(&[0xfe, 0xff]);
                if !bom
                    && !std::str::from_utf8(&data).is_ok_and(|s| {
                        s.trim_start_matches('\u{feff}')
                            .trim_start()
                            .starts_with('<')
                    })
                {
                    return Err("The Kobo key did not produce a readable chapter".into());
                }
            } else if (lower.ends_with(".jpg") || lower.ends_with(".jpeg"))
                && !data.starts_with(&[0xff, 0xd8])
            {
                return Err("The Kobo key did not produce a JPEG".into());
            }
            Ok(Some(data))
        })
    }
}
fn parse_key(raw: &[u8]) -> Result<Vec<u8>> {
    if raw.len() == 16 {
        return Ok(raw.to_vec());
    }
    if let Ok(s) = std::str::from_utf8(raw) {
        let s = s.trim();
        if s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit()) {
            return (0..32)
                .step_by(2)
                .map(|i| Ok(u8::from_str_radix(&s[i..i + 2], 16)?))
                .collect();
        }
    }
    decode64(raw).ok().filter(|k| k.len() == 16).ok_or_else(|| {
        "Choose a 16-byte Kobo account key in raw, hexadecimal or base64 format".into()
    })
}
