//! Attached files live below the book's data/ directory, separately from its format slots.
use crate::{
    Result, connect,
    journal::{LibraryLock, path_inside},
};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs,
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

#[derive(Serialize, Deserialize, Debug)]
pub struct Entry {
    pub name: String,
    pub size: u64,
    pub mtime: f64,
}

/// Hold the library's existing file-operation lock while finding the book and changing its files.
pub struct BookData {
    _lock: LibraryLock,
    dir: PathBuf,
}
impl BookData {
    pub fn open(library: &Path, id: i64) -> Result<Self> {
        crate::journal::recover(library)?;
        let lock = LibraryLock::take(library)?;
        let rel: String = connect(library)?
            .query_row("SELECT path FROM books WHERE id=?", [id], |r| r.get(0))
            .optional()?
            .ok_or_else(|| format!("No book with id: {id}"))?;
        let book = path_inside(library, Path::new(&rel))?;
        let dir = book.join("data");
        if fs::symlink_metadata(&dir).is_ok_and(|m| m.is_symlink()) {
            return Err("The book data directory is a symbolic link".into());
        }
        Ok(Self { _lock: lock, dir })
    }
    pub fn list(&self) -> Result<Vec<Entry>> {
        if !self.dir.try_exists()? {
            return Ok(Vec::new());
        }
        let mut entries = vec![];
        let root = self.dir.canonicalize()?;
        scan(
            &self.dir,
            &self.dir,
            &root,
            &mut BTreeSet::new(),
            &mut entries,
        )?;
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }
    fn existing(&self, name: &str) -> Result<PathBuf> {
        let missing = || format!("No data file named: {name}");
        let simple = name.replace('\\', "/");
        for n in [name, simple.as_str()] {
            if n.is_empty()
                || n.split('/')
                    .any(|c| matches!(c, "" | "." | "..") || c.contains(':'))
            {
                continue;
            }
            let p = self.dir.join(n);
            if p.is_file() && p.canonicalize()?.starts_with(self.dir.canonicalize()?) {
                if n.contains('\\') {
                    return Err(format!(
                        "Data files with a backslash in their names are not supported: {name}"
                    )
                    .into());
                }
                return Ok(p);
            }
        }
        Err(missing().into())
    }
    fn destination(&self, name: &str) -> Result<PathBuf> {
        let normal = name.replace('\\', "/");
        let invalid = |why: &str| format!("Invalid data file name: {name} ({why})");
        let mut p = self.dir.clone();
        for c in normal.split('/') {
            if c.is_empty() || c == "." || c == ".." {
                return Err(invalid("invalid path component").into());
            }
            if c.contains(':') {
                return Err(invalid("colon not allowed in path").into());
            }
            if c.ends_with(['.', ' ']) || c.chars().any(|ch| ch < ' ' || "<>\"|?*".contains(ch)) {
                return Err(invalid("invalid character in path").into());
            }
            let base = c
                .split('.')
                .next()
                .unwrap_or("")
                .trim_end()
                .to_ascii_uppercase();
            if matches!(base.as_str(), "CON" | "PRN" | "AUX" | "CLOCK$" | "NUL")
                || ["COM", "LPT"].iter().any(|prefix| {
                    base.strip_prefix(prefix)
                        .is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit())
                })
            {
                return Err(invalid("reserved name not allowed in path").into());
            }
            p.push(c);
            if fs::symlink_metadata(&p).is_ok_and(|m| m.is_symlink())
                && !p.canonicalize().is_ok_and(|target| {
                    self.dir
                        .canonicalize()
                        .is_ok_and(|root| target.starts_with(root))
                })
            {
                return Err(invalid("path resolves to outside the data directory").into());
            }
        }
        Ok(p)
    }
    pub fn add(&self, name: &str, data: impl Read, replace: bool) -> Result<()> {
        if self.attach(name, data, replace)? {
            return Ok(());
        }
        Err(format!("Cannot add data file (it may already exist): {name}").into())
    }
    pub fn attach(&self, name: &str, mut data: impl Read, replace: bool) -> Result<bool> {
        let dest = self.destination(name)?;
        if !replace && dest.try_exists()? {
            return Ok(false);
        }
        fs::create_dir_all(dest.parent().ok_or("Missing parent directory")?)?;
        copy_to(&mut data, &dest, replace)?;
        Ok(true)
    }
    pub fn get(&self, name: &str, mut out: impl Write) -> Result<()> {
        io::copy(&mut fs::File::open(self.existing(name)?)?, &mut out)?;
        Ok(())
    }
    pub fn save(&self, name: &str, dest: &Path, replace: bool) -> Result<()> {
        let src = self.existing(name)?;
        if dest.exists() && same_file::is_same_file(&src, dest)? {
            return Err("The destination is the book data file".into());
        }
        save_to(&mut fs::File::open(src)?, dest, replace)
    }
    pub fn rename(&self, name: &str, new_name: &str, replace: bool) -> Result<()> {
        let src = self.existing(name)?;
        let dest = self.destination(new_name)?;
        if src == dest {
            return Ok(());
        }
        if dest.exists() && !replace && !same_file::is_same_file(&src, &dest)? {
            return Err(format!(
                "Cannot rename data file (the destination may already exist): {new_name}"
            )
            .into());
        }
        fs::create_dir_all(dest.parent().ok_or("Missing parent directory")?)?;
        fs::rename(&src, &dest)?;
        self.prune(&src);
        Ok(())
    }
    pub fn remove(&self, name: &str, permanent: bool) -> Result<()> {
        let path = self.existing(name)?;
        if permanent {
            fs::remove_file(&path)?
        } else {
            trash::delete(&path)?
        }
        self.prune(&path);
        Ok(())
    }
    fn prune(&self, path: &Path) {
        let mut parent = path.parent();
        while let Some(p) = parent {
            if p == self.dir || !p.starts_with(&self.dir) || fs::remove_dir(p).is_err() {
                break;
            }
            parent = p.parent();
        }
    }
}
/// Validate and finish reading a download before opening an existing output for
/// truncation. Replacing file contents preserves its ownership, mode and links.
pub fn save_to(input: &mut impl Read, dest: &Path, replace: bool) -> Result<()> {
    if dest.is_dir() {
        return Err(format!(
            "The output must be a file, not a directory: {}",
            dest.display()
        )
        .into());
    }
    if replace {
        let mut spool = tempfile::tempfile()?;
        io::copy(input, &mut spool)?;
        spool.rewind()?;
        let mut out = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(dest)?;
        io::copy(&mut spool, &mut out)?;
    } else {
        let mut out = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dest)
            .map_err(|e| {
                if e.kind() == io::ErrorKind::AlreadyExists {
                    io::Error::new(
                        e.kind(),
                        format!("The output file already exists: {}", dest.display()),
                    )
                } else {
                    e
                }
            })?;
        if let Err(e) = io::copy(input, &mut out) {
            drop(out);
            fs::remove_file(dest)?;
            return Err(e.into());
        }
    }
    Ok(())
}
fn copy_to(input: &mut impl Read, dest: &Path, replace: bool) -> Result<()> {
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    io::copy(input, &mut tmp)?;
    tmp.as_file().sync_all()?;
    if replace {
        tmp.persist(dest)?;
    } else {
        tmp.persist_noclobber(dest)?;
    }
    Ok(())
}
fn scan(
    dir: &Path,
    base: &Path,
    root: &Path,
    seen: &mut BTreeSet<PathBuf>,
    out: &mut Vec<Entry>,
) -> Result<()> {
    let current = dir.canonicalize()?;
    if !current.starts_with(root) || !seen.insert(current.clone()) {
        return Ok(());
    }
    for e in fs::read_dir(dir)? {
        let path = e?.path();
        if !path.canonicalize().is_ok_and(|p| p.starts_with(root)) {
            continue;
        }
        let stat = fs::metadata(&path)?;
        if stat.is_dir() {
            scan(&path, base, root, seen, out)?;
        } else if stat.is_file() {
            let name = path
                .strip_prefix(base)?
                .iter()
                .map(|s| s.to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            let mtime = match stat.modified()?.duration_since(UNIX_EPOCH) {
                Ok(v) => v.as_secs_f64(),
                Err(e) => -e.duration().as_secs_f64(),
            };
            out.push(Entry {
                name,
                size: stat.len(),
                mtime,
            });
        }
    }
    seen.remove(&current);
    Ok(())
}

/// Export into the same relative data/ path as calibre. Keep unrelated files in
/// an existing export and never follow a link into another destination.
pub fn export_file(dir: &Path, rel: &str, mut reader: impl Read) -> Result<()> {
    let name = rel
        .strip_prefix("data/")
        .ok_or("Invalid export data filename")?;
    if name.is_empty()
        || name.contains(['\\', ':'])
        || name.split('/').any(|p| matches!(p, "" | "." | ".."))
    {
        return Err("Invalid export data filename".into());
    }
    let dest = path_inside(dir, Path::new(rel))?;
    fs::create_dir_all(dest.parent().ok_or("Missing export directory")?)?;
    copy_to(&mut reader, &dest, true)
}
impl BookData {
    pub fn export(&self, dir: &Path) -> Result<()> {
        for item in self.list()? {
            let source = fs::File::open(self.existing(&item.name)?)?;
            export_file(dir, &format!("data/{}", item.name), source)?;
        }
        Ok(())
    }
}
