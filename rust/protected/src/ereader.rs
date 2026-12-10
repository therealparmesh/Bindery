//! Unlock legacy eReader PDB (`PNPdPPrs` / `PNRdPPrs`) ebooks into `.pmlz` archives.
use super::*;
use flate2::read::ZlibDecoder;
use sha1::{Digest as _, Sha1};
use std::io::Read;

// Standard FIPS 46-3 DES tables for pure-Rust ECB decryption.
const IP: [u8; 64] = [
    58, 50, 42, 34, 26, 18, 10, 2, 60, 52, 44, 36, 28, 20, 12, 4, 62, 54, 46, 38, 30, 22, 14, 6,
    64, 56, 48, 40, 32, 24, 16, 8, 57, 49, 41, 33, 25, 17, 9, 1, 59, 51, 43, 35, 27, 19, 11, 3, 61,
    53, 45, 37, 29, 21, 13, 5, 63, 55, 47, 39, 31, 23, 15, 7,
];
const FP: [u8; 64] = [
    40, 8, 48, 16, 56, 24, 64, 32, 39, 7, 47, 15, 55, 23, 63, 31, 38, 6, 46, 14, 54, 22, 62, 30,
    37, 5, 45, 13, 53, 21, 61, 29, 36, 4, 44, 12, 52, 20, 60, 28, 35, 3, 43, 11, 51, 19, 59, 27,
    34, 2, 42, 10, 50, 18, 58, 26, 33, 1, 41, 9, 49, 17, 57, 25,
];
const E: [u8; 48] = [
    32, 1, 2, 3, 4, 5, 4, 5, 6, 7, 8, 9, 8, 9, 10, 11, 12, 13, 12, 13, 14, 15, 16, 17, 16, 17, 18,
    19, 20, 21, 20, 21, 22, 23, 24, 25, 24, 25, 26, 27, 28, 29, 28, 29, 30, 31, 32, 1,
];
const P: [u8; 32] = [
    16, 7, 20, 21, 29, 12, 28, 17, 1, 15, 23, 26, 5, 18, 31, 10, 2, 8, 24, 14, 32, 27, 3, 9, 19,
    13, 30, 6, 22, 11, 4, 25,
];
const PC1: [u8; 56] = [
    57, 49, 41, 33, 25, 17, 9, 1, 58, 50, 42, 34, 26, 18, 10, 2, 59, 51, 43, 35, 27, 19, 11, 3, 60,
    52, 44, 36, 63, 55, 47, 39, 31, 23, 15, 7, 62, 54, 46, 38, 30, 22, 14, 6, 61, 53, 45, 37, 29,
    21, 13, 5, 28, 20, 12, 4,
];
const PC2: [u8; 48] = [
    14, 17, 11, 24, 1, 5, 3, 28, 15, 6, 21, 10, 23, 19, 12, 4, 26, 8, 16, 7, 27, 20, 13, 2, 41, 52,
    31, 37, 47, 55, 30, 40, 51, 45, 33, 48, 44, 49, 39, 56, 34, 53, 46, 42, 50, 36, 29, 32,
];
const SHIFTS: [u32; 16] = [1, 1, 2, 2, 2, 2, 2, 2, 1, 2, 2, 2, 2, 2, 2, 1];
const SBOX: [[u8; 64]; 8] = [
    [
        14, 4, 13, 1, 2, 15, 11, 8, 3, 10, 6, 12, 5, 9, 0, 7, 0, 15, 7, 4, 14, 2, 13, 1, 10, 6, 12,
        11, 9, 5, 3, 8, 4, 1, 14, 8, 13, 6, 2, 11, 15, 12, 9, 7, 3, 10, 5, 0, 15, 12, 8, 2, 4, 9,
        1, 7, 5, 11, 3, 14, 10, 0, 6, 13,
    ],
    [
        15, 1, 8, 14, 6, 11, 3, 4, 9, 7, 2, 13, 12, 0, 5, 10, 3, 13, 4, 7, 15, 2, 8, 14, 12, 0, 1,
        10, 6, 9, 11, 5, 0, 14, 7, 11, 10, 4, 13, 1, 5, 8, 12, 6, 9, 3, 2, 15, 13, 8, 10, 1, 3, 15,
        4, 2, 11, 6, 7, 12, 0, 5, 14, 9,
    ],
    [
        10, 0, 9, 14, 6, 3, 15, 5, 1, 13, 12, 7, 11, 4, 2, 8, 13, 7, 0, 9, 3, 4, 6, 10, 2, 8, 5,
        14, 12, 11, 15, 1, 13, 6, 4, 9, 8, 15, 3, 0, 11, 1, 2, 12, 5, 10, 14, 7, 1, 10, 13, 0, 6,
        9, 8, 7, 4, 15, 14, 3, 11, 5, 2, 12,
    ],
    [
        7, 13, 14, 3, 0, 6, 9, 10, 1, 2, 8, 5, 11, 12, 4, 15, 13, 8, 11, 5, 6, 15, 0, 3, 4, 7, 2,
        12, 1, 10, 14, 9, 10, 6, 9, 0, 12, 11, 7, 13, 15, 1, 3, 14, 5, 2, 8, 4, 3, 15, 0, 6, 10, 1,
        13, 8, 9, 4, 5, 11, 12, 7, 2, 14,
    ],
    [
        2, 12, 4, 1, 7, 10, 11, 6, 8, 5, 3, 15, 13, 0, 14, 9, 14, 11, 2, 12, 4, 7, 13, 1, 5, 0, 15,
        10, 3, 9, 8, 6, 4, 2, 1, 11, 10, 13, 7, 8, 15, 9, 12, 5, 6, 3, 0, 14, 11, 8, 12, 7, 1, 14,
        2, 13, 6, 15, 0, 9, 10, 4, 5, 3,
    ],
    [
        12, 1, 10, 15, 9, 2, 6, 8, 0, 13, 3, 4, 14, 7, 5, 11, 10, 15, 4, 2, 7, 12, 9, 5, 6, 1, 13,
        14, 0, 11, 3, 8, 9, 14, 15, 5, 2, 8, 12, 3, 7, 0, 4, 10, 1, 13, 11, 6, 4, 3, 2, 12, 9, 5,
        15, 10, 11, 14, 1, 7, 6, 0, 8, 13,
    ],
    [
        4, 11, 2, 14, 15, 0, 8, 13, 3, 12, 9, 7, 5, 10, 6, 1, 13, 0, 11, 7, 4, 9, 1, 10, 14, 3, 5,
        12, 2, 15, 8, 6, 1, 4, 11, 13, 12, 3, 7, 14, 10, 15, 6, 8, 0, 5, 9, 2, 6, 11, 13, 8, 1, 4,
        10, 7, 9, 5, 0, 15, 14, 2, 3, 12,
    ],
    [
        13, 2, 8, 4, 6, 15, 11, 1, 10, 9, 3, 14, 5, 0, 12, 7, 1, 15, 13, 8, 10, 3, 7, 4, 12, 5, 6,
        11, 0, 14, 9, 2, 7, 11, 4, 1, 9, 12, 14, 2, 0, 6, 10, 13, 15, 3, 5, 8, 2, 1, 14, 7, 4, 10,
        8, 13, 15, 12, 9, 0, 3, 5, 6, 11,
    ],
];

