//! Read and edit PalmDB (`pdb`/`updb`) metadata: PalmDB header titles, eReader
//! (`PNPdPPrs`/`PNRdPPrs`) `MeTaInFo` metadata, and Plucker / Haodoo title & author.
use crate::metadata::{BookMetadata, save_edited};
use crate::{be_u16, be_u32};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{Read, Write},
    path::Path,
};

pub(crate) const FIELDS: &[&str] = &["title", "authors", "publisher", "identifiers"];
const TITLE_AND_AUTHORS: &[&str] = &["title", "authors"];
const TITLE_ONLY: &[&str] = &["title"];

const EREADER_META_MAGIC: &[u8] = b"MeTaInFo";
const MAX_PDB_BYTES: u64 = 128 * 1024 * 1024;
/// Seconds between the Palm/Mac epoch (1904-01-01T00:00:00Z) and Unix epoch (1970-01-01T00:00:00Z).
const PALM_EPOCH_OFFSET: i64 = 2_082_844_800;

fn parse_record_ranges(raw: &[u8]) -> Option<Vec<(usize, usize)>> {
    if raw.len() < 78 {
        return None;
    }
    let count = usize::from(be_u16(raw, 76)?);
    let dir_end = 78usize.checked_add(count.checked_mul(8)?)?;
    if dir_end > raw.len() {
        return None;
    }
    let mut offsets = Vec::with_capacity(count + 1);
    for i in 0..count {
        offsets.push(be_u32(raw, 78 + i * 8)? as usize);
    }
    offsets.push(raw.len());
    if offsets.first().is_some_and(|&o| o < dir_end) || !offsets.is_sorted() {
        return None;
    }
    Some(offsets.windows(2).map(|w| (w[0], w[1])).collect())
}

fn decode_text(bytes: &[u8]) -> String {
    let trimmed = match bytes.iter().position(|&b| b == 0) {
        Some(pos) => &bytes[..pos],
        None => bytes,
    };
    if let Ok(s) = std::str::from_utf8(trimmed) {
        return s.trim().to_owned();
    }
    encoding_rs::WINDOWS_1252
        .decode(trimmed)
        .0
        .trim()
        .to_owned()
}

fn header_title(raw: &[u8]) -> String {
    decode_text(&raw[..32])
}

fn is_ereader(ident: &[u8]) -> bool {
    ident == b"PNPdPPrs" || ident == b"PNRdPPrs"
}

fn is_ereader_132_unencrypted(rec0: &[u8]) -> bool {
    rec0.len() == 132 && matches!(be_u16(rec0, 0), Some(2 | 10))
}

/// Locate an eReader `MeTaInFo` metadata record: `(record_index, has_magic_prefix)`.
fn find_ereader_meta_record(raw: &[u8], ranges: &[(usize, usize)]) -> Option<(usize, bool)> {
    // Style 1: record begins directly with `MeTaInFo\0<fields>`.
    for (idx, &(start, end)) in ranges.iter().enumerate().skip(1) {
        let rec = &raw[start..end];
        if rec.starts_with(b"MeTaInFo\0") && rec.len() > 9 {
            return Some((idx, true));
        }
    }
    // Style 2: trailing marker record `MeTaInFo` / `MeTaInFo\0` immediately after metadata record.
    for (idx, &(start, end)) in ranges.iter().enumerate().skip(2) {
        let rec = &raw[start..end];
        if rec == EREADER_META_MAGIC || rec == b"MeTaInFo\0" {
            return Some((idx - 1, false));
        }
    }
    // Style 3: record 0 132-byte non-DRM header has `has_metadata == 1` at 24..26 and index at 44..46.
    if let Some(&(s0, e0)) = ranges.first() {
        let rec0 = &raw[s0..e0];
        if is_ereader_132_unencrypted(rec0) && be_u16(rec0, 24) == Some(1) {
            let meta_idx = usize::from(be_u16(rec0, 44)?);
            if meta_idx >= 1 && meta_idx < ranges.len() {
                return Some((meta_idx, false));
            }
        }
    }
    None
}

fn split_ereader_fields(payload: &[u8]) -> [String; 5] {
    let mut out = [
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
    ];
    for (slot, part) in out.iter_mut().zip(payload.split(|&b| b == 0)) {
        *slot = decode_text(part);
    }
    out
}

fn read_ereader(raw: &[u8], ranges: &[(usize, usize)], meta: &mut BookMetadata) {
    let Some((idx, has_prefix)) = find_ereader_meta_record(raw, ranges) else {
        return;
    };
    let (start, end) = ranges[idx];
    let rec = &raw[start..end];
    let payload = if has_prefix { &rec[9..] } else { rec };
    let [title, author, _copyright, publisher, isbn] = split_ereader_fields(payload);
    if !title.is_empty() {
        meta.title = title;
    }
    if !author.is_empty() {
        let authors = crate::edit::split_authors_with_tweak(&author);
        if !authors.is_empty() {
            meta.authors = authors;
        }
    }
    if !publisher.is_empty() {
        meta.publisher = Some(publisher);
    }
    if !isbn.is_empty() {
        let normalized = crate::metadata::normalize_isbn(&isbn).unwrap_or(isbn);
        meta.identifiers.insert("isbn".into(), normalized);
    }
}

fn plucker_charset_encoding(mib: u16) -> Option<&'static encoding_rs::Encoding> {
    Some(match mib {
        3 | 4 | 2252 => encoding_rs::WINDOWS_1252,
        5 => encoding_rs::ISO_8859_2,
        6 => encoding_rs::ISO_8859_3,
        7 => encoding_rs::ISO_8859_4,
        8 => encoding_rs::ISO_8859_5,
        9 => encoding_rs::ISO_8859_6,
        10 => encoding_rs::ISO_8859_7,
        11 => encoding_rs::ISO_8859_8,
        12 | 2254 => encoding_rs::WINDOWS_1254,
        13 => encoding_rs::ISO_8859_10,
        17 => encoding_rs::SHIFT_JIS,
        18 => encoding_rs::EUC_JP,
        38 => encoding_rs::EUC_KR,
        39 => encoding_rs::ISO_2022_JP,
        106 => encoding_rs::UTF_8,
        109 => encoding_rs::ISO_8859_13,
        110 => encoding_rs::ISO_8859_14,
        111 => encoding_rs::ISO_8859_15,
        112 => encoding_rs::ISO_8859_16,
        113 | 2025 => encoding_rs::GBK,
        114 => encoding_rs::GB18030,
        1013 => encoding_rs::UTF_16BE,
        1014 => encoding_rs::UTF_16LE,
        2026 => encoding_rs::BIG5,
        2027 => encoding_rs::MACINTOSH,
        2084 => encoding_rs::KOI8_R,
        2088 => encoding_rs::KOI8_U,
        2250 => encoding_rs::WINDOWS_1250,
        2251 => encoding_rs::WINDOWS_1251,
        2253 => encoding_rs::WINDOWS_1253,
        2255 => encoding_rs::WINDOWS_1255,
        2256 => encoding_rs::WINDOWS_1256,
        2257 => encoding_rs::WINDOWS_1257,
        2258 => encoding_rs::WINDOWS_1258,
        2259 => encoding_rs::WINDOWS_874,
        _ => return None,
    })
}

fn decode_plucker_text(bytes: &[u8], codec: Option<&'static encoding_rs::Encoding>) -> String {
    match codec {
        None => decode_text(bytes),
        Some(enc) if enc == encoding_rs::UTF_8 => decode_text(bytes),
        Some(enc) if enc == encoding_rs::UTF_16LE || enc == encoding_rs::UTF_16BE => {
            let even_len = bytes.len() & !1;
            let (decoded, _) = enc.decode_without_bom_handling(&bytes[..even_len]);
            decoded
                .split('\0')
                .next()
                .unwrap_or_default()
                .trim()
                .to_owned()
        }
        Some(enc) => {
            let trimmed = match bytes.iter().position(|&b| b == 0) {
                Some(pos) => &bytes[..pos],
                None => bytes,
            };
            enc.decode(trimmed).0.trim().to_owned()
        }
    }
}

fn find_plucker_meta_record(raw: &[u8], ranges: &[(usize, usize)]) -> Option<usize> {
    if let Some(&(s0, e0)) = ranges.first() {
        let rec0 = &raw[s0..e0];
        if let Some(n_reserved) = be_u16(rec0, 4).map(usize::from) {
            let mut meta_uid = None;
            for i in 0..n_reserved {
                let off = 6 + i * 4;
                let (Some(name_id), Some(uid)) = (be_u16(rec0, off), be_u16(rec0, off + 2)) else {
                    break;
                };
                if name_id == 4 {
                    meta_uid = Some(uid);
                    break;
                }
            }
            if let Some(target_uid) = meta_uid
                && let Some((idx, _)) =
                    ranges.iter().enumerate().skip(1).find(|&(_, &(s, e))| {
                        e - s >= 10 && be_u16(&raw[s..e], 0) == Some(target_uid)
                    })
            {
                return Some(idx);
            }
        }
    }
    ranges
        .iter()
        .enumerate()
        .skip(1)
        .find(|&(_, &(s, e))| e - s >= 10 && raw[s + 6] == 10)
        .map(|(idx, _)| idx)
}

