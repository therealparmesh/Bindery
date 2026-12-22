//! Read and edit PalmDB (`pdb`) header titles, matching calibre 9.20's `calibre.ebooks.metadata.pdb`.
use crate::metadata::{BookMetadata, save_edited};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{Read, Write},
    path::Path,
};

pub(crate) const FIELDS: &[&str] = &["title"];

pub(crate) fn read_header_title(path: &Path) -> Result<BookMetadata, String> {
    let mut header = [0u8; 78];
    File::open(path)
        .map_err(|e| e.to_string())?
        .read_exact(&mut header)
        .map_err(|_| "Not a valid PDB file".to_owned())?;
    let end = header[..32].iter().position(|&b| b == 0).unwrap_or(32);
    let title = String::from_utf8_lossy(&header[..end]).into_owned();
    Ok(BookMetadata {
        title,
        ..Default::default()
    })
}

fn sanitize_pdb_title(title: &str) -> [u8; 32] {
    let mut sanitized = String::new();
    let mut in_bad = false;
    for c in title.chars() {
        if c.is_ascii_alphanumeric() || c == '-' || c == ' ' {
            sanitized.push(c);
            in_bad = false;
        } else if !in_bad {
            sanitized.push('_');
            in_bad = true;
        }
    }
    let mut buf = [0u8; 32];
    let bytes = sanitized.as_bytes();
    let n = bytes.len().min(31);
    buf[..n].copy_from_slice(&bytes[..n]);
    buf[31] = 0;
    buf
}

pub(crate) fn edit(path: &Path, fields: &BTreeMap<String, String>) -> Result<(), String> {
    if let Some(k) = fields.keys().find(|k| !FIELDS.contains(&k.as_str())) {
        return Err(format!("PDB cannot write {k}"));
    }
    if fields.is_empty() {
        return Ok(());
    }
    let mut raw = fs::read(path).map_err(|e| e.to_string())?;
    if raw.len() < 78 {
        return Err("Not a valid PDB file".into());
    }
    if let Some(title) = fields.get("title") {
        let header = sanitize_pdb_title(title);
        raw[..32].copy_from_slice(&header);
    }
    save_edited(path, |f| f.write_all(&raw).map_err(|e| e.to_string()))
}