fn permute(input: u64, width: u32, table: &[u8]) -> u64 {
    let mut out = 0u64;
    for &pos in table {
        out = (out << 1) | ((input >> (width - u32::from(pos))) & 1);
    }
    out
}

fn des_subkeys(key: [u8; 8]) -> [u64; 16] {
    let k = u64::from_be_bytes(key);
    let cd = permute(k, 64, &PC1);
    let mut c = ((cd >> 28) & 0x0FFF_FFFF) as u32;
    let mut d = (cd & 0x0FFF_FFFF) as u32;
    let mut subkeys = [0u64; 16];
    for (i, &shift) in SHIFTS.iter().enumerate() {
        c = ((c << shift) | (c >> (28 - shift))) & 0x0FFF_FFFF;
        d = ((d << shift) | (d >> (28 - shift))) & 0x0FFF_FFFF;
        let combined = (u64::from(c) << 28) | u64::from(d);
        subkeys[i] = permute(combined, 56, &PC2);
    }
    subkeys
}

fn des_feistel(r: u32, subkey: u64) -> u32 {
    let expanded = permute(u64::from(r), 32, &E) ^ subkey;
    let mut out = 0u32;
    for (i, sbox) in SBOX.iter().enumerate() {
        let chunk = ((expanded >> (42 - 6 * i)) & 0x3F) as usize;
        let row = ((chunk & 0x20) >> 4) | (chunk & 0x01);
        let col = (chunk >> 1) & 0x0F;
        let val = u32::from(sbox[row * 16 + col]);
        out = (out << 4) | val;
    }
    permute(u64::from(out), 32, &P) as u32
}