fn read_plucker(raw: &[u8], ranges: &[(usize, usize)], meta: &mut BookMetadata) {
    let Some(meta_idx) = find_plucker_meta_record(raw, ranges) else {
        return;
    };
    let (ms, me) = ranges[meta_idx];
    let rec = &raw[ms..me];
    // 8-byte Plucker record header, then 2-byte subrecord count.
    let Some(sub_count) = be_u16(rec, 8).map(usize::from) else {
        return;
    };
    let mut subrecords = Vec::with_capacity(sub_count.min(64));
    let mut pos = 10usize;
    for _ in 0..sub_count {
        let (Some(kind), Some(words)) = (be_u16(rec, pos), be_u16(rec, pos + 2)) else {
            break;
        };
        pos += 4;
        let byte_len = usize::from(words) * 2;
        let Some(payload) = rec.get(pos..pos + byte_len) else {
            break;
        };
        pos += byte_len;
        subrecords.push((kind, payload));
    }
    let codec = subrecords
        .iter()
        .find(|&&(kind, _)| kind == 0x0001)
        .and_then(|&(_, payload)| be_u16(payload, 0))
        .and_then(plucker_charset_encoding);
    for (kind, payload) in subrecords {
        match kind {
            0x0004 => {
                let author = decode_plucker_text(payload, codec);
                if !author.is_empty() {
                    let list = crate::edit::split_authors_with_tweak(&author);
                    if !list.is_empty() {
                        meta.authors = list;
                    }
                }
            }
            0x0005 => {
                let title = decode_plucker_text(payload, codec);
                if !title.is_empty() {
                    meta.title = title;
                }
            }
            0x0006 => {
                if let Some(secs) = be_u32(payload, 0).filter(|&s| s > 0)
                    && let Some(dt) =
                        chrono::DateTime::from_timestamp(i64::from(secs) - PALM_EPOCH_OFFSET, 0)
                {
                    meta.pubdate = Some(dt.to_rfc3339());
                }
            }
            _ => {}
        }
    }
}

fn decode_big5_or_utf8(bytes: &[u8]) -> String {
    let trimmed = match bytes.iter().position(|&b| b == 0) {
        Some(pos) => &bytes[..pos],
        None => bytes,
    };
    if let Ok(s) = std::str::from_utf8(trimmed) {
        return s.trim().to_owned();
    }
    encoding_rs::BIG5.decode(trimmed).0.trim().to_owned()
}

fn read_haodoo(raw: &[u8], ranges: &[(usize, usize)], unicode: bool, meta: &mut BookMetadata) {
    let header_name = if unicode && raw.get(35) == Some(&2) {
        let (decoded, _) = encoding_rs::UTF_16LE.decode_without_bom_handling(&raw[..34]);
        decoded
            .split('\0')
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned()
    } else {
        decode_big5_or_utf8(&raw[..32])
    };
    let rec0_title = ranges.first().and_then(|&(s0, e0)| {
        let rec0 = &raw[s0..e0];
        let body = rec0.get(8..)?;
        if unicode {
            let even_len = body.len() & !1;
            let (decoded, _) = encoding_rs::UTF_16LE.decode_without_bom_handling(&body[..even_len]);
            decoded
                .split('\x1b')
                .map(|seg| seg.split('\0').next().unwrap_or_default().trim())
                .find(|s| !s.is_empty())
                .map(str::to_owned)
        } else {
            body.split(|&b| b == 0x1b)
                .map(decode_big5_or_utf8)
                .find(|s| !s.is_empty())
        }
    });
    if let Some(title) = rec0_title {
        meta.title = title;
        if !header_name.is_empty() && header_name != meta.title {
            meta.authors = vec![header_name];
        }
    } else if !header_name.is_empty() {
        meta.title = header_name;
    }
}

pub(crate) fn read(path: &Path) -> Result<BookMetadata, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    if file.metadata().map_err(|e| e.to_string())?.len() > MAX_PDB_BYTES {
        return Err("PDB file exceeds the size limit".into());
    }
    let mut raw = Vec::new();
    file.take(MAX_PDB_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|e| e.to_string())?;
    if raw.len() < 78 || raw.len() as u64 > MAX_PDB_BYTES {
        return Err("Not a valid PDB file".into());
    }
    let mut meta = BookMetadata {
        title: header_title(&raw),
        ..Default::default()
    };
    let ident = &raw[60..68];
    if let Some(ranges) = parse_record_ranges(&raw) {
        if is_ereader(ident) {
            read_ereader(&raw, &ranges, &mut meta);
        } else if ident == b"DataPlkr" {
            read_plucker(&raw, &ranges, &mut meta);
        } else if ident == b"BOOKMTIT" {
            read_haodoo(&raw, &ranges, false, &mut meta);
        } else if ident == b"BOOKMTIU" {
            read_haodoo(&raw, &ranges, true, &mut meta);
        }
    }
    Ok(meta)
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

pub(crate) fn supported_fields(path: &Path) -> &'static [&'static str] {
    let Ok(mut file) = File::open(path) else {
        return FIELDS;
    };
    let mut head = [0u8; 68];
    if file.read_exact(&mut head).is_err() {
        return FIELDS;
    }
    let ident = &head[60..68];
    if is_ereader(ident) {
        FIELDS
    } else if ident == b"BOOKMTIT" || ident == b"BOOKMTIU" {
        TITLE_AND_AUTHORS
    } else if ident == b"DataPlkr" {
        if let Ok(meta) = file.metadata()
            && meta.len() <= MAX_PDB_BYTES
            && let Ok(raw) = fs::read(path)
            && let Some(ranges) = parse_record_ranges(&raw)
            && find_plucker_meta_record(&raw, &ranges).is_some()
        {
            TITLE_AND_AUTHORS
        } else {
            TITLE_ONLY
        }
    } else {
        TITLE_ONLY
    }
}

fn encode_haodoo_utf16le_header(text: &str) -> [u8; 34] {
    let mut buf = [0u8; 34];
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return buf;
    }
    let mut pos = 0usize;
    let mut units = [0u16; 2];
    for ch in trimmed.chars() {
        let encoded = ch.encode_utf16(&mut units);
        let byte_len = encoded.len() * 2;
        if pos + byte_len > buf.len() {
            break;
        }
        for &unit in encoded.iter() {
            buf[pos..pos + 2].copy_from_slice(&unit.to_le_bytes());
            pos += 2;
        }
    }
    buf
}

fn encode_haodoo_header(text: &str, prefer_big5: bool) -> [u8; 32] {
    let mut buf = [0u8; 32];
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return buf;
    }
    let use_big5 = prefer_big5 && !encoding_rs::BIG5.encode(trimmed).2;
    let mut pos = 0usize;
    for ch in trimmed.chars() {
        let mut utf8 = [0u8; 4];
        let s = ch.encode_utf8(&mut utf8);
        let chunk: std::borrow::Cow<'_, [u8]> = if use_big5 {
            encoding_rs::BIG5.encode(s).0
        } else {
            std::borrow::Cow::Borrowed(s.as_bytes())
        };
        if pos + chunk.len() > 31 {
            break;
        }
        buf[pos..pos + chunk.len()].copy_from_slice(&chunk);
        pos += chunk.len();
    }
    buf
}

