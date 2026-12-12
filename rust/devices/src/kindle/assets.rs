//! Preserve multipart Kindle books as a single KFX-ZIP library format.
//! Copy only book assets. Annotations and device state stay on the reader.
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

pub(crate) fn is_asset(name: &str) -> bool {
    name == "voucher" || name.to_ascii_lowercase().ends_with(".kfx")
}

pub(crate) fn component(name: &str) -> io::Result<&str> {
    if matches!(name, "" | "." | "..") || name.contains([':', '/', '\\', '\0']) {
        return Err(io::Error::other("Invalid Kindle asset name"));
    }
    Ok(name)
}

pub(crate) struct Package {
    writer: ZipWriter<File>,
    path: PathBuf,
}
impl Package {
    pub(crate) fn asset<'a>(
        current: &'a mut Option<Self>,
        book: &Path,
        name: &str,
    ) -> io::Result<&'a mut ZipWriter<File>> {
        let package = match current {
            Some(package) => package,
            None => current.insert(Self::start(book)?),
        };
        let stem = book
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(|| io::Error::other("Invalid Kindle filename"))?;
        package.member(&format!("{stem}.sdr/assets/{name}"))
    }
    fn start(book: &Path) -> io::Result<Self> {
        let name = book
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| io::Error::other("Invalid Kindle book name"))?;
        let path = book.with_extension("kfx-zip");
        let mut package = Self {
            writer: ZipWriter::new(File::create_new(&path)?),
            path,
        };
        io::copy(&mut File::open(book)?, package.member(component(name)?)?)?;
        Ok(package)
    }
    fn member(&mut self, name: &str) -> io::Result<&mut ZipWriter<File>> {
        self.writer.start_file(
            name,
            SimpleFileOptions::default()
                .large_file(true)
                .compression_method(CompressionMethod::Stored),
        )?;
        Ok(&mut self.writer)
    }
    pub(crate) fn finish(self) -> io::Result<PathBuf> {
        self.writer.finish()?.sync_all()?;
        Ok(self.path)
    }
}

/// Stage a mounted reader book in a fresh import directory. For multipart
/// books the temporary single file and archive have the same lifetime.
pub fn stage_mounted(source: &Path, local: &Path) -> io::Result<PathBuf> {
    fs::copy(source, local)?;
    if !source
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("kfx"))
    {
        return Ok(local.into());
    }
    let sidecar = source.with_extension("sdr");
    let assets = sidecar.join("assets");
    for dir in [&sidecar, &assets] {
        match dir.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(local.into()),
            Ok(m) if m.is_dir() => (),
            Ok(_) => return Err(io::Error::other("Unexpected Kindle asset folder")),
            Err(e) => return Err(e),
        }
    }
    let mut package = None;
    let mut stack = vec![(assets, String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let typ = entry.file_type()?;
            let filename = entry
                .file_name()
                .into_string()
                .map_err(|_| io::Error::other("Invalid Kindle asset name"))?;
            let name = format!("{prefix}{}", component(&filename)?);
            if typ.is_dir() {
                stack.push((entry.path(), format!("{name}/")));
            } else if typ.is_file() && is_asset(&filename) {
                io::copy(
                    &mut File::open(entry.path())?,
                    Package::asset(&mut package, local, &name)?,
                )?;
            }
        }
    }
    package.map_or_else(|| Ok(local.into()), Package::finish)
}
