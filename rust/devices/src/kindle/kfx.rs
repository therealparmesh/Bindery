//! Read just the book metadata entity from an unencrypted Kindle container.
use super::cover_filename;
use calibre_formats::kfx_ion::{ION_BVM, decode_stream};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

pub(super) fn cover(path: &Path) -> io::Result<Option<String>> {
    let mut f = File::open(path)?;
    let mut header = [0; 18];
    if f.read_exact(&mut header).is_err() || &header[..4] != b"CONT" {
        return Ok(None);
    }
    let header_end = u32::from_le_bytes(header[6..10].try_into().unwrap()) as u64;
    let file_size = f.metadata()?.len();
    if header_end < 22 || header_end > file_size {
        return Ok(None);
    }
    let mut cursor = 18;
    let mut content_id = None;
    let mut asin = None;
    let mut cde = None;
    while cursor + 24 <= header_end {
        let mut entry = [0; 24];
        f.seek(SeekFrom::Start(cursor))?;
        f.read_exact(&mut entry)?;
        if entry[..4] == ION_BVM {
            break;
        }
        cursor += 24;
        if u32::from_le_bytes(entry[4..8].try_into().unwrap()) != 490 {
            continue;
        }
        let offset = u64::from_le_bytes(entry[8..16].try_into().unwrap());
        let size = u64::from_le_bytes(entry[16..24].try_into().unwrap());
        let Some(start) = header_end.checked_add(offset) else {
            return Ok(None);
        };
        if size < 10 || start.checked_add(size).is_none_or(|end| end > file_size) {
            continue;
        }
        let mut entity = [0; 10];
        f.seek(SeekFrom::Start(start))?;
        f.read_exact(&mut entity)?;
        let skip = u32::from_le_bytes(entity[6..10].try_into().unwrap()) as u64;
        if &entity[..4] != b"ENTY" || !(10..=size).contains(&skip) || size - skip > 4 * 1024 * 1024
        {
            continue;
        }
        f.seek(SeekFrom::Start(start + skip))?;
        let mut data = vec![0; (size - skip) as usize];
        f.read_exact(&mut data)?;
        let Ok(values) = decode_stream(&data) else {
            continue;
        };
        for value in &values {
            for group in value
                .get_field(491)
                .and_then(|v| v.as_list())
                .unwrap_or_default()
            {
                for pair in group
                    .get_field(258)
                    .and_then(|v| v.as_list())
                    .unwrap_or_default()
                {
                    let Some(text) = pair.get_field(307).and_then(|v| v.as_str()) else {
                        continue;
                    };
                    let field = match pair.get_field(492).and_then(|v| v.as_str()) {
                        Some("ASIN") => &mut asin,
                        Some("content_id") => &mut content_id,
                        Some("cde_content_type") => &mut cde,
                        _ => continue,
                    };
                    if field.is_none() && !text.is_empty() {
                        *field = Some(text.to_owned());
                    }
                }
            }
        }
    }
    Ok(content_id
        .or(asin)
        .zip(cde)
        .and_then(|(id, cde)| cover_filename(&id, &cde)))
}