fn edit_haodoo_rec0(rec0: &[u8], title: &str, unicode: bool) -> Result<Vec<u8>, String> {
    if rec0.len() < 8 {
        return Err("Corrupt Haodoo PDB: record 0 is truncated".into());
    }
    let clean_title: String = title
        .trim()
        .chars()
        .filter(|&c| c != '\x1b' && c != '\0')
        .collect();
    if clean_title.is_empty() {
        return Ok(rec0.to_vec());
    }
    let mut out = Vec::with_capacity(rec0.len() + clean_title.len() * 2);
    out.extend_from_slice(&rec0[..8]);
    let body = &rec0[8..];
    if unicode {
        let even_len = body.len() & !1;
        let (decoded, _) = encoding_rs::UTF_16LE.decode_without_bom_handling(&body[..even_len]);
        let mut parts: Vec<String> = decoded.split('\x1b').map(str::to_owned).collect();
        if let Some(slot) = parts
            .iter_mut()
            .find(|s| !s.split('\0').next().unwrap_or_default().trim().is_empty())
        {
            *slot = clean_title;
        } else if let Some(first) = parts.first_mut() {
            *first = clean_title;
        } else {
            parts.push(clean_title);
        }
        let joined = parts.join("\x1b");
        for unit in joined.encode_utf16() {
            out.extend_from_slice(&unit.to_le_bytes());
        }
    } else {
        let mut parts: Vec<Vec<u8>> = body.split(|&b| b == 0x1b).map(<[u8]>::to_vec).collect();
        let (big5, _, unmapped) = encoding_rs::BIG5.encode(&clean_title);
        let encoded_title = if !unmapped {
            big5.into_owned()
        } else {
            clean_title.into_bytes()
        };
        if let Some(slot) = parts
            .iter_mut()
            .find(|part| !decode_big5_or_utf8(part).is_empty())
        {
            *slot = encoded_title;
        } else if let Some(first) = parts.first_mut() {
            *first = encoded_title;
        } else {
            parts.push(encoded_title);
        }
        for (idx, part) in parts.iter().enumerate() {
            if idx > 0 {
                out.push(0x1b);
            }
            out.extend_from_slice(part);
        }
    }
    Ok(out)
}

fn encode_plucker_string(text: &str) -> Result<Vec<u8>, String> {
    let mut bytes = text.as_bytes().to_vec();
    bytes.push(0);
    if !bytes.len().is_multiple_of(2) {
        bytes.push(0);
    }
    let words = bytes.len() / 2;
    u16::try_from(words).map_err(|_| "Plucker metadata string exceeds size limit")?;
    Ok(bytes)
}

fn edit_plucker_meta_record(
    rec: &[u8],
    title: Option<&str>,
    authors: Option<&str>,
) -> Result<Vec<u8>, String> {
    if rec.len() < 10 {
        return Err("Corrupt Plucker metadata record".into());
    }
    let sub_count = usize::from(be_u16(rec, 8).ok_or("Corrupt Plucker metadata record")?);
    let mut subrecords: Vec<(u16, Vec<u8>)> = Vec::with_capacity(sub_count + 2);
    let mut pos = 10usize;
    for _ in 0..sub_count {
        let (Some(kind), Some(words)) = (be_u16(rec, pos), be_u16(rec, pos + 2)) else {
            return Err("Truncated Plucker metadata subrecord header".into());
        };
        pos += 4;
        let byte_len = usize::from(words) * 2;
        let payload = rec
            .get(pos..pos + byte_len)
            .ok_or("Truncated Plucker metadata subrecord payload")?;
        pos += byte_len;
        subrecords.push((kind, payload.to_vec()));
    }
    let old_mib = subrecords
        .iter()
        .find(|(kind, _)| *kind == 0x0001)
        .and_then(|(_, payload)| be_u16(payload, 0));
    let old_codec = old_mib.and_then(plucker_charset_encoding);

    let new_authors = authors.map(|a| {
        let list = crate::edit::split_authors(a);
        crate::edit::join_authors(&list)
    });
    let new_title = title.map(|t| t.trim().to_owned());
    let writes_non_ascii = new_authors.as_deref().is_some_and(|s| !s.is_ascii())
        || new_title.as_deref().is_some_and(|s| !s.is_ascii());
    let upgrade_charset_utf8 = writes_non_ascii
        || ((new_authors.is_some() || new_title.is_some()) && matches!(old_mib, Some(1013 | 1014)));
    if upgrade_charset_utf8 && old_mib != Some(106) {
        // Re-encode untouched text subrecords into UTF-8 before switching 0x0001 to 106.
        for (kind, payload) in &mut subrecords {
            if (*kind == 0x0004 && new_authors.is_none())
                || (*kind == 0x0005 && new_title.is_none())
            {
                let decoded = decode_plucker_text(payload, old_codec);
                *payload = encode_plucker_string(&decoded)?;
            }
        }
        if let Some((_, payload)) = subrecords.iter_mut().find(|(kind, _)| *kind == 0x0001) {
            *payload = 106u16.to_be_bytes().to_vec();
        } else {
            subrecords.insert(0, (0x0001, 106u16.to_be_bytes().to_vec()));
        }
    }
    if let Some(joined) = new_authors {
        subrecords.retain(|(kind, _)| *kind != 0x0004);
        if !joined.is_empty() {
            subrecords.push((0x0004, encode_plucker_string(&joined)?));
        }
    }
    if let Some(trimmed) = new_title {
        subrecords.retain(|(kind, _)| *kind != 0x0005);
        if !trimmed.is_empty() {
            subrecords.push((0x0005, encode_plucker_string(&trimmed)?));
        }
    }
    let new_count =
        u16::try_from(subrecords.len()).map_err(|_| "Too many Plucker metadata subrecords")?;
    let mut body = Vec::new();
    body.extend_from_slice(&new_count.to_be_bytes());
    for (kind, payload) in &subrecords {
        let words = u16::try_from(payload.len() / 2)
            .map_err(|_| "Plucker metadata string exceeds size limit")?;
        body.extend_from_slice(&kind.to_be_bytes());
        body.extend_from_slice(&words.to_be_bytes());
        body.extend_from_slice(payload);
    }
    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(&rec[..8]);
    if be_u16(rec, 4).is_some_and(|sz| sz != 0)
        && let Ok(new_sz) = u16::try_from(body.len())
    {
        out[4..6].copy_from_slice(&new_sz.to_be_bytes());
    }
    out.extend_from_slice(&body);
    Ok(out)
}

fn rebuild_pdb_with_record(
    raw: &[u8],
    ranges: &[(usize, usize)],
    replace_idx: Option<usize>,
    new_record: Vec<u8>,
    update_rec0_meta_ptr: Option<u16>,
) -> Result<Vec<u8>, String> {
    let old_count = ranges.len();
    let new_count = if replace_idx.is_some() {
        old_count
    } else {
        old_count + 1
    };
    let new_count_u16 = u16::try_from(new_count).map_err(|_| "PDB record directory is full")?;
    let old_dir_end = 78 + old_count * 8;
    let new_dir_end = 78 + new_count * 8;
    let first_rec_start = ranges.first().map_or(raw.len(), |r| r.0);
    let gap = raw.get(old_dir_end..first_rec_start).unwrap_or_default();

    // Validate and shift non-zero appInfoID (52..56) and sortInfoID (56..60) offsets.
    let mut shifted_info_offsets = [0u32; 2];
    for (slot, off_pos) in shifted_info_offsets.iter_mut().zip([52usize, 56usize]) {
        let val = be_u32(raw, off_pos).unwrap_or(0);
        if val != 0 {
            let val_usize = val as usize;
            if val_usize < old_dir_end || val_usize >= first_rec_start {
                return Err(
                    "PDB appInfoID/sortInfoID offset is invalid or overlaps record data".into(),
                );
            }
            *slot = if replace_idx.is_none() {
                val.checked_add(8).ok_or("PDB header offset overflow")?
            } else {
                val
            };
        }
    }

    let mut records: Vec<Vec<u8>> = ranges.iter().map(|&(s, e)| raw[s..e].to_vec()).collect();
    if let Some(idx) = replace_idx {
        records[idx] = new_record;
    } else {
        records.push(new_record);
    }
    if let Some(meta_idx) = update_rec0_meta_ptr
        && let Some(rec0) = records.first_mut()
        && rec0.len() >= 46
    {
        rec0[24..26].copy_from_slice(&1u16.to_be_bytes());
        rec0[44..46].copy_from_slice(&meta_idx.to_be_bytes());
    }

    let mut out = Vec::with_capacity(raw.len() + 128);
    out.extend_from_slice(&raw[..76]);
    for (val, off_pos) in shifted_info_offsets.into_iter().zip([52usize, 56usize]) {
        if val != 0 {
            out[off_pos..off_pos + 4].copy_from_slice(&val.to_be_bytes());
        }
    }
    out.extend_from_slice(&new_count_u16.to_be_bytes());
    // Copy existing directory entries (and append one if adding a record).
    out.extend_from_slice(&raw[78..old_dir_end]);
    if replace_idx.is_none() {
        let mut uid_entry = [0u8; 8];
        let uid = (new_count as u32) & 0x00ff_ffff;
        uid_entry[5..8].copy_from_slice(&uid.to_be_bytes()[1..4]);
        out.extend_from_slice(&uid_entry);
    }
    out.extend_from_slice(gap);

    for (i, rec) in records.iter().enumerate() {
        let pos = u32::try_from(out.len()).map_err(|_| "PDB file exceeds 4 GiB")?;
        out[78 + i * 8..82 + i * 8].copy_from_slice(&pos.to_be_bytes());
        out.extend_from_slice(rec);
    }
    debug_assert!(new_dir_end <= out.len());
    Ok(out)
}