fn des_ecb_decrypt(key: [u8; 8], data: &[u8]) -> Result<Vec<u8>> {
    if !data.len().is_multiple_of(8) {
        return Err("Invalid eReader encrypted block length".into());
    }
    let subkeys = des_subkeys(key);
    let mut out = Vec::with_capacity(data.len());
    for block in data.as_chunks::<8>().0 {
        let permuted = permute(u64::from_be_bytes(*block), 64, &IP);
        let mut l = (permuted >> 32) as u32;
        let mut r = permuted as u32;
        for &sk in subkeys.iter().rev() {
            let next_r = l ^ des_feistel(r, sk);
            l = r;
            r = next_r;
        }
        let pre = (u64::from(r) << 32) | u64::from(l);
        out.extend_from_slice(&permute(pre, 64, &FP).to_be_bytes());
    }
    Ok(out)
}

fn fix_key(raw: &[u8]) -> Result<[u8; 8]> {
    let bytes: [u8; 8] = raw
        .get(..8)
        .ok_or("Invalid eReader key length")?
        .try_into()?;
    let mut out = [0u8; 8];
    for (dst, &b) in out.iter_mut().zip(&bytes) {
        let parity =
            (b ^ (b << 1) ^ (b << 2) ^ (b << 3) ^ (b << 4) ^ (b << 5) ^ (b << 6) ^ (b << 7) ^ 0x80)
                & 0x80;
        *dst = b ^ parity;
    }
    Ok(out)
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(bytes);
    crc.sum()
}

fn parse_user_key(raw: &[u8]) -> Result<[u8; 8]> {
    if raw.len() == 8 {
        return Ok(raw.try_into().unwrap());
    }
    let text = std::str::from_utf8(raw)?.trim();
    if text.len() == 16 && text.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut out = [0u8; 8];
        for i in 0..8 {
            out[i] = u8::from_str_radix(&text[2 * i..2 * i + 2], 16)?;
        }
        return Ok(out);
    }
    let (name, cc) = if let Some((n, c)) = text.split_once(':') {
        (n.trim(), c.trim())
    } else {
        let mut lines = text.lines().map(str::trim).filter(|s| !s.is_empty());
        let (Some(n), Some(c)) = (lines.next(), lines.next()) else {
            return Err("Supply an 8-byte hex eReader key or Name and Card last 8 digits".into());
        };
        (n, c)
    };
    let clean_name: String = name
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .collect();
    let clean_cc = cc.replace(' ', "");
    if name.is_empty() || clean_cc.len() < 8 || !clean_cc.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Supply the reader name and the last eight card digits".into());
    }
    let tail = &clean_cc.as_bytes()[clean_cc.len() - 8..];
    let mut out = [0u8; 8];
    out[..4].copy_from_slice(&crc32(clean_name.as_bytes()).to_be_bytes());
    out[4..].copy_from_slice(&crc32(tail).to_be_bytes());
    Ok(out)
}

