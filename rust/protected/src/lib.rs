//! Local import from explicitly selected ebook files and Kobo libraries.
#![forbid(unsafe_code)]
mod adobe;
mod ereader;
mod kfx;
pub mod kobo;
mod mobi;
mod pdf;
use aes::cipher::{BlockDecrypt, KeyInit, generic_array::GenericArray};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::{
    collections::HashSet,
    fs::File,
    io::{Read, Write},
    path::Path,
};
use tempfile::{NamedTempFile, TempPath};
use zeroize::Zeroizing;
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
type Archive = ZipArchive<File>;
const MEMBER_LIMIT: u64 = 512 * 1024 * 1024;
fn bounded(r: impl Read, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    r.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err("Import resource exceeds size limit".into());
    }
    Ok(bytes)
}
enum XmlEncoding {
    Utf8,
    Utf16Le,
    Utf16Be,
}

impl XmlEncoding {
    fn encode(&self, text: &str) -> Vec<u8> {
        match self {
            Self::Utf8 => text.as_bytes().to_vec(),
            Self::Utf16Le => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            Self::Utf16Be => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
        }
    }
}

fn xml(zip: &mut Archive, name: &str) -> Result<(String, XmlEncoding)> {
    let bytes = bounded(zip.by_name(name)?, 16 * 1024 * 1024)?;
    let (encoding, decode): (_, fn([u8; 2]) -> u16) = match bytes.as_slice() {
        [0xff, 0xfe, ..] | [b'<', 0, ..] => (XmlEncoding::Utf16Le, u16::from_le_bytes),
        [0xfe, 0xff, ..] | [0, b'<', ..] => (XmlEncoding::Utf16Be, u16::from_be_bytes),
        _ => return Ok((String::from_utf8(bytes)?, XmlEncoding::Utf8)),
    };
    let (pairs, remainder) = bytes.as_chunks::<2>();
    if !remainder.is_empty() {
        return Err(format!("Truncated UTF-16 in {name}").into());
    }
    let text = char::decode_utf16(pairs.iter().copied().map(decode))
        .collect::<std::result::Result<String, _>>()?;
    Ok((text, encoding))
}
fn check_epub_package(zip: &mut Archive) -> Result<()> {
    let (container, _) = xml(zip, "META-INF/container.xml")?;
    let doc = roxmltree::Document::parse(&container)?;
    let root = doc.root_element();
    let mut packages = root
        .children()
        .filter(|node| node.tag_name().name() == "rootfiles")
        .flat_map(|node| node.children())
        .filter(|node| node.tag_name().name() == "rootfile");
    let path = packages
        .clone()
        .find(|node| node.attribute("media-type") == Some("application/oebps-package+xml"))
        .or_else(|| packages.next())
        .and_then(|node| node.attribute("full-path"))
        .filter(|path| !path.is_empty())
        .ok_or("Missing EPUB package path in META-INF/container.xml")?;
    let index = zip
        .index_for_name(path)
        .or_else(|| {
            percent_encoding::percent_decode_str(path)
                .decode_utf8()
                .ok()
                .and_then(|decoded| zip.index_for_name(&decoded))
        })
        .ok_or_else(|| format!("Missing EPUB package document: {path}"))?;
    let package = zip.by_index(index)?;
    if !package.is_file() || package.size() == 0 {
        return Err(format!("Empty EPUB package document: {path}").into());
    }
    Ok(())
}
fn decode64(s: &[u8]) -> Result<Vec<u8>> {
    Ok(STANDARD.decode(
        s.iter()
            .copied()
            .filter(|c| !c.is_ascii_whitespace())
            .collect::<Vec<_>>(),
    )?)
}
fn aes_blocks(key: &[u8], bytes: &mut [u8], mut iv: Option<[u8; 16]>) -> Result<()> {
    if bytes.is_empty() || !bytes.len().is_multiple_of(16) {
        return Err("Invalid encrypted resource length".into());
    }
    let cipher = aes::Aes128::new_from_slice(key).map_err(|_| "Invalid AES key length")?;
    for block in bytes.as_chunks_mut::<16>().0 {
        let saved = *block;
        cipher.decrypt_block(GenericArray::from_mut_slice(block));
        if let Some(prev) = iv {
            for (b, p) in block.iter_mut().zip(prev) {
                *b ^= p
            }
            iv = Some(saved)
        }
    }
    Ok(())
}
fn unpad(bytes: &mut Vec<u8>) -> Result<()> {
    let pad = bytes.last().copied().unwrap_or(0) as usize;
    if pad == 0
        || pad > 16
        || pad > bytes.len()
        || !bytes[bytes.len() - pad..]
            .iter()
            .all(|&n| n as usize == pad)
    {
        return Err("The supplied key did not unlock this resource".into());
    }
    bytes.truncate(bytes.len() - pad);
    Ok(())
}
fn key_bytes(path: &Path) -> Result<Zeroizing<Vec<u8>>> {
    Ok(Zeroizing::new(bounded(File::open(path)?, 1024 * 1024)?))
}
fn temporary(ext: &str) -> Result<NamedTempFile> {
    Ok(tempfile::Builder::new().suffix(ext).tempfile()?)
}
pub(crate) fn rewrite(
    mut zip: Archive,
    changed: &HashSet<String>,
    mut transform: impl FnMut(&str, Vec<u8>) -> Result<Option<Vec<u8>>>,
) -> Result<TempPath> {
    check_epub_package(&mut zip)?;
    let mut temp = temporary(".epub")?;
    let mut out = ZipWriter::new(temp.as_file_mut());
    let names: Vec<String> = zip
        .file_names()
        .map(|r| r.map(|n| n.into_owned()))
        .collect::<zip::result::ZipResult<_>>()?;
    if !names.iter().any(|s| s == "mimetype") {
        return Err("Missing EPUB container".into());
    }
    if !changed.iter().all(|s| names.contains(s)) {
        return Err("An encrypted resource is missing from the book".into());
    }
    out.set_raw_comment(zip.comment().into())?;
    let first = std::iter::once("mimetype").chain(
        names
            .iter()
            .map(String::as_str)
            .filter(|s| *s != "mimetype"),
    );
    for name in first {
        let item = zip.by_name(name)?;
        if !changed.contains(name) && name != "mimetype" {
            out.raw_copy_file(item)?;
            continue;
        }
        let mut opts = SimpleFileOptions::default().compression_method(if name == "mimetype" {
            zip::CompressionMethod::Stored
        } else {
            item.compression()
        });
        if let Some(time) = item.last_modified() {
            opts = opts.last_modified_time(time)
        }
        if let Some(mode) = item.unix_mode() {
            opts = opts.unix_permissions(mode)
        }
        let data = bounded(item, MEMBER_LIMIT)?;
        let data = if changed.contains(name) {
            transform(name, data)?
        } else {
            Some(data)
        };
        if let Some(data) = data {
            out.start_file(name, opts)?;
            out.write_all(&data)?;
        }
    }
    out.finish()?;
    temp.as_file().sync_all()?;
    Ok(temp.into_temp_path())
}
/// Prepare an unlocked copy. The caller owns its lifetime and the original stays intact.
pub fn open_book(input: &Path, key_file: &Path) -> Result<TempPath> {
    let key = key_bytes(key_file)?;
    let extension = input
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if matches!(extension.as_str(), "mobi" | "azw" | "azw3" | "azw4" | "prc") {
        return mobi::unlock(input, &key);
    }
    if extension == "pdf" {
        return pdf::unlock(input, &key);
    }
    if extension == "pdb" {
        return ereader::unlock(input, &key);
    }
    if extension == "kfx-zip"
        || input
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|n| n.to_ascii_lowercase().ends_with(".kfx-zip"))
    {
        return kfx::unlock(input, &key);
    }
    if !matches!(extension.as_str(), "epub" | "kepub") {
        return Err(format!("Purchased-book import does not support .{extension}").into());
    }
    adobe::unlock(ZipArchive::new(File::open(input)?)?, &key)
}
