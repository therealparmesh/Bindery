//! APNX locations use the original unencrypted MOBI text bytes, including markup.
use super::{Database, read32};
use std::path::Path;
#[path = "mobi_huff.rs"]
mod huff;

fn short(b: &[u8], p: usize) -> Result<u16, String> {
    b.get(p..p + 2)
        .and_then(|s| s.try_into().ok())
        .map(u16::from_be_bytes)
        .ok_or_else(|| "Truncated MOBI text header".into())
}
fn strip_trail(mut record: &[u8], flags: u16) -> Option<&[u8]> {
    let mut bits = flags >> 1;
    while bits != 0 {
        if bits & 1 != 0 {
            let mut size = 0;
            for (n, &b) in record.iter().rev().take(4).enumerate() {
                size |= ((b & 127) as usize) << (7 * n);
                if b & 128 != 0 {
                    break;
                }
            }
            record = record.get(..record.len().checked_sub(size)?)?;
        }
        bits >>= 1;
    }
    if flags & 1 != 0 {
        let size = (record.last()? & 3) as usize + 1;
        record = record.get(..record.len().checked_sub(size)?)?;
    }
    Some(record)
}
pub fn mobi_page_text(path: &Path) -> Result<Vec<u8>, String> {
    let mut db = Database::open(path)?;
    let first = db.record(0, 16 << 20)?;
    if short(&first, 12)? != 0 {
        return Err("Encrypted MOBI text unavailable".into());
    }
    let compression = short(&first, 0)?;
    let records = short(&first, 8)? as usize;
    let flags = if (0xe4..=500).contains(&read32(&first, 20)?) {
        short(&first, 0xf2)?
    } else {
        0
    };
    let mut huff = if compression == 0x4448 {
        Some(huff::Decoder::read(
            &mut db,
            read32(&first, 0x70)? as usize,
            read32(&first, 0x74)? as usize,
        )?)
    } else {
        None
    };
    let mut text = Vec::new();
    for i in 1..=records {
        let record = db.record(i, 4 << 20)?;
        let data = strip_trail(&record, flags).ok_or("Invalid trailing MOBI text record")?;
        let expanded;
        let bytes = match compression {
            1 => data,
            2 => {
                expanded = calibre_palmdoc::decompress(data).map_err(|e| format!("{e:?}"))?;
                &expanded
            }
            0x4448 => {
                expanded = huff
                    .as_mut()
                    .ok_or("Missing MOBI HUFF/CDIC tables")?
                    .expand(data, 0)?;
                &expanded
            }
            _ => return Err("Unknown MOBI compression".into()),
        };
        if bytes.len() > (256 << 20) - text.len() {
            return Err("MOBI text exceeds the page-map memory limit".into());
        }
        text.extend_from_slice(bytes);
    }
    if text.last() == Some(&b'#') {
        text.pop();
    }
    let cp1252 = read32(&first, 28)? != 65001;
    text.retain(|&b| b != 0 && !(cp1252 && matches!(b, 2 | 30)));
    text.make_ascii_lowercase();
    Ok(text)
}