fn de_xor(text: &[u8], start: usize, table: &[u8]) -> Vec<u8> {
    if table.is_empty() {
        return text.to_vec();
    }
    let mut j = start % table.len();
    let mut out = Vec::with_capacity(text.len());
    for &b in text {
        out.push(b ^ table[j]);
        j += 1;
        if j == table.len() {
            j = 0;
        }
    }
    out
}

fn unshuffle(data: &[u8], shuf: usize) -> Vec<u8> {
    let mut r = vec![0u8; data.len()];
    let mut j = 0;
    for &b in data {
        j = (j + shuf) % data.len();
        r[j] = b;
    }
    r
}

fn sanitize_filename(name: &str) -> String {
    let mut s = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-') {
            s.push(c);
        }
    }
    while s.starts_with('.') {
        s.remove(0);
    }
    while s.ends_with('.') {
        s.pop();
    }
    s
}

fn clean_pml(pml: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(pml.len());
    for &b in pml {
        if b >= 128 {
            out.extend_from_slice(format!("\\a{b:03}").as_bytes());
        } else {
            out.push(b);
        }
    }
    out
}

fn inflate_zlib(data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    ZlibDecoder::new(data)
        .take(MEMBER_LIMIT + 1)
        .read_to_end(&mut out)?;
    if out.len() as u64 > MEMBER_LIMIT {
        return Err("Inflated eReader section exceeds size limit".into());
    }
    Ok(out)
}

fn be_u16(b: &[u8], off: usize) -> Result<usize> {
    Ok(usize::from(u16::from_be_bytes(
        b.get(off..off + 2)
            .ok_or("Truncated eReader header")?
            .try_into()?,
    )))
}

fn be_u32(b: &[u8], off: usize) -> Result<usize> {
    Ok(u32::from_be_bytes(
        b.get(off..off + 4)
            .ok_or("Truncated eReader header")?
            .try_into()?,
    ) as usize)
}