fn encode_ereader_meta(fields: &[String; 5], with_prefix: bool) -> Vec<u8> {
    let mut out = Vec::new();
    if with_prefix {
        out.extend_from_slice(b"MeTaInFo\0");
    }
    for f in fields {
        for b in f.bytes().filter(|&b| b != 0) {
            out.push(b);
        }
        out.push(0);
    }
    out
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
    let ident: [u8; 8] = raw[60..68].try_into().map_err(|_| "Not a valid PDB file")?;
    if is_ereader(&ident) {
        let ranges = parse_record_ranges(&raw).ok_or("Corrupt or truncated PDB record table")?;
        let existing = find_ereader_meta_record(&raw, &ranges);
        let rec0_supports_meta_ptr = ranges
            .first()
            .is_some_and(|&(s0, e0)| is_ereader_132_unencrypted(&raw[s0..e0]));
        let (mut vals, with_prefix) = match existing {
            Some((idx, has_prefix)) => {
                let (s, e) = ranges[idx];
                let rec = &raw[s..e];
                let payload = if has_prefix { &rec[9..] } else { rec };
                (split_ereader_fields(payload), has_prefix)
            }
            None => (
                [
                    header_title(&raw),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                ],
                !rec0_supports_meta_ptr,
            ),
        };
        if let Some(title) = fields.get("title") {
            let header = sanitize_pdb_title(title);
            raw[..32].copy_from_slice(&header);
            vals[0] = title.trim().to_owned();
        }
        if let Some(authors) = fields.get("authors") {
            let list = crate::edit::split_authors(authors);
            vals[1] = crate::edit::join_authors(&list);
        }
        if let Some(publisher) = fields.get("publisher") {
            vals[3] = publisher.trim().to_owned();
        }
        if let Some(ids) = fields.get("identifiers") {
            let isbn = crate::edit::split_identifier_pairs(ids)?
                .into_iter()
                .find(|(k, v)| k == "isbn" && !v.trim().is_empty())
                .map(|(_, v)| v.trim().to_owned())
                .unwrap_or_default();
            vals[4] = isbn;
        }
        let encoded = encode_ereader_meta(&vals, with_prefix);
        let (replace_idx, rec0_ptr) = match existing {
            Some((idx, _)) => (Some(idx), None),
            None => {
                let ptr = if rec0_supports_meta_ptr {
                    Some(u16::try_from(ranges.len()).map_err(|_| "PDB record directory is full")?)
                } else {
                    None
                };
                (None, ptr)
            }
        };
        raw = rebuild_pdb_with_record(&raw, &ranges, replace_idx, encoded, rec0_ptr)?;
    } else if &ident == b"BOOKMTIT" || &ident == b"BOOKMTIU" {
        if let Some(k) = fields
            .keys()
            .find(|k| !TITLE_AND_AUTHORS.contains(&k.as_str()))
        {
            return Err(format!("Haodoo PDB cannot write {k}"));
        }
        let unicode = &ident == b"BOOKMTIU";
        let ranges =
            parse_record_ranges(&raw).ok_or("Corrupt or truncated Haodoo PDB record table")?;
        if let Some(authors) = fields.get("authors") {
            let list = crate::edit::split_authors(authors);
            let joined = crate::edit::join_authors(&list);
            if unicode && raw.get(35) == Some(&2) {
                let header = encode_haodoo_utf16le_header(&joined);
                raw[..34].copy_from_slice(&header);
            } else {
                let header = encode_haodoo_header(&joined, !unicode);
                raw[..32].copy_from_slice(&header);
            }
        }
        if let Some(title) = fields.get("title") {
            let &(s0, e0) = ranges
                .first()
                .ok_or("Corrupt Haodoo PDB: missing record 0")?;
            let updated_rec0 = edit_haodoo_rec0(&raw[s0..e0], title, unicode)?;
            raw = rebuild_pdb_with_record(&raw, &ranges, Some(0), updated_rec0, None)?;
        }
    } else if &ident == b"DataPlkr" {
        if let Some(k) = fields
            .keys()
            .find(|k| !TITLE_AND_AUTHORS.contains(&k.as_str()))
        {
            return Err(format!("Plucker PDB cannot write {k}"));
        }
        let ranges =
            parse_record_ranges(&raw).ok_or("Corrupt or truncated Plucker PDB record table")?;
        if let Some(meta_idx) = find_plucker_meta_record(&raw, &ranges) {
            let (ms, me) = ranges[meta_idx];
            let updated_meta = edit_plucker_meta_record(
                &raw[ms..me],
                fields.get("title").map(String::as_str),
                fields.get("authors").map(String::as_str),
            )?;
            if let Some(title) = fields.get("title") {
                let header = sanitize_pdb_title(title);
                raw[..32].copy_from_slice(&header);
            }
            raw = rebuild_pdb_with_record(&raw, &ranges, Some(meta_idx), updated_meta, None)?;
        } else {
            if fields.contains_key("authors") {
                return Err("Plucker PDB has no metadata record to store authors".into());
            }
            if let Some(title) = fields.get("title") {
                let header = sanitize_pdb_title(title);
                raw[..32].copy_from_slice(&header);
            }
        }
    } else {
        if let Some(k) = fields.keys().find(|k| !TITLE_ONLY.contains(&k.as_str())) {
            return Err(format!("PDB cannot write {k} for this subtype"));
        }
        if let Some(title) = fields.get("title") {
            let header = sanitize_pdb_title(title);
            raw[..32].copy_from_slice(&header);
        }
    }
    save_edited(path, |f| f.write_all(&raw).map_err(|e| e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_pdb(name: &str, ident: [u8; 8], records: &[&[u8]]) -> Vec<u8> {
        let count = records.len() as u16;
        let mut out = vec![0u8; 78 + records.len() * 8];
        let nb = name.as_bytes();
        let n = nb.len().min(31);
        out[..n].copy_from_slice(&nb[..n]);
        out[60..68].copy_from_slice(&ident);
        out[76..78].copy_from_slice(&count.to_be_bytes());
        for (i, rec) in records.iter().enumerate() {
            let off = out.len() as u32;
            out[78 + i * 8..82 + i * 8].copy_from_slice(&off.to_be_bytes());
            out.extend_from_slice(rec);
        }
        out
    }

    #[test]
    fn ereader_metainfo_reads_and_writes_preserving_copyright() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book.pdb");
        let rec0 = vec![0u8; 132];
        let meta_rec =
            b"MeTaInFo\0Old Title\0Ada Lovelace\0Copyright 1843\0Old Press\0978-0-14-044913-6\0";
        let bytes = build_pdb("Old_Title", *b"PNPdPPrs", &[&rec0, b"body", meta_rec]);
        fs::write(&path, bytes).unwrap();

        let m = read(&path).unwrap();
        assert_eq!(m.title, "Old Title");
        assert_eq!(m.authors, vec!["Ada Lovelace"]);
        assert_eq!(m.publisher.as_deref(), Some("Old Press"));
        assert_eq!(
            m.identifiers.get("isbn").map(String::as_str),
            Some("9780140449136")
        );

        edit(
            &path,
            &BTreeMap::from([
                ("title".into(), "New Title".into()),
                ("authors".into(), "Grace Hopper & Alan Turing".into()),
                ("publisher".into(), "New Press".into()),
                ("identifiers".into(), "isbn:9780306406157".into()),
            ]),
        )
        .unwrap();
        let m2 = read(&path).unwrap();
        assert_eq!(m2.title, "New Title");
        assert_eq!(m2.authors, vec!["Grace Hopper", "Alan Turing"]);
        assert_eq!(m2.publisher.as_deref(), Some("New Press"));
        assert_eq!(
            m2.identifiers.get("isbn").map(String::as_str),
            Some("9780306406157")
        );
        // Copyright field must survive intact inside the updated record.
        let raw_after = fs::read(&path).unwrap();
        assert!(
            raw_after
                .windows(b"Copyright 1843".len())
                .any(|w| w == b"Copyright 1843")
        );
    }

    #[test]
    fn plucker_and_haodoo_updb_extract_title_and_author() {
        let dir = tempfile::tempdir().unwrap();

        // Plucker: rec0 has reserved pair (name_id=4 -> uid=9), data rec has uid=9 with author & title.
        let mut plkr_idx = Vec::new();
        plkr_idx.extend_from_slice(&1u16.to_be_bytes()); // uid
        plkr_idx.extend_from_slice(&2u16.to_be_bytes()); // version
        plkr_idx.extend_from_slice(&1u16.to_be_bytes()); // n_reserved
        plkr_idx.extend_from_slice(&4u16.to_be_bytes()); // metadata name_id
        plkr_idx.extend_from_slice(&9u16.to_be_bytes()); // metadata uid

        let mut plkr_meta = Vec::new();
        plkr_meta.extend_from_slice(&9u16.to_be_bytes()); // uid
        plkr_meta.extend_from_slice(&0u16.to_be_bytes()); // paragraphs
        plkr_meta.extend_from_slice(&0u16.to_be_bytes()); // size
        plkr_meta.push(14); // DATATYPE_METADATA
        plkr_meta.push(0); // flags
        plkr_meta.extend_from_slice(&2u16.to_be_bytes()); // 2 subrecords
        // Author "Jane Doe" (8 bytes = 4 words)
        plkr_meta.extend_from_slice(&0x0004u16.to_be_bytes());
        plkr_meta.extend_from_slice(&4u16.to_be_bytes());
        plkr_meta.extend_from_slice(b"Jane Doe");
        // Title "Plucker Book\0\0" (14 bytes = 7 words)
        plkr_meta.extend_from_slice(&0x0005u16.to_be_bytes());
        plkr_meta.extend_from_slice(&7u16.to_be_bytes());
        plkr_meta.extend_from_slice(b"Plucker Book\0\0");

        let plkr_path = dir.path().join("doc.pdb");
        fs::write(
            &plkr_path,
            build_pdb("Fallback", *b"DataPlkr", &[&plkr_idx, &plkr_meta]),
        )
        .unwrap();
        let pm = read(&plkr_path).unwrap();
        assert_eq!(pm.title, "Plucker Book");
        assert_eq!(pm.authors, vec!["Jane Doe"]);

        // Haodoo Unicode uPDB (`BOOKMTIU`).
        let mut haodoo_rec0 = b"        ".to_vec();
        for u in "海港筆記\x1b3\x1b第一章".encode_utf16() {
            haodoo_rec0.extend_from_slice(&u.to_le_bytes());
        }
        let updb_path = dir.path().join("haodoo.updb");
        fs::write(
            &updb_path,
            build_pdb("林海", *b"BOOKMTIU", &[&haodoo_rec0, b"chapter"]),
        )
        .unwrap();
        let hm = read(&updb_path).unwrap();
        assert_eq!(hm.title, "海港筆記");
        assert_eq!(hm.authors, vec!["林海"]);
    }

    #[test]
    fn ereader_new_metadata_has_no_prefix_and_shifts_app_sort_info_offsets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ereader_new.pdb");
        let mut rec0 = vec![0u8; 132];
        rec0[0..2].copy_from_slice(&2u16.to_be_bytes());
        let body = b"body text";
        // Build PDB with an 8-byte AppInfo and 8-byte SortInfo in the gap before rec0.
        let count = 2u16;
        let dir_end = 78 + usize::from(count) * 8; // 94
        let app_info_off = dir_end + 2; // 96
        let sort_info_off = app_info_off + 8; // 104
        let mut raw = vec![0u8; dir_end];
        raw[..8].copy_from_slice(b"OrigBook");
        raw[52..56].copy_from_slice(&(app_info_off as u32).to_be_bytes());
        raw[56..60].copy_from_slice(&(sort_info_off as u32).to_be_bytes());
        raw[60..68].copy_from_slice(b"PNPdPPrs");
        raw[76..78].copy_from_slice(&count.to_be_bytes());
        raw.extend_from_slice(&[0, 0]); // 2-byte pad
        raw.extend_from_slice(b"APPINFO!");
        raw.extend_from_slice(b"SORTINF!");
        let off0 = raw.len() as u32;
        raw[78..82].copy_from_slice(&off0.to_be_bytes());
        raw.extend_from_slice(&rec0);
        let off1 = raw.len() as u32;
        raw[86..90].copy_from_slice(&off1.to_be_bytes());
        raw.extend_from_slice(body);
        fs::write(&path, &raw).unwrap();

        edit(
            &path,
            &BTreeMap::from([
                ("title".into(), "My Title".into()),
                ("authors".into(), "Ada Lovelace".into()),
                ("publisher".into(), "Press".into()),
                ("identifiers".into(), "isbn:9780140449136".into()),
            ]),
        )
        .unwrap();

        let after = fs::read(&path).unwrap();
        // appInfoID and sortInfoID shifted by +8 and still point to original payloads.
        let new_app = be_u32(&after, 52).unwrap() as usize;
        let new_sort = be_u32(&after, 56).unwrap() as usize;
        assert_eq!(new_app, app_info_off + 8);
        assert_eq!(new_sort, sort_info_off + 8);
        assert_eq!(&after[new_app..new_app + 8], b"APPINFO!");
        assert_eq!(&after[new_sort..new_sort + 8], b"SORTINF!");

        // Style 3 pointer set in rec0, and record 2 starts directly with title (NO MeTaInFo\0 prefix).
        let ranges = parse_record_ranges(&after).unwrap();
        assert_eq!(ranges.len(), 3);
        let rec0_after = &after[ranges[0].0..ranges[0].1];
        assert_eq!(be_u16(rec0_after, 24), Some(1));
        assert_eq!(be_u16(rec0_after, 44), Some(2));
        let meta_rec = &after[ranges[2].0..ranges[2].1];
        assert!(
            !meta_rec.starts_with(b"MeTaInFo"),
            "Style 3 metadata record must not prepend MeTaInFo prefix: {:?}",
            String::from_utf8_lossy(meta_rec)
        );
        let fields_split: Vec<&str> = meta_rec
            .split(|&b| b == 0)
            .map(|p| std::str::from_utf8(p).unwrap())
            .collect();
        assert_eq!(
            fields_split,
            vec!["My Title", "Ada Lovelace", "", "Press", "9780140449136", ""]
        );

        let m = read(&path).unwrap();
        assert_eq!(m.title, "My Title");
        assert_eq!(m.authors, vec!["Ada Lovelace"]);
        assert_eq!(m.publisher.as_deref(), Some("Press"));
        assert_eq!(
            m.identifiers.get("isbn").map(String::as_str),
            Some("9780140449136")
        );
    }

    #[test]
    fn ereader_rejects_corrupt_app_info_offset_and_supports_short_rec0_prefix() {
        let dir = tempfile::tempdir().unwrap();

        // Corrupt appInfoID pointing past rec0 start must error cleanly without modifying the file.
        let corrupt_path = dir.path().join("corrupt.pdb");
        let rec0 = vec![0u8; 132];
        let mut corrupt = build_pdb("Book", *b"PNPdPPrs", &[&rec0, b"body"]);
        corrupt[52..56].copy_from_slice(&200u32.to_be_bytes());
        fs::write(&corrupt_path, &corrupt).unwrap();
        assert!(
            edit(
                &corrupt_path,
                &BTreeMap::from([("title".into(), "Changed".into())])
            )
            .is_err()
        );
        assert_eq!(fs::read(&corrupt_path).unwrap(), corrupt);

        // Short rec0 (< 46 bytes) with no existing metadata writes Style 1 MeTaInFo\0 record.
        let short_path = dir.path().join("short_rec0.pdb");
        let short_rec0 = vec![0u8; 20];
        fs::write(
            &short_path,
            build_pdb("Short", *b"PNPdPPrs", &[&short_rec0, b"body"]),
        )
        .unwrap();
        edit(
            &short_path,
            &BTreeMap::from([
                ("title".into(), "Short Title".into()),
                ("authors".into(), "Grace Hopper".into()),
            ]),
        )
        .unwrap();
        let after = fs::read(&short_path).unwrap();
        let ranges = parse_record_ranges(&after).unwrap();
        assert!(after[ranges[2].0..ranges[2].1].starts_with(b"MeTaInFo\0"));
        let m = read(&short_path).unwrap();
        assert_eq!(m.title, "Short Title");
        assert_eq!(m.authors, vec!["Grace Hopper"]);
    }

    #[test]
    fn haodoo_updb_and_pdb_edit_title_and_authors_without_corruption() {
        let dir = tempfile::tempdir().unwrap();

        // Haodoo Unicode uPDB (`BOOKMTIU`)
        let mut rec0 = b"        ".to_vec();
        for u in "Original Title\x1b3\x1b第一章".encode_utf16() {
            rec0.extend_from_slice(&u.to_le_bytes());
        }
        let updb = dir.path().join("haodoo.updb");
        fs::write(
            &updb,
            build_pdb("OrigAuthor", *b"BOOKMTIU", &[&rec0, b"chapter"]),
        )
        .unwrap();

        // Editing title must update rec0[8..] and preserve raw[..32] author and TOC!
        edit(
            &updb,
            &BTreeMap::from([("title".into(), "New Title".into())]),
        )
        .unwrap();
        let m1 = read(&updb).unwrap();
        assert_eq!(m1.title, "New Title");
        assert_eq!(m1.authors, vec!["OrigAuthor"]);
        let raw1 = fs::read(&updb).unwrap();
        let ranges1 = parse_record_ranges(&raw1).unwrap();
        let rec0_body = &raw1[ranges1[0].0 + 8..ranges1[0].1];
        let (decoded_rec0, _) = encoding_rs::UTF_16LE.decode_without_bom_handling(rec0_body);
        assert_eq!(decoded_rec0, "New Title\x1b3\x1b第一章");

        // Editing authors updates raw[..32] and preserves rec0 title.
        edit(&updb, &BTreeMap::from([("authors".into(), "林海".into())])).unwrap();
        let m2 = read(&updb).unwrap();
        assert_eq!(m2.title, "New Title");
        assert_eq!(m2.authors, vec!["林海"]);

        // Unsupported field on Haodoo returns Err.
        assert!(
            edit(
                &updb,
                &BTreeMap::from([("publisher".into(), "Press".into())])
            )
            .is_err()
        );

        // Haodoo Big5 PDB (`BOOKMTIT`)
        let mut big5_rec0 = b"        ".to_vec();
        big5_rec0.extend_from_slice(&encoding_rs::BIG5.encode("舊書名").0);
        big5_rec0.push(0x1b);
        big5_rec0.extend_from_slice(b"2");
        let big5_pdb = dir.path().join("haodoo.pdb");
        let mut raw_big5 = build_pdb("OldAuth", *b"BOOKMTIT", &[&big5_rec0, b"body"]);
        raw_big5[..32].copy_from_slice(&encode_haodoo_header("舊作者", true));
        fs::write(&big5_pdb, raw_big5).unwrap();
        edit(
            &big5_pdb,
            &BTreeMap::from([
                ("title".into(), "新書名".into()),
                ("authors".into(), "新作者".into()),
            ]),
        )
        .unwrap();
        let bm = read(&big5_pdb).unwrap();
        assert_eq!(bm.title, "新書名");
        assert_eq!(bm.authors, vec!["新作者"]);
    }

    #[test]
    fn plucker_edits_native_metadata_record_and_palmdoc_rejects_non_title() {
        let dir = tempfile::tempdir().unwrap();

        let mut plkr_idx = Vec::new();
        plkr_idx.extend_from_slice(&1u16.to_be_bytes());
        plkr_idx.extend_from_slice(&2u16.to_be_bytes());
        plkr_idx.extend_from_slice(&1u16.to_be_bytes());
        plkr_idx.extend_from_slice(&4u16.to_be_bytes());
        plkr_idx.extend_from_slice(&9u16.to_be_bytes());

        let mut plkr_meta = Vec::new();
        plkr_meta.extend_from_slice(&9u16.to_be_bytes());
        plkr_meta.extend_from_slice(&0u16.to_be_bytes());
        plkr_meta.extend_from_slice(&0u16.to_be_bytes());
        plkr_meta.push(14);
        plkr_meta.push(0);
        plkr_meta.extend_from_slice(&3u16.to_be_bytes()); // 3 subrecords: CharSet + Author + Title
        // Unknown/other subrecord 0x0001 (CharSet = 106 UTF-8) must be preserved.
        plkr_meta.extend_from_slice(&0x0001u16.to_be_bytes());
        plkr_meta.extend_from_slice(&1u16.to_be_bytes());
        plkr_meta.extend_from_slice(&106u16.to_be_bytes());
        plkr_meta.extend_from_slice(&0x0004u16.to_be_bytes());
        plkr_meta.extend_from_slice(&4u16.to_be_bytes());
        plkr_meta.extend_from_slice(b"Jane Doe");
        plkr_meta.extend_from_slice(&0x0005u16.to_be_bytes());
        plkr_meta.extend_from_slice(&7u16.to_be_bytes());
        plkr_meta.extend_from_slice(b"Plucker Book\0\0");

        let plkr_path = dir.path().join("plucker.pdb");
        fs::write(
            &plkr_path,
            build_pdb("Fallback", *b"DataPlkr", &[&plkr_idx, &plkr_meta]),
        )
        .unwrap();

        edit(
            &plkr_path,
            &BTreeMap::from([
                ("title".into(), "Updated Title".into()),
                ("authors".into(), "Updated Author".into()),
            ]),
        )
        .unwrap();
        let pm = read(&plkr_path).unwrap();
        assert_eq!(pm.title, "Updated Title");
        assert_eq!(pm.authors, vec!["Updated Author"]);
        // Verify preserved CharSet subrecord 0x0001 (106) still sits in metadata record.
        let after = fs::read(&plkr_path).unwrap();
        let ranges = parse_record_ranges(&after).unwrap();
        let meta_rec = &after[ranges[1].0..ranges[1].1];
        assert_eq!(be_u16(meta_rec, 8), Some(3));
        assert_eq!(be_u16(meta_rec, 10), Some(0x0001));
        assert_eq!(be_u16(meta_rec, 14), Some(106));

        // Unsupported field on Plucker errors cleanly.
        assert!(
            edit(
                &plkr_path,
                &BTreeMap::from([("publisher".into(), "Press".into())])
            )
            .is_err()
        );

        // PalmDOC (`TEXtREAd`) only supports title; authors/publisher/identifiers must return Err.
        let palmdoc = dir.path().join("palmdoc.pdb");
        fs::write(
            &palmdoc,
            build_pdb("OldDoc", *b"TEXtREAd", &[&[0u8; 16], b"text"]),
        )
        .unwrap();
        assert!(
            edit(
                &palmdoc,
                &BTreeMap::from([("authors".into(), "Unsupported".into())])
            )
            .is_err()
        );
        edit(
            &palmdoc,
            &BTreeMap::from([("title".into(), "NewDoc".into())]),
        )
        .unwrap();
        assert_eq!(read(&palmdoc).unwrap().title, "NewDoc");
    }

    #[test]
    fn cp1252_header_titles_ereader_utf8_drm_202_guard_and_author_tweak_split() {
        let dir = tempfile::tempdir().unwrap();

        // 1. PalmDOC & zTXT CP1252 header titles decode cleanly instead of U+FFFD.
        let mut palmdoc_bytes = build_pdb("placeholder", *b"TEXtREAd", &[&[0u8; 16], b"text"]);
        palmdoc_bytes[..32].fill(0);
        palmdoc_bytes[..14].copy_from_slice(b"Les Mis\xe9rables");
        let palmdoc_path = dir.path().join("cp1252_palmdoc.pdb");
        fs::write(&palmdoc_path, &palmdoc_bytes).unwrap();
        assert_eq!(read(&palmdoc_path).unwrap().title, "Les Misérables");

        let mut ztxt_bytes = build_pdb("placeholder", *b"zTXTGPlm", &[&[0u8; 16], b"text"]);
        ztxt_bytes[..32].fill(0);
        ztxt_bytes[..9].copy_from_slice(b"Caf\xe9 zTXT");
        let ztxt_path = dir.path().join("cp1252_ztxt.pdb");
        fs::write(&ztxt_path, &ztxt_bytes).unwrap();
        assert_eq!(read(&ztxt_path).unwrap().title, "Café zTXT");

        // 2. Metadata-less eReader CP1252 header preserves accented title when editing authors,
        //    and non-CP1252 UTF-8 title/authors roundtrip cleanly without &#NNNN; HTML entities.
        let mut ereader_rec0 = vec![0u8; 132];
        ereader_rec0[0..2].copy_from_slice(&2u16.to_be_bytes());
        let mut ereader_bytes = build_pdb("placeholder", *b"PNPdPPrs", &[&ereader_rec0, b"body"]);
        ereader_bytes[..32].fill(0);
        ereader_bytes[..4].copy_from_slice(b"Caf\xe9");
        let ereader_path = dir.path().join("ereader_utf8.pdb");
        fs::write(&ereader_path, &ereader_bytes).unwrap();

        edit(
            &ereader_path,
            &BTreeMap::from([("authors".into(), "Ada Lovelace".into())]),
        )
        .unwrap();
        assert_eq!(read(&ereader_path).unwrap().title, "Café");

        edit(
            &ereader_path,
            &BTreeMap::from([
                ("title".into(), "Война и мир".into()),
                ("authors".into(), "Stanisław Lem".into()),
            ]),
        )
        .unwrap();
        let after_utf8 = fs::read(&ereader_path).unwrap();
        assert!(
            !after_utf8.windows(2).any(|w| w == b"&#"),
            "eReader metadata must not emit HTML character entities"
        );
        let m_utf8 = read(&ereader_path).unwrap();
        assert_eq!(m_utf8.title, "Война и мир");
        assert_eq!(m_utf8.authors, vec!["Stanisław Lem"]);

        // 3. eReader 202-byte DRM header (compression=260) must NOT match Style 3 on read or edit.
        let mut drm_rec0 = vec![0u8; 202];
        drm_rec0[0..2].copy_from_slice(&260u16.to_be_bytes());
        drm_rec0[24..26].copy_from_slice(&1u16.to_be_bytes());
        drm_rec0[44..46].copy_from_slice(&1u16.to_be_bytes());
        let drm_path = dir.path().join("drm_202.pdb");
        fs::write(
            &drm_path,
            build_pdb(
                "DRM Book",
                *b"PNRdPPrs",
                &[&drm_rec0, b"\xaa\xbb\xcc\xdd\xee"],
            ),
        )
        .unwrap();
        assert_eq!(read(&drm_path).unwrap().title, "DRM Book");

        edit(
            &drm_path,
            &BTreeMap::from([("title".into(), "Edited DRM".into())]),
        )
        .unwrap();
        let drm_after = fs::read(&drm_path).unwrap();
        let drm_ranges = parse_record_ranges(&drm_after).unwrap();
        assert_eq!(
            &drm_after[drm_ranges[0].0..drm_ranges[0].1],
            drm_rec0.as_slice()
        );
        assert!(drm_after[drm_ranges[2].0..drm_ranges[2].1].starts_with(b"MeTaInFo\0"));
        assert_eq!(read(&drm_path).unwrap().title, "Edited DRM");

        // 4. eReader author read splits "and" via split_authors_with_tweak.
        let split_meta = b"MeTaInFo\0Coauthored\0Alice Smith and Bob Jones\0\0\0\0";
        let split_path = dir.path().join("ereader_split.pdb");
        fs::write(
            &split_path,
            build_pdb(
                "Coauthored",
                *b"PNPdPPrs",
                &[&ereader_rec0, b"body", split_meta],
            ),
        )
        .unwrap();
        assert_eq!(
            read(&split_path).unwrap().authors,
            vec!["Alice Smith", "Bob Jones"]
        );
    }

    #[test]
    fn plucker_charset_pubdate_utf8_upgrade_and_haodoo_nul_trim() {
        let dir = tempfile::tempdir().unwrap();

        // 1. Plucker with 0x0001=17 (Shift-JIS), Shift-JIS author/title, and 0x0006 PublicationDate.
        let mut plkr_idx = Vec::new();
        plkr_idx.extend_from_slice(&1u16.to_be_bytes());
        plkr_idx.extend_from_slice(&2u16.to_be_bytes());
        plkr_idx.extend_from_slice(&1u16.to_be_bytes());
        plkr_idx.extend_from_slice(&4u16.to_be_bytes());
        plkr_idx.extend_from_slice(&9u16.to_be_bytes());

        let pad_words = |raw: &[u8]| -> Vec<u8> {
            let mut v = raw.to_vec();
            v.push(0);
            if !v.len().is_multiple_of(2) {
                v.push(0);
            }
            v
        };
        let sjis_author = pad_words(&encoding_rs::SHIFT_JIS.encode("夏目漱石").0);
        let sjis_title = pad_words(&encoding_rs::SHIFT_JIS.encode("吾輩は猫である").0);

        let mut plkr_meta = Vec::new();
        plkr_meta.extend_from_slice(&9u16.to_be_bytes());
        plkr_meta.extend_from_slice(&0u16.to_be_bytes());
        plkr_meta.extend_from_slice(&0u16.to_be_bytes());
        plkr_meta.push(14);
        plkr_meta.push(0);
        plkr_meta.extend_from_slice(&4u16.to_be_bytes());
        // Put 0x0005 before 0x0001 to confirm pre-scan of 0x0001 CharSet.
        plkr_meta.extend_from_slice(&0x0005u16.to_be_bytes());
        plkr_meta.extend_from_slice(&((sjis_title.len() / 2) as u16).to_be_bytes());
        plkr_meta.extend_from_slice(&sjis_title);
        plkr_meta.extend_from_slice(&0x0004u16.to_be_bytes());
        plkr_meta.extend_from_slice(&((sjis_author.len() / 2) as u16).to_be_bytes());
        plkr_meta.extend_from_slice(&sjis_author);
        plkr_meta.extend_from_slice(&0x0001u16.to_be_bytes());
        plkr_meta.extend_from_slice(&1u16.to_be_bytes());
        plkr_meta.extend_from_slice(&17u16.to_be_bytes());
        plkr_meta.extend_from_slice(&0x0006u16.to_be_bytes());
        plkr_meta.extend_from_slice(&2u16.to_be_bytes());
        plkr_meta.extend_from_slice(&3_187_324_800u32.to_be_bytes());

        let sjis_path = dir.path().join("plucker_sjis.pdb");
        fs::write(
            &sjis_path,
            build_pdb("Fallback", *b"DataPlkr", &[&plkr_idx, &plkr_meta]),
        )
        .unwrap();

        let m = read(&sjis_path).unwrap();
        assert_eq!(m.title, "吾輩は猫である");
        assert_eq!(m.authors, vec!["夏目漱石"]);
        assert_eq!(m.pubdate.as_deref(), Some("2004-12-31T08:00:00+00:00"));

        // Editing ONLY title to non-ASCII UTF-8 upgrades 0x0001 -> 106 and preserves untouched
        // author (re-encoded from Shift-JIS to UTF-8) and pubdate.
        edit(
            &sjis_path,
            &BTreeMap::from([("title".into(), "坊っちゃん".into())]),
        )
        .unwrap();
        let m2 = read(&sjis_path).unwrap();
        assert_eq!(m2.title, "坊っちゃん");
        assert_eq!(m2.authors, vec!["夏目漱石"]);
        assert_eq!(m2.pubdate.as_deref(), Some("2004-12-31T08:00:00+00:00"));

        let after = fs::read(&sjis_path).unwrap();
        let ranges = parse_record_ranges(&after).unwrap();
        let meta_rec = &after[ranges[1].0..ranges[1].1];
        let mut pos = 10usize;
        let count = usize::from(be_u16(meta_rec, 8).unwrap());
        let mut charset_val = None;
        for _ in 0..count {
            let kind = be_u16(meta_rec, pos).unwrap();
            let words = usize::from(be_u16(meta_rec, pos + 2).unwrap());
            pos += 4;
            if kind == 0x0001 {
                charset_val = be_u16(meta_rec, pos);
            }
            pos += words * 2;
        }
        assert_eq!(charset_val, Some(106));

        // 2. Plucker author read splits "with" via split_authors_with_tweak.
        let mut split_meta = Vec::new();
        split_meta.extend_from_slice(&9u16.to_be_bytes());
        split_meta.extend_from_slice(&0u16.to_be_bytes());
        split_meta.extend_from_slice(&0u16.to_be_bytes());
        split_meta.push(14);
        split_meta.push(0);
        split_meta.extend_from_slice(&1u16.to_be_bytes());
        let author_bytes = pad_words(b"Alice Smith, with Bob Jones");
        split_meta.extend_from_slice(&0x0004u16.to_be_bytes());
        split_meta.extend_from_slice(&((author_bytes.len() / 2) as u16).to_be_bytes());
        split_meta.extend_from_slice(&author_bytes);
        let plkr_split_path = dir.path().join("plucker_split.pdb");
        fs::write(
            &plkr_split_path,
            build_pdb("Split", *b"DataPlkr", &[&plkr_idx, &split_meta]),
        )
        .unwrap();
        assert_eq!(
            read(&plkr_split_path).unwrap().authors,
            vec!["Alice Smith", "Bob Jones"]
        );

        // 3. Haodoo Unicode (BOOKMTIU) truncates NUL bytes in UTF-16LE record 0 segments.
        let mut haodoo_rec0 = b"        ".to_vec();
        for u in "海港\0\x1b1\x1b第一章".encode_utf16() {
            haodoo_rec0.extend_from_slice(&u.to_le_bytes());
        }
        let nul_updb = dir.path().join("haodoo_nul.updb");
        fs::write(
            &nul_updb,
            build_pdb("林海", *b"BOOKMTIU", &[&haodoo_rec0, b"chapter"]),
        )
        .unwrap();
        assert_eq!(read(&nul_updb).unwrap().title, "海港");

        // 4. Haodoo BOOKMTIU v2 (raw[35] == 2) decodes UTF-16LE author from raw[..34].
        for author in ["林海", "Ada Lovelace"] {
            let mut rec0 = b"        ".to_vec();
            for u in "海港物語\x1b1\x1b第一章".encode_utf16() {
                rec0.extend_from_slice(&u.to_le_bytes());
            }
            let mut pdb_bytes = build_pdb("", *b"BOOKMTIU", &[&rec0, b"chapter"]);
            let mut utf16_author = Vec::new();
            for u in author.encode_utf16() {
                utf16_author.extend_from_slice(&u.to_le_bytes());
            }
            pdb_bytes[..34].fill(0);
            pdb_bytes[..utf16_author.len()].copy_from_slice(&utf16_author);
            pdb_bytes[35] = 2;
            let v2_path = dir.path().join(format!("haodoo_v2_{}.updb", author.len()));
            fs::write(&v2_path, &pdb_bytes).unwrap();
            let meta = read(&v2_path).unwrap();
            assert_eq!(meta.title, "海港物語");
            assert_eq!(meta.authors, vec![author]);
        }

        // 5. Plucker falls back to scanning records 1.. for DATATYPE_METADATA (type == 10)
        //    when rec0 omits reserved name_id == 4.
        let mut rec0_no_reserved = Vec::new();
        rec0_no_reserved.extend_from_slice(&1u16.to_be_bytes()); // uid
        rec0_no_reserved.extend_from_slice(&2u16.to_be_bytes()); // version
        rec0_no_reserved.extend_from_slice(&0u16.to_be_bytes()); // n_reserved = 0
        let mut meta_type10 = Vec::new();
        meta_type10.extend_from_slice(&42u16.to_be_bytes()); // uid
        meta_type10.extend_from_slice(&0u16.to_be_bytes()); // paragraphs
        meta_type10.extend_from_slice(&0u16.to_be_bytes()); // size
        meta_type10.push(10); // DATATYPE_METADATA
        meta_type10.push(0); // flags
        meta_type10.extend_from_slice(&2u16.to_be_bytes()); // 2 subrecords
        let t_bytes = pad_words(b"Fallback Plucker Title");
        meta_type10.extend_from_slice(&0x0005u16.to_be_bytes());
        meta_type10.extend_from_slice(&((t_bytes.len() / 2) as u16).to_be_bytes());
        meta_type10.extend_from_slice(&t_bytes);
        let a_bytes = pad_words(b"Grace Hopper");
        meta_type10.extend_from_slice(&0x0004u16.to_be_bytes());
        meta_type10.extend_from_slice(&((a_bytes.len() / 2) as u16).to_be_bytes());
        meta_type10.extend_from_slice(&a_bytes);
        let fallback_plkr = dir.path().join("plucker_type10_fallback.pdb");
        fs::write(
            &fallback_plkr,
            build_pdb("Header", *b"DataPlkr", &[&rec0_no_reserved, &meta_type10]),
        )
        .unwrap();
        let fallback_meta = read(&fallback_plkr).unwrap();
        assert_eq!(fallback_meta.title, "Fallback Plucker Title");
        assert_eq!(fallback_meta.authors, vec!["Grace Hopper"]);
    }

    #[test]
    fn haodoo_bookmtiu_v2_edit_authors_utf16le_roundtrip_and_truncation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("haodoo_v2.updb");

        let mut rec0 = b"        ".to_vec();
        for u in "海港物語".encode_utf16() {
            rec0.extend_from_slice(&u.to_le_bytes());
        }
        rec0.extend_from_slice(b"\x1b\x001\x1b\x00");
        for u in "第一章".encode_utf16() {
            rec0.extend_from_slice(&u.to_le_bytes());
        }

        let mut raw = build_pdb("", *b"BOOKMTIU", &[&rec0, b"chapter"]);
        // Pre-fill raw[..34] with non-zero bytes (including bytes 32..34) to confirm full zero-padding.
        raw[..34].fill(0x55);
        raw[34] = 0;
        raw[35] = 2;
        fs::write(&path, &raw).unwrap();

        // 1. ASCII author encodes as UTF-16LE into raw[..34] and zero-pads through byte 33.
        edit(
            &path,
            &BTreeMap::from([("authors".into(), "Ada Lovelace".into())]),
        )
        .unwrap();
        let after_ascii = fs::read(&path).unwrap();
        assert_eq!(after_ascii[35], 2);
        let expected_ascii: Vec<u8> = "Ada Lovelace"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(
            &after_ascii[..expected_ascii.len()],
            expected_ascii.as_slice()
        );
        assert!(
            after_ascii[expected_ascii.len()..34]
                .iter()
                .all(|&b| b == 0)
        );
        let meta_ascii = read(&path).unwrap();
        assert_eq!(meta_ascii.title, "海港物語");
        assert_eq!(meta_ascii.authors, vec!["Ada Lovelace"]);

        // 2. Shorter CJK author replaces old bytes completely and zero-pads bytes 4..34.
        edit(&path, &BTreeMap::from([("authors".into(), "林海".into())])).unwrap();
        let after_cjk = fs::read(&path).unwrap();
        assert_eq!(after_cjk[35], 2);
        let expected_cjk: Vec<u8> = "林海".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(&after_cjk[..4], expected_cjk.as_slice());
        assert!(after_cjk[4..34].iter().all(|&b| b == 0));
        let meta_cjk = read(&path).unwrap();
        assert_eq!(meta_cjk.title, "海港物語");
        assert_eq!(meta_cjk.authors, vec!["林海"]);

        // 3. Long CJK author (> 17 UTF-16 code units) truncates cleanly at 17 chars (34 bytes).
        let long_cjk = "一二三四五六七八九十甲乙丙丁戊己庚辛壬癸";
        edit(
            &path,
            &BTreeMap::from([("authors".into(), long_cjk.into())]),
        )
        .unwrap();
        let meta_long = read(&path).unwrap();
        assert_eq!(
            meta_long.authors,
            vec!["一二三四五六七八九十甲乙丙丁戊己庚"]
        );

        // 4. Surrogate-pair boundary safety: 16 BMP chars (32 bytes) + 4-byte emoji (😀) must NOT
        //    emit a dangling high surrogate in bytes 32..34; those 2 bytes stay zero-padded.
        let boundary_surrogate = format!("{}😀後", "一二三四五六七八九十甲乙丙丁戊己");
        edit(
            &path,
            &BTreeMap::from([("authors".into(), boundary_surrogate)]),
        )
        .unwrap();
        let after_boundary = fs::read(&path).unwrap();
        assert_eq!(&after_boundary[32..34], &[0, 0]);
        let meta_boundary = read(&path).unwrap();
        assert_eq!(
            meta_boundary.authors,
            vec!["一二三四五六七八九十甲乙丙丁戊己"]
        );
        assert!(!meta_boundary.authors[0].contains('\u{FFFD}'));

        // 5. Surrogate pair that fits exactly (15 BMP chars = 30 bytes + 😀 = 4 bytes = 34 bytes)
        //    survives intact alongside a simultaneous title edit.
        let exact_surrogate = format!("{}😀後", "一二三四五六七八九十甲乙丙丁戊");
        edit(
            &path,
            &BTreeMap::from([
                ("title".into(), "新海港物語".into()),
                ("authors".into(), exact_surrogate),
            ]),
        )
        .unwrap();
        let after_both = fs::read(&path).unwrap();
        assert_eq!(after_both[35], 2);
        let meta_both = read(&path).unwrap();
        assert_eq!(meta_both.title, "新海港物語");
        assert_eq!(meta_both.authors, vec!["一二三四五六七八九十甲乙丙丁戊😀"]);
    }

    #[test]
    fn ereader_device_target_preserves_embedded_isbn_when_identifiers_lack_isbn() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ereader_device.pdb");
        let rec0 = vec![0u8; 132];
        let meta_rec =
            b"MeTaInFo\0Old Title\0Ada Lovelace\0Copyright 1843\0Old Press\09780140449136\0";
        fs::write(
            &path,
            build_pdb("Old_Title", *b"PNPdPPrs", &[&rec0, b"body", meta_rec]),
        )
        .unwrap();

        // Device target (apply_null=False) with non-ISBN identifiers must preserve embedded ISBN.
        crate::edit_library_metadata(
            &path,
            BTreeMap::from([
                ("title".into(), "Device Title".into()),
                ("identifiers".into(), "goodreads:12345".into()),
            ]),
            None,
            crate::MetadataTarget::Device,
        )
        .unwrap();
        let after_device = read(&path).unwrap();
        assert_eq!(after_device.title, "Device Title");
        assert_eq!(
            after_device.identifiers.get("isbn").map(String::as_str),
            Some("9780140449136")
        );

        // Device target with a non-empty ISBN updates the embedded ISBN.
        crate::edit_library_metadata(
            &path,
            BTreeMap::from([(
                "identifiers".into(),
                "goodreads:12345, isbn:9780306406157".into(),
            )]),
            None,
            crate::MetadataTarget::Device,
        )
        .unwrap();
        let after_isbn = read(&path).unwrap();
        assert_eq!(
            after_isbn.identifiers.get("isbn").map(String::as_str),
            Some("9780306406157")
        );

        // Library target (apply_null=True) with non-ISBN identifiers clears the embedded ISBN.
        crate::edit_library_metadata(
            &path,
            BTreeMap::from([("identifiers".into(), "goodreads:12345".into())]),
            None,
            crate::MetadataTarget::Library,
        )
        .unwrap();
        let after_library = read(&path).unwrap();
        assert_eq!(after_library.identifiers.get("isbn"), None);
    }
}
