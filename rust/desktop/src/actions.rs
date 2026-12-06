use crate::library::Library;

use std::path::Path;

pub type Result<T> = std::result::Result<T, String>;

pub fn create(dir: &Path) -> Result<Library> {
    calibre_catalogue::create(dir).map_err(|e| e.to_string())?;
    Library::open(dir)
}

pub fn set_fields(dir: &Path, id: i64, changes: &[std::ffi::OsString]) -> Result<()> {
    let mut fields = std::collections::BTreeMap::new();
    let mut cover = None;
    for change in changes {
        let (key, val) = change
            .to_str()
            .ok_or("Invalid field encoding")?
            .split_once(':')
            .ok_or("Invalid metadata change")?;
        if key == "cover" {
            cover = Some(if val.is_empty() {
                None
            } else {
                Some(std::fs::read(val).map_err(|e| e.to_string())?)
            });
        } else {
            fields.insert(key.to_owned(), val.to_owned());
        }
    }
    calibre_catalogue::edit(dir, id, &fields, cover.as_ref().map(|v| v.as_deref()))
        .map_err(|e| e.to_string())
}

pub fn convert(root: &Path, id: i64, source: &Path, destination: &Path) -> Result<()> {
    let canon_root = root.canonicalize().map_err(|e| e.to_string())?;
    let parent = destination
        .parent()
        .ok_or("Invalid output path")?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if parent.starts_with(&canon_root) {
        return Err(
            "Save the converted file outside the managed library. Use Add books to import it."
                .into(),
        );
    }
    calibre_catalogue::conversion::convert(root, id, source, destination).map_err(|e| e.to_string())
}

pub fn export_copy(root: &Path, id: i64, source: &Path, destination: &Path) -> Result<()> {
    let canon_root = root.canonicalize().map_err(|e| e.to_string())?;
    let parent = destination
        .parent()
        .ok_or("Invalid file path")?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if parent.starts_with(&canon_root) {
        return Err("Choose a destination outside the managed library.".into());
    }
    let suffix = source
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let mut builder = tempfile::Builder::new();
    let dotted = format!(".{suffix}");
    if !suffix.is_empty() {
        builder.suffix(&dotted);
    }
    let temp = builder
        .tempfile_in(parent)
        .map_err(|e| e.to_string())?
        .into_temp_path();
    std::fs::copy(source, &temp).map_err(|e| e.to_string())?;
    if calibre_catalogue::conversion::can_embed(source) {
        calibre_catalogue::conversion::embed(root, id, &temp).map_err(|e| e.to_string())?;
    }
    temp.persist(destination).map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) fn system_open_command(path: &Path) -> (&'static str, Vec<std::ffi::OsString>) {
    #[cfg(target_os = "macos")]
    {
        ("open", vec![path.as_os_str().to_owned()])
    }
    #[cfg(target_os = "windows")]
    {
        (
            "cmd",
            vec![
                "/C".into(),
                "start".into(),
                "".into(),
                path.as_os_str().to_owned(),
            ],
        )
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        ("xdg-open", vec![path.as_os_str().to_owned()])
    }
}

fn launch_system(target: std::path::PathBuf, err_prefix: &str) -> Result<()> {
    #[cfg(target_os = "windows")]
    let target = target
        .to_str()
        .and_then(|s| s.strip_prefix(r"\\?\"))
        .map(std::path::PathBuf::from)
        .unwrap_or(target);
    let (program, args) = system_open_command(&target);
    let mut cmd = std::process::Command::new(program);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("{err_prefix}: {e}"))
}

pub fn open_with_system(root: &Path, path: &Path) -> Result<()> {
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let target = path.canonicalize().map_err(|e| e.to_string())?;
    if !target.starts_with(&root) || !target.is_file() {
        return Err("Selected book file is not inside the open library.".into());
    }
    launch_system(target, "Could not open book in default reader app")
}

pub fn open_folder_with_system(root: &Path, dir: &Path) -> Result<()> {
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let target = dir.canonicalize().map_err(|e| e.to_string())?;
    if !target.starts_with(&root) || !target.is_dir() {
        return Err("Selected book folder is not inside the open library.".into());
    }
    launch_system(target, "Could not open book folder")
}