pub(super) fn unlock(input: &Path, key: &[u8]) -> Result<TempPath> {
    let raw = std::fs::read(input)?;
    if raw.len() < 78 {
        return Err("Invalid eReader PDB file".into());
    }
    let ident = raw.get(60..68).ok_or("Invalid PDB header")?;
    let is_book = match ident {
        b"PNRdPPrs" | b"PNPdPPrs" => true,
        b"PDctPPrs" => false,
        _ => return Err("Unsupported PDB format; expected an eReader book".into()),
    };
    let num_sections = be_u16(&raw, 76)?;
    if num_sections < 2 || raw.len() < 78 + num_sections * 8 {
        return Err("Truncated eReader section table".into());
    }
    let mut offsets = Vec::with_capacity(num_sections + 1);
    for i in 0..num_sections {
        offsets.push(be_u32(&raw, 78 + i * 8)?);
    }
    offsets.push(raw.len());
    let section = |idx: usize| -> Result<&[u8]> {
        let start = *offsets.get(idx).ok_or("Missing eReader section")?;
        let end = *offsets.get(idx + 1).ok_or("Missing eReader section end")?;
        raw.get(start..end)
            .ok_or_else(|| "Invalid eReader section bounds".into())
    };

    let sec0 = section(0)?;
    let version = be_u16(sec0, 0)?;
    if !matches!(version, 259 | 260 | 272) {
        return Err(format!("Unsupported eReader format version {version}").into());
    }
    let sec1 = section(1)?;
    if sec1.len() < 16 {
        return Err("Truncated eReader DRM record".into());
    }
    let cookie_key = fix_key(&sec1[..8])?;
    let tail_dec = des_ecb_decrypt(cookie_key, &sec1[sec1.len() - 8..])?;
    let cookie_shuf = be_u32(&tail_dec, 0)?;
    let cookie_size = be_u32(&tail_dec, 4)?;
    if !(3..=0x14).contains(&cookie_shuf)
        || !(0xf0..=0x200).contains(&cookie_size)
        || cookie_size > sec1.len()
    {
        return Err("Invalid eReader DRM header".into());
    }
    let decrypted_cookie = des_ecb_decrypt(cookie_key, &sec1[sec1.len() - cookie_size..])?;
    let r = unshuffle(&decrypted_cookie[..decrypted_cookie.len() - 8], cookie_shuf);

    let drm_sub_version = be_u16(&r, 0)?;
    let num_text_pages = be_u16(&r, 2)?.saturating_sub(1);
    let first_image_page = be_u16(&r, 24)?;
    let num_image_pages = be_u16(&r, 26)?;

    let (num_footnote_pages, first_footnote_page, num_sidebar_pages, first_sidebar_page, xortable) =
        if version == 272 {
            let fn_num = be_u16(&r, 46)?;
            let fn_first = be_u16(&r, 44)?;
            let (sb_num, sb_first) = if is_book {
                (be_u16(&r, 38)?, be_u16(&r, 36)?)
            } else {
                (0, 0)
            };
            let xor_off = be_u16(&r, 40)?;
            let xor_size = be_u16(&r, 42)?;
            let xt = sec1.get(xor_off..xor_off + xor_size).unwrap_or(&[]);
            (fn_num, fn_first, sb_num, sb_first, xt)
        } else {
            (0, 0, 0, 0, &[][..])
        };

    let flags = be_u32(&r, 4)?;
    let reqd = (1 << 9) | (1 << 7) | (1 << 10);
    if (flags & reqd) != reqd {
        return Err("Incompatible eReader flags".into());
    }

    let (enc_key, enc_sha) = match version {
        259 => {
            if drm_sub_version != 7 {
                return Err("Unsupported eReader v259 subversion".into());
            }
            (r.get(64..72), r.get(44..64))
        }
        260 => match drm_sub_version {
            13 => (r.get(44..52), r.get(52..72)),
            11 => (r.get(64..72), r.get(44..64)),
            _ => return Err("Unsupported eReader v260 subversion".into()),
        },
        272 => (r.get(172..180), r.get(56..76)),
        _ => unreachable!(),
    };
    let enc_key = enc_key.ok_or("Truncated eReader key record")?;
    let enc_sha = enc_sha.ok_or("Truncated eReader key digest")?;

    let user_key = Zeroizing::new(parse_user_key(key)?);
    let content_key = Zeroizing::new(des_ecb_decrypt(fix_key(&*user_key)?, enc_key)?);
    if Sha1::digest(&*content_key).as_slice() != enc_sha {
        return Err("The supplied eReader key did not unlock this book".into());
    }
    let content_des = fix_key(&content_key)?;

    let mut pml = Vec::new();
    for i in 0..num_text_pages {
        let dec = des_ecb_decrypt(content_des, section(1 + i)?)?;
        pml.extend_from_slice(&inflate_zlib(&dec)?);
    }
    if num_footnote_pages > 1 {
        pml.push(b'\n');
        let mut fnote_ids = de_xor(section(first_footnote_page)?, 0, xortable);
        for i in 1..num_footnote_pages {
            if fnote_ids.len() < 3 {
                break;
            }
            let id_len = usize::from(fnote_ids[2]);
            let id = fnote_ids.get(3..3 + id_len).unwrap_or(&[]);
            pml.extend_from_slice(b"<footnote id=\"");
            pml.extend_from_slice(id);
            pml.extend_from_slice(b"\">\n");
            let dec = des_ecb_decrypt(content_des, section(first_footnote_page + i)?)?;
            pml.extend_from_slice(&inflate_zlib(&dec)?);
            pml.extend_from_slice(b"\n</footnote>\n");
            let advance = (id_len + 4).min(fnote_ids.len());
            fnote_ids.drain(..advance);
        }
    }
    if num_sidebar_pages > 1 {
        pml.push(b'\n');
        let mut sbar_ids = de_xor(section(first_sidebar_page)?, 0, xortable);
        for i in 1..num_sidebar_pages {
            if sbar_ids.len() < 3 {
                break;
            }
            let id_len = usize::from(sbar_ids[2]);
            let id = sbar_ids.get(3..3 + id_len).unwrap_or(&[]);
            pml.extend_from_slice(b"<sidebar id=\"");
            pml.extend_from_slice(id);
            pml.extend_from_slice(b"\">\n");
            let dec = des_ecb_decrypt(content_des, section(first_sidebar_page + i)?)?;
            pml.extend_from_slice(&inflate_zlib(&dec)?);
            pml.extend_from_slice(b"\n</sidebar>\n");
            let advance = (id_len + 4).min(sbar_ids.len());
            sbar_ids.drain(..advance);
        }
    }

    let cleaned = clean_pml(&pml);
    let stem = input.file_stem().and_then(|s| s.to_str()).unwrap_or("book");
    let mut temp = temporary(".pmlz")?;
    let mut out = ZipWriter::new(temp.as_file_mut());
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    out.start_file(format!("{stem}.pml"), opts)?;
    out.write_all(&cleaned)?;
    for i in 0..num_image_pages {
        let sect = section(first_image_page + i)?;
        if sect.len() < 62 {
            continue;
        }
        let raw_name = &sect[4..36];
        let end = raw_name
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(raw_name.len());
        let name = sanitize_filename(&String::from_utf8_lossy(&raw_name[..end]));
        if !name.is_empty() {
            out.start_file(format!("images/{name}"), opts)?;
            out.write_all(&sect[62..])?;
        }
    }
    out.finish()?;
    temp.as_file().sync_all()?;
    Ok(temp.into_temp_path())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn des_ecb_matches_fips_test_vector() {
        // FIPS 46-3 / NIST known plaintext/ciphertext pair:
        // key = 133457799BBCDFF1, plain = 0123456789ABCDEF, cipher = 85E813540F0AB405
        let key = [0x13, 0x34, 0x57, 0x79, 0x9B, 0xBC, 0xDF, 0xF1];
        let cipher = [0x85, 0xE8, 0x13, 0x54, 0x0F, 0x0A, 0xB4, 0x05];
        let plain = des_ecb_decrypt(key, &cipher).unwrap();
        assert_eq!(plain, [0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF]);
    }

    #[test]
    fn des_rejects_unaligned_block_length() {
        assert!(des_ecb_decrypt([0; 8], &[1, 2, 3]).is_err());
    }

    #[test]
    fn fix_key_sets_odd_parity_on_every_byte() {
        let fixed = fix_key(&[0x00, 0x01, 0x03, 0x07, 0xFF, 0xFE, 0x55, 0xAA]).unwrap();
        for b in fixed {
            assert_eq!(b.count_ones() % 2, 1, "expected odd parity for {b:#04x}");
        }
    }

    #[test]
    fn parse_user_key_accepts_raw_hex_colon_and_two_line_formats() {
        let raw = [1, 2, 3, 4, 5, 6, 7, 8];
        assert_eq!(parse_user_key(&raw).unwrap(), raw);
        assert_eq!(parse_user_key(b"0102030405060708\n").unwrap(), raw);
        let k_colon = parse_user_key(b"Test Reader:1234 5678").unwrap();
        let k_lines = parse_user_key(b"Test Reader\n9999 1234 5678\n").unwrap();
        assert_eq!(k_colon, k_lines);
        assert!(parse_user_key(b"only-one-line").is_err());
        assert!(parse_user_key("Reader:１２３４５６７８".as_bytes()).is_err());
        assert!(parse_user_key(b"Reader:123").is_err());
    }

    #[test]
    fn clean_pml_escapes_high_bytes_and_preserves_ascii() {
        assert_eq!(clean_pml(b"caf\xe9!"), b"caf\\a233!");
    }

    #[test]
    fn unshuffle_inverts_stride_permutation() {
        let orig: Vec<u8> = (0u8..24).collect();
        let shuf = 7;
        let mut shuffled = vec![0u8; orig.len()];
        let mut j = 0;
        for slot in &mut shuffled {
            j = (j + shuf) % orig.len();
            *slot = orig[j];
        }
        assert_eq!(unshuffle(&shuffled, shuf), orig);
    }

    #[test]
    fn sanitize_filename_strips_dots_and_unsafe_chars() {
        assert_eq!(sanitize_filename("..pic/1:a.png.."), "pic1a.png");
    }
}
