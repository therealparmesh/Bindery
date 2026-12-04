use crate::library::Library;
use calibre_compat::command;
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Command,
};

pub type Result<T> = std::result::Result<T, String>;

pub fn checked(cmd: &mut Command) -> Result<String> {
    let program = Path::new(cmd.get_program())
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let out = cmd
        .output()
        .map_err(|e| format!("Could not start {program}: {e}"))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    if program == "calibredb"
        && String::from_utf8_lossy(&out.stderr).contains("Another calibre program")
    {
        return Err("Another calibre window or server has the library open for changes. Close it and try again, or make the change in the open library window.".into());
    }
    Err(format!(
        "{program} exited with {}. {} {}",
        out.status,
        String::from_utf8_lossy(&out.stderr).trim(),
        String::from_utf8_lossy(&out.stdout).trim()
    ))
}

pub fn database(library: &Path, action: &str) -> Result<Command> {
    let mut cmd = command("calibredb").map_err(|e| e.to_string())?;
    cmd.arg(action).arg("--with-library").arg(library);
    Ok(cmd)
}

pub fn create(dir: &Path) -> Result<Library> {
    if dir.read_dir().map_err(|e| e.to_string())?.next().is_some() {
        return Err("Choose an empty directory for a new library.".into());
    }
    checked(&mut database(dir, "list")?)?;
    Library::open(dir)
}

pub fn import(dir: &Path, files: &[PathBuf]) -> Result<String> {
    checked(database(dir, "add")?.arg("--").args(files))
}

pub fn set_fields(dir: &Path, id: i64, changes: &[std::ffi::OsString]) -> Result<()> {
    let mut cmd = database(dir, "set_metadata")?;
    cmd.arg(id.to_string());
    for change in changes {
        cmd.arg("--field").arg(change);
    }
    checked(&mut cmd).map(|_| ())
}

pub fn convert(root: &Path, source: &Path, destination: &Path) -> Result<()> {
    let ext = destination
        .extension()
        .and_then(OsStr::to_str)
        .filter(|e| !e.is_empty())
        .ok_or("Choose an output filename with a format extension.")?;
    let parent = destination
        .parent()
        .ok_or("Invalid output path")?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if parent.starts_with(root) {
        return Err(
            "Save the converted file outside the managed library. Use Add books to import it."
                .into(),
        );
    }
    let scratch = tempfile::Builder::new()
        .prefix(".calibre-convert-")
        .tempdir_in(parent)
        .map_err(|e| e.to_string())?;
    let output = scratch.path().join(format!("output.{ext}"));
    checked(
        command("ebook-convert")
            .map_err(|e| e.to_string())?
            .arg(source)
            .arg(&output),
    )?;
    std::fs::rename(output, destination).map_err(|e| format!("Could not save conversion: {e}"))
}

pub fn launch(tool: &str, args: &[&OsStr]) -> Result<()> {
    let mut child = command(tool)
        .map_err(|e| e.to_string())?
        .args(args)
        .spawn()
        .map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

pub fn export_copy(root: &Path, source: &Path, destination: &Path) -> Result<()> {
    use std::io::{Write, copy};
    let parent = destination
        .parent()
        .ok_or("Invalid file path")?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if parent.starts_with(root) {
        return Err("Choose a destination outside the managed library.".into());
    }
    let mut input = std::fs::File::open(source).map_err(|e| e.to_string())?;
    let mut out = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    copy(&mut input, &mut out).map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())?;
    out.persist(destination).map_err(|e| e.to_string())?;
    Ok(())
}
