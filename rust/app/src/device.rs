//! File commands for explicitly selected mounted reader storage.
use super::{Result, flag, pop_value};
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};
const COMMANDS: &str = "info, books, df, ls, cp, mkdir, touch, cat, rm, eject, test_file";
struct Mounts {
    main: PathBuf,
    card_a: Option<PathBuf>,
    card_b: Option<PathBuf>,
}
fn volume(path: &str) -> Result<PathBuf> {
    let dir = Path::new(path).canonicalize()?;
    if !dir.is_dir() || dir.parent().is_none() || dir.join("metadata.db").is_file() {
        return Err("Choose mounted reader storage outside the library".into());
    }
    Ok(dir)
}
impl Mounts {
    fn path(&self, input: &str, allow_root: bool) -> Result<PathBuf> {
        let raw = input.strip_prefix("dev:").unwrap_or(input);
        let (root, rest) = if let Some(p) = raw.strip_prefix("carda:/") {
            (self.card_a.as_ref().ok_or("No card A mounted")?, p)
        } else if let Some(p) = raw.strip_prefix("cardb:/") {
            (self.card_b.as_ref().ok_or("No card B mounted")?, p)
        } else {
            (
                &self.main,
                raw.strip_prefix('/')
                    .ok_or("Reader paths must begin with /, carda:/ or cardb:/")?,
            )
        };
        if rest.is_empty() && !allow_root {
            return Err("A file or subfolder is required".into());
        }
        let mut path = root.clone();
        for part in Path::new(rest).components() {
            let Component::Normal(part) = part else {
                return Err("Invalid reader path".into());
            };
            path.push(part);
            match path.symlink_metadata() {
                Ok(m) if m.file_type().is_symlink() => {
                    return Err("Symbolic links cannot be followed on a reader".into());
                }
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
                _ => (),
            }
        }
        if !allow_root && path == *root {
            return Err("A file or subfolder is required".into());
        }
        Ok(path)
    }
}
fn list(path: &Path, recurse: bool, long: bool) -> Result<()> {
    let mut entries = Vec::new();
    if path.is_file() {
        entries.push(path.to_owned());
    } else {
        for e in fs::read_dir(path)? {
            entries.push(e?.path());
        }
        entries.sort();
    }
    for p in entries {
        let m = p.symlink_metadata()?;
        let name = p.file_name().unwrap_or_default().to_string_lossy();
        if long {
            println!(
                "{}\t{}\t{}",
                if m.is_dir() { "dir" } else { "file" },
                m.len(),
                name
            );
        } else {
            println!("{name}");
        }
        if recurse && m.is_dir() {
            list(&p, true, long)?;
        }
    }
    Ok(())
}
pub fn run(mut args: Vec<String>) -> Result<()> {
    if args
        .first()
        .is_some_and(|s| matches!(s.as_str(), "--help" | "-h"))
    {
        eprintln!(
            "Usage: ebook-device [options] command args\n\ncommand is one of: {COMMANDS}\n\nFor help on a particular command: ebook-device command\n\nebook-device: error: no such option: {}",
            args[0]
        );
        std::process::exit(2);
    }
    if args == ["--version"] {
        println!("calibre version: 9.20.0");
        return Ok(());
    }
    let root =
        pop_value(&mut args, &["--mount"])?.or_else(|| std::env::var("CALIBRE_RUNE_DEVICE").ok());
    let ca = pop_value(&mut args, &["--card-a"])?;
    let cb = pop_value(&mut args, &["--card-b"])?;
    if args.is_empty() {
        return Err(format!("Usage: ebook-device [--mount FOLDER] COMMAND [arguments]\nCommands: {COMMANDS}, devices").into());
    }
    let command = args.remove(0);
    if command == "devices" || (command == "info" && root.is_none()) {
        let readers=calibre_devices::connected_usb()?.into_iter().map(|r|serde_json::json!({"device":r.label,"drivers":r.candidates.into_iter().map(|d|d.name).collect::<Vec<_>>()})).collect::<Vec<_>>();
        println!("{}", serde_json::to_string(&readers)?);
        return Ok(());
    }
    let mounts = Mounts {
        main: volume(&root.ok_or(
            "Select reader storage with --mount FOLDER or use Devices in the desktop application",
        )?)?,
        card_a: ca.as_deref().map(volume).transpose()?,
        card_b: cb.as_deref().map(volume).transpose()?,
    };
    match command.as_str() {
        "info" => println!("{}", mounts.main.display()),
        "books" | "df" => {
            for (name, dir) in [
                ("Memory", Some(&mounts.main)),
                ("Card A", mounts.card_a.as_ref()),
                ("Card B", mounts.card_b.as_ref()),
            ] {
                if let Some(dir) = dir {
                    if command == "df" {
                        println!(
                            "{name}\t{} bytes total\t{} bytes available",
                            fs2::total_space(dir)?,
                            fs2::available_space(dir)?
                        );
                    } else {
                        println!("{name}");
                        for b in calibre_devices::folder_books(dir)? {
                            println!("{}\t{}\t{}", b.title, b.authors.join(" & "), b.path);
                        }
                    }
                }
            }
        }
        "ls" => {
            let recurse = flag(&mut args, &["-R", "--recursive"]);
            let long = flag(&mut args, &["-l"]);
            if args.len() > 1 {
                return Err("Usage: ebook-device ls [-R] [-l] PATH".into());
            }
            list(
                &mounts.path(args.first().map(String::as_str).unwrap_or("/"), true)?,
                recurse,
                long,
            )?;
        }
        "cp" => {
            let replace = flag(&mut args, &["-f", "--force"]);
            if args.len() != 2 || args[0].starts_with("dev:") == args[1].starts_with("dev:") {
                return Err("Use dev: for exactly one side of the copy".into());
            }
            let (from, mut to) = if args[0].starts_with("dev:") {
                (mounts.path(&args[0], false)?, PathBuf::from(&args[1]))
            } else {
                (PathBuf::from(&args[0]), mounts.path(&args[1], true)?)
            };
            if to.is_dir() {
                to.push(from.file_name().ok_or("Missing filename")?);
            }
            let parent = to
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            let mut output = tempfile::NamedTempFile::new_in(parent)?;
            io::copy(&mut fs::File::open(from)?, output.as_file_mut())?;
            output.as_file().sync_all()?;
            if replace {
                output.persist(to)?;
            } else {
                output.persist_noclobber(to)?;
            }
        }
        "mkdir" | "touch" | "cat" | "rm" | "test_file" => {
            if args.len() != 1 {
                return Err(format!("Usage: ebook-device {command} PATH").into());
            }
            let p = mounts.path(&args[0], false)?;
            match command.as_str() {
                "mkdir" => fs::create_dir(p)?,
                "touch" => {
                    let f = fs::OpenOptions::new().create(true).append(true).open(p)?;
                    f.set_modified(std::time::SystemTime::now())?;
                }
                "rm" => {
                    if p.is_dir() {
                        fs::remove_dir(p)?
                    } else {
                        fs::remove_file(p)?
                    }
                }
                "cat" => {
                    io::copy(&mut fs::File::open(p)?, &mut io::stdout().lock())?;
                }
                _ => println!("{}", if p.is_file() { "True" } else { "False" }),
            }
        }
        "eject" => eject(&mounts.main)?,
        _ => return Err(format!("Unknown device command {command}").into()),
    }
    Ok(())
}
#[cfg(target_os = "macos")]
fn eject(path: &Path) -> Result<()> {
    if path.parent() != Some(Path::new("/Volumes")) {
        return Err("Select the root of a mounted reader volume".into());
    }
    if !std::process::Command::new("/usr/sbin/diskutil")
        .args([std::ffi::OsStr::new("eject"), path.as_os_str()])
        .status()?
        .success()
    {
        return Err("The system could not eject this volume".into());
    }
    Ok(())
}
#[cfg(target_os = "linux")]
fn eject(path: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let parent = path.parent().ok_or("Missing mountpoint")?;
    if path.metadata()?.dev() == parent.metadata()?.dev() {
        return Err("Select a mounted reader volume".into());
    }
    if !std::process::Command::new("/bin/umount")
        .args([std::ffi::OsStr::new("--"), path.as_os_str()])
        .status()?
        .success()
    {
        return Err("The system could not unmount this volume".into());
    }
    Ok(())
}
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn eject(_: &Path) -> Result<()> {
    Err("Use the system's Eject control for mounted storage".into())
}
