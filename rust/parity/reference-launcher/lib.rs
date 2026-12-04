//! Locate a calibre entry point without changing the caller's configuration or library.
use std::env;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Public tools for the distribution with built-in functionality only.
pub const COMMANDS: &[&str] = &[
    "calibre",
    "calibre-complete",
    "calibre-server",
    "calibre-smtp",
    "calibredb",
    "ebook-convert",
    "ebook-device",
    "ebook-meta",
    "fetch-ebook-metadata",
    "lrf2lrs",
    "lrs2lrf",
    "markdown-calibre",
];

fn executable_in(dir: &Path, name: &str) -> Option<PathBuf> {
    let file = dir.join(format!("{name}{}", env::consts::EXE_SUFFIX));
    file.is_file()
        .then(|| std::path::absolute(file).ok())
        .flatten()
}

/// An explicit CALIBRE_BIN_DIR is authoritative, including when an executable is missing.
pub fn command(name: &str) -> io::Result<Command> {
    if name != "calibre-debug" && !COMMANDS.contains(&name) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("unknown calibre tool '{name}'"),
        ));
    }
    let explicit = env::var_os("CALIBRE_BIN_DIR");
    let resources = bundle_resources();
    if explicit.is_none()
        && let Some(dir) = &resources
        && let Some(file) = executable_in(&dir.join("calibre.app/Contents/MacOS"), name)
    {
        return builtin_command(file, resources.as_deref());
    }
    let dirs = if let Some(ref dir) = explicit {
        if dir.is_empty() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "CALIBRE_BIN_DIR is empty",
            ));
        }
        vec![PathBuf::from(dir)]
    } else {
        let mut dirs: Vec<_> = env::var_os("PATH")
            .into_iter()
            .flat_map(|path| env::split_paths(&path).collect::<Vec<_>>())
            .collect();
        #[cfg(target_os = "macos")]
        dirs.push(PathBuf::from("/Applications/calibre.app/Contents/MacOS"));
        #[cfg(target_os = "windows")]
        for var in ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(dir) = env::var_os(var) {
                dirs.push(PathBuf::from(dir).join("Calibre2"));
            }
        }
        #[cfg(target_os = "linux")]
        dirs.push(PathBuf::from("/opt/calibre"));
        dirs
    };
    let file = dirs.iter()
        .find_map(|dir| executable_in(dir, name))
        .ok_or_else(|| io::Error::new(ErrorKind::NotFound, match explicit {
            Some(dir) => format!("could not find {name} in {}", Path::new(&dir).display()),
            None => format!("could not find {name}. Install calibre or set CALIBRE_BIN_DIR to its executable directory"),
        }))?;
    builtin_command(file, resources.as_deref())
}

fn bundle_resources() -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let exe = env::current_exe().ok()?;
    let contents = exe.parent()?.parent()?;
    (contents.file_name()? == "Contents").then(|| contents.join("Resources"))
}

fn builtin_command(file: PathBuf, resources: Option<&Path>) -> io::Result<Command> {
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../src");
    let source = env::var_os("CALIBRE_DEVELOP_FROM")
        .map(PathBuf::from)
        .or_else(|| {
            resources
                .map(|r| r.join("calibre-src"))
                .filter(|p| p.is_dir())
        })
        .unwrap_or(checkout);
    let policy = std::fs::read_to_string(source.join("calibre/customize/ui.py"))?;
    if !policy.contains("CALIBRE_RUNE_BUILTINS_ONLY") {
        return Err(io::Error::new(
            ErrorKind::NotFound,
            "could not find the calibre-rune runtime sources. Set CALIBRE_DEVELOP_FROM to this port's src directory",
        ));
    }
    require_baseline(&file)?;
    let mut cmd = Command::new(file);
    cmd.env("CALIBRE_RUNE_BUILTINS_ONLY", "1")
        .env("CALIBRE_IGNORE_CUSTOM_PLUGINS", "1")
        .env("CALIBRE_NO_LIVE_MODULES", "1")
        .env("CALIBRE_DEVELOP_FROM", source.canonicalize()?);
    if let Some(dir) = env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_owned))
    {
        for (key, name) in [
            ("CALIBRE_PALMDOC_HELPER", "calibre-palmdoc"),
            ("CALIBRE_TEXTILE_HELPER", "calibre-textile"),
        ] {
            if env::var_os(key).is_none()
                && let Some(helper) = executable_in(&dir, name)
            {
                cmd.env(key, helper);
            }
        }
    }
    Ok(cmd)
}

// A source overlay cannot replace the embedded Python, Qt or native dependencies.
// Probe the binary with its own source code, once per runtime in this process.
fn require_baseline(executable: &Path) -> io::Result<()> {
    use std::collections::HashSet;
    use std::sync::{LazyLock, Mutex};
    static CHECKED: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Default::default);
    let bin = executable
        .parent()
        .ok_or_else(|| io::Error::other("missing calibre executable directory"))?;
    let mut checked = CHECKED
        .lock()
        .map_err(|_| io::Error::other("calibre version check interrupted"))?;
    if checked.contains(bin) {
        return Ok(());
    }
    let probe = executable_in(bin, "calibre-debug").ok_or_else(|| {
        io::Error::new(
            ErrorKind::NotFound,
            "calibre 9.20.0 runtime is incomplete (missing calibre-debug)",
        )
    })?;
    let output = Command::new(probe)
        .arg("--version")
        .env_remove("CALIBRE_DEVELOP_FROM")
        .env("CALIBRE_IGNORE_CUSTOM_PLUGINS", "1")
        .env("CALIBRE_RUNE_BUILTINS_ONLY", "1")
        .output()?;
    let version = String::from_utf8_lossy(&output.stdout);
    if !output.status.success()
        || !matches!(
            version
                .trim()
                .strip_prefix("calibre-debug")
                .map(|s| s.strip_prefix(".exe").unwrap_or(s)),
            Some(" (calibre 9.20)" | " (calibre 9.20.0)")
        )
    {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!(
                "calibre 9.20.0 is required, found {} in {}",
                version.trim(),
                bin.display()
            ),
        ));
    }
    checked.insert(bin.to_path_buf());
    Ok(())
}
