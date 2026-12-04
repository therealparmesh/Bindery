//! Device settings and folder transfers through the user's calibre runtime.
#![forbid(unsafe_code)]

pub mod scanner;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::ffi::OsStr;
use std::io::{self, Error, ErrorKind};
use std::path::Path;
use std::process::Command;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Driver {
    pub name: String,
    pub class: String,
    pub enabled: bool,
    pub transport: String,
    pub origin: String,
    /// Models explicitly advertised for "Connect to folder as device".
    pub models: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct DeviceBook {
    pub title: String,
    pub authors: Vec<String>,
    /// Driver-relative path on the selected device.
    pub path: String,
}

#[derive(Deserialize)]
struct Formats {
    available: Vec<String>,
    preferred: Vec<String>,
}

/// The first driver-preferred format available in the library, preserving driver order.
/// Matches BooksModel.get_preferred_formats_from_ids for existing book formats.
pub fn preferred_format<'a>(preferred: &'a [String], available: &[String]) -> Option<&'a str> {
    preferred
        .iter()
        .find(|fmt| {
            available
                .iter()
                .any(|other| other.eq_ignore_ascii_case(fmt))
        })
        .map(String::as_str)
}

fn bridge<T: DeserializeOwned>(
    mut debug: Command,
    operation: &str,
    args: &[&OsStr],
) -> io::Result<T> {
    let result = debug
        .env("CALIBRE_RUNE_BUILTINS_ONLY", "1")
        .env("CALIBRE_IGNORE_CUSTOM_PLUGINS", "1")
        .args([
            "-c",
            "import sys; exec(sys.argv.pop(1), {'__name__': '__main__'})",
            "--",
            include_str!("bridge.py"),
            operation,
        ])
        .args(args)
        .output()?;
    if !result.status.success() {
        let detail = String::from_utf8_lossy(&result.stderr);
        return Err(Error::other(format!(
            "calibre {operation} failed ({}): {}",
            result.status,
            detail.trim()
        )));
    }
    // Plugins can print diagnostics during import and shutdown.
    let payload = result
        .stdout
        .split(|b| *b == b'\n')
        .rev()
        .find_map(|line| line.strip_prefix(b"CALIBRE_DEVICE_RESULT "))
        .ok_or_else(|| Error::new(ErrorKind::InvalidData, "missing calibre device result"))?;
    serde_json::from_slice(payload).map_err(|error| Error::new(ErrorKind::InvalidData, error))
}

pub fn drivers(debug: Command) -> io::Result<Vec<Driver>> {
    bridge(debug, "drivers", &[])
}

fn with_folder<T>(folder: &Path, f: impl FnOnce(&Path) -> io::Result<T>) -> io::Result<T> {
    let folder = folder.canonicalize()?;
    if !folder.is_dir() {
        return Err(Error::new(ErrorKind::NotADirectory, "select a folder"));
    }
    if folder.join("metadata.db").is_file() {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "select a device folder outside the calibre library",
        ));
    }
    f(&folder)
}

pub fn folder_books(debug: Command, folder: &Path) -> io::Result<Vec<DeviceBook>> {
    with_folder(folder, |path| bridge(debug, "books", &[path.as_os_str()]))
}

pub fn send_to_folder(
    debug: impl Fn() -> io::Result<Command>,
    folder: &Path,
    library: &Path,
    book_id: i64,
) -> io::Result<DeviceBook> {
    let library = library.canonicalize()?;
    if !library.join("metadata.db").is_file() {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "select an existing calibre library",
        ));
    }
    let destination = folder.canonicalize()?;
    if destination.starts_with(&library) || library.starts_with(&destination) {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "the device folder and library must be separate directories",
        ));
    }
    let id = book_id.to_string();
    with_folder(&destination, |folder| {
        let args = [folder.as_os_str(), library.as_os_str(), OsStr::new(&id)];
        let formats: Formats = bridge(debug()?, "formats", &args)?;
        let fmt = preferred_format(&formats.preferred, &formats.available).ok_or_else(|| {
            Error::new(ErrorKind::InvalidInput, "the book has no format enabled for this device; convert the book or change the device's format settings")
        })?;
        bridge(
            debug()?,
            "send",
            &[args[0], args[1], args[2], OsStr::new(fmt)],
        )
    })
}
