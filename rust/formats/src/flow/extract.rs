//! Publish a complete, freshly extracted output directory after validating every entry.
use std::{
    collections::HashSet,
    fs::{self, File},
    io,
    path::{Component, Path, PathBuf},
};
use tempfile::tempdir_in;
use zip::ZipArchive;

fn canonical_destination(path: &Path) -> Result<PathBuf, String> {
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("Parent traversals are not allowed in an extraction directory".into());
    }
    let path = std::path::absolute(path).map_err(|e| e.to_string())?;
    let name = path
        .file_name()
        .ok_or("Select a named extraction directory")?;
    let parent = path.parent().ok_or("Select a named extraction directory")?;
    let mut current = PathBuf::new();
    for component in parent.components() {
        current.push(component);
        // The drive or UNC share is the user's selected filesystem root. Mapped
        // drives can be reported as links even though the path contains no link.
        if !matches!(component, Component::Normal(_)) {
            continue;
        }
        if let Ok(meta) = fs::symlink_metadata(&current)
            && meta.is_symlink()
        {
            // macOS exposes these system directory aliases in its own temp paths.
            #[cfg(target_os = "macos")]
            if [("/tmp", "/private/tmp"), ("/var", "/private/var")]
                .iter()
                .any(|(alias, real)| {
                    current == Path::new(alias)
                        && fs::canonicalize(alias).ok().as_deref() == Some(Path::new(real))
                })
            {
                continue;
            }
            return Err(format!(
                "Extraction directory crosses a symbolic link: {}",
                current.display()
            ));
        }
    }
    let dest = fs::canonicalize(parent)
        .map_err(|e| e.to_string())?
        .join(name);
    if fs::symlink_metadata(&dest).is_ok_and(|m| m.is_symlink()) {
        return Err("Refusing to replace a symbolic link with an extraction directory".into());
    }
    Ok(dest)
}

pub fn extract_book(archive: &Path, directory: &Path, input: &Path) -> Result<(), String> {
    let dest = canonical_destination(directory)?;
    let cwd = std::env::current_dir()
        .and_then(fs::canonicalize)
        .map_err(|e| e.to_string())?;
    for path in [archive, input, &cwd] {
        if fs::canonicalize(path)
            .map_err(|e| e.to_string())?
            .starts_with(&dest)
        {
            return Err(
                "The extraction directory contains the source, output or current working directory"
                    .into(),
            );
        }
    }
    let parent = dest.parent().ok_or("Missing extraction parent")?;
    let stage = tempdir_in(parent).map_err(|e| e.to_string())?;
    let mut names = HashSet::new();
    let mut zip = ZipArchive::new(File::open(archive).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
        let raw = entry.name().map_err(|e| e.to_string())?;
        let relative = Path::new(raw.trim_end_matches('/'));
        if raw.starts_with('/')
            || raw.contains(['\\', ':', '\0'])
            || raw.split('/').any(|s| matches!(s, "." | ".."))
            || !relative
                .components()
                .all(|c| matches!(c, Component::Normal(_)))
            || relative.as_os_str().is_empty()
        {
            return Err(format!("Invalid path in ebook archive: {raw}"));
        }
        if entry
            .unix_mode()
            .is_some_and(|m| !matches!(m & 0o170000, 0 | 0o100000 | 0o040000))
        {
            return Err(format!("Non-regular ebook archive entry: {raw}"));
        }
        let file = stage.path().join(relative);
        if entry.is_dir() {
            fs::create_dir_all(&file).map_err(|e| e.to_string())?;
            continue;
        }
        if !names.insert(relative.to_owned()) {
            return Err(format!("Duplicate ebook archive entry: {raw}"));
        }
        if let Some(dir) = file.parent() {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let mut out = File::create_new(&file).map_err(|e| e.to_string())?;
        io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
    }
    let backup = tempfile::Builder::new()
        .prefix(".bindery-extract-previous-")
        .tempdir_in(parent)
        .map_err(|e| e.to_string())?;
    let previous = backup.path().join("previous");
    let existing = dest.exists();
    if existing {
        fs::rename(&dest, &previous).map_err(|e| e.to_string())?;
    }
    if let Err(err) = fs::rename(stage.path(), &dest) {
        if existing && let Err(restore) = fs::rename(&previous, &dest) {
            let location = backup.keep();
            return Err(format!(
                "{err}; previous directory retained at {}: {restore}",
                location.join("previous").display()
            ));
        }
        return Err(err.to_string());
    }
    #[cfg(windows)]
    if existing {
        // Recycle the directory as one item. Recursive deletion on mapped drives
        // can follow host-side links that the Windows filesystem API hides.
        let recovery = backup.keep();
        match trash::delete(&previous) {
            Ok(()) => {
                let _ = fs::remove_dir(&recovery);
            }
            Err(err) => eprintln!(
                "Extracted the book. Previous contents retained at {} because the Recycle Bin was unavailable: {err}",
                previous.display()
            ),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};

    #[test]
    fn replaces_named_directory_only_after_validating_archive() {
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("book.epub");
        let input = root.path().join("input.txt");
        fs::write(&input, "source").unwrap();
        let dir = root.path().join("unpacked");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("previous"), "old").unwrap();
        let protect = root.path().join("outside");
        fs::write(&protect, "original").unwrap();
        {
            let mut w = ZipWriter::new(File::create(&output).unwrap());
            w.start_file("chapter.xhtml", SimpleFileOptions::default())
                .unwrap();
            w.write_all(b"hello").unwrap();
            w.add_symlink("link", "../outside", SimpleFileOptions::default())
                .unwrap();
            w.finish().unwrap();
        }
        assert!(extract_book(&output, &dir, &input).is_err());
        assert_eq!(fs::read(dir.join("previous")).unwrap(), b"old");
        assert!(!dir.join("chapter.xhtml").exists());
        assert_eq!(fs::read(&protect).unwrap(), b"original");
        assert!(extract_book(&output, root.path(), &input).is_err());
        assert!(extract_book(&output, &input, &input).is_err());
        assert!(extract_book(&output, &output, &input).is_err());
        #[cfg(unix)]
        {
            let link = root.path().join("elsewhere");
            std::os::unix::fs::symlink(&dir, &link).unwrap();
            assert!(extract_book(&output, &link, &input).is_err());
            assert!(extract_book(&output, &link.join("nested"), &input).is_err());
            assert!(!dir.join("nested").exists());
        }
    }
}
