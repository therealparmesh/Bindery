//! Read the same sysfs entries as calibre.devices.scanner.LinuxScanner.
//! The Python caller restores its USBDevice tuple and set semantics.
use serde::Serialize;
use std::{fs, io, path::Path};

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct UsbDevice {
    pub vendor_id: u64,
    pub product_id: u64,
    pub bcd: u64,
    pub manufacturer: String,
    pub product: String,
    pub serial: String,
    pub busnum: i64,
    pub devnum: i64,
}

fn attribute(path: &Path, name: &str) -> Option<Vec<u8>> {
    let contents = fs::read(path.join(name)).ok()?;
    let whitespace = |b: &u8| matches!(b, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r');
    let begin = contents
        .iter()
        .position(|b| !whitespace(b))
        .unwrap_or(contents.len());
    let end = contents
        .iter()
        .rposition(|b| !whitespace(b))
        .map_or(begin, |i| i + 1);
    Some(contents[begin..end].to_vec())
}

fn text(path: &Path, name: &str) -> Option<String> {
    String::from_utf8(attribute(path, name)?).ok()
}

fn hex(path: &Path, name: &str) -> Option<u64> {
    let raw = text(path, name)?;
    // The original uses int(b'0x' + value, 16), which accepts underscores
    // between digits and one directly after the prefix.
    let digits = raw.strip_prefix('_').unwrap_or(&raw);
    if digits.is_empty()
        || !digits
            .split('_')
            .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return None;
    }
    u64::from_str_radix(&digits.replace('_', ""), 16).ok()
}

fn number(path: &Path, name: &str) -> i64 {
    text(path, name)
        .and_then(|s| {
            let digits = s.trim_start_matches(['+', '-']);
            if !digits
                .split('_')
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
            {
                return None;
            }
            s.replace('_', "").parse().ok()
        })
        .unwrap_or(-1)
}

pub fn scan(base: &Path) -> io::Result<Vec<UsbDevice>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(base)? {
        let path = entry?.path();
        match attribute(&path, "bDeviceClass").as_deref() {
            None | Some(b"09") => continue,
            _ => {}
        }
        let (Some(vendor_id), Some(product_id), Some(bcd)) = (
            hex(&path, "idVendor"),
            hex(&path, "idProduct"),
            hex(&path, "bcdDevice"),
        ) else {
            continue;
        };
        found.push(UsbDevice {
            vendor_id,
            product_id,
            bcd,
            manufacturer: text(&path, "manufacturer").unwrap_or_default(),
            product: text(&path, "product").unwrap_or_default(),
            serial: text(&path, "serial").unwrap_or_default(),
            busnum: number(&path, "busnum"),
            devnum: number(&path, "devnum"),
        });
    }
    Ok(found)
}
