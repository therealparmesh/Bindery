//! Mobipocket type-2 records bound to an explicitly supplied Mobipocket PID.
use super::*;

fn number(data: &[u8], offset: usize) -> Result<u32> {
    Ok(u32::from_be_bytes(
        data.get(offset..offset + 4)
            .ok_or("Truncated MOBI header")?
            .try_into()?,
    ))
}
fn short(data: &[u8], offset: usize) -> Result<u16> {
    Ok(u16::from_be_bytes(
        data.get(offset..offset + 2)
            .ok_or("Truncated MOBI header")?
            .try_into()?,
    ))
}
fn pc1(key: &[u8; 16], data: &mut [u8], decrypt: bool) {
    let mut words =
        std::array::from_fn::<_, 8, _>(|i| u16::from_be_bytes([key[2 * i], key[2 * i + 1]]));
    let (mut sum1, mut sum2) = (0u16, 0u16);
    for octet in data {
        let (mut t, mut mask) = (0u16, 0u16);
        for (j, w) in words.iter().enumerate() {
            t ^= w;
            sum2 = sum2
                .wrapping_add(j as u16)
                .wrapping_mul(20021)
                .wrapping_add(sum1);
            sum1 = t.wrapping_mul(346);
            sum2 = sum2.wrapping_add(sum1);
            t = t.wrapping_mul(20021).wrapping_add(1);
            mask ^= t ^ sum2;
        }
        let input = *octet;
        *octet ^= (mask ^ (mask >> 8)) as u8;
        let feedback = u16::from(if decrypt { *octet } else { input }) * 257;
        for w in &mut words {
            *w ^= feedback
        }
    }
}
fn payload_end(data: &[u8], flags: u16) -> Result<usize> {
    let mut end = data.len();
    for bit in 1..16 {
        if flags & (1 << bit) == 0 {
            continue;
        }
        let mut size = 0usize;
        for (shift, b) in data[..end].iter().rev().take(4).enumerate() {
            size |= usize::from(*b & 127) << (shift * 7);
            if b & 128 != 0 {
                break;
            }
        }
        end = end
            .checked_sub(size)
            .ok_or("Invalid MOBI trailing record")?;
    }
    if flags & 1 != 0 {
        let last = *data
            .get(end.checked_sub(1).ok_or("Missing MOBI trailing byte")?)
            .ok_or("Missing MOBI trailing byte")?;
        end = end
            .checked_sub(usize::from(last & 3) + 1)
            .ok_or("Invalid MOBI character data")?;
    }
    Ok(end)
}
pub(super) fn unlock(input: &Path, license: &[u8]) -> Result<TempPath> {
    let pid = std::str::from_utf8(license)?.trim();
    if !matches!(pid.len(), 8 | 10) || !pid.is_ascii() {
        return Err(
            "Choose a file containing the registered 8- or 10-character Mobipocket PID".into(),
        );
    }
    let mut bytes = bounded(File::open(input)?, 1024 * 1024 * 1024)?;
    if bytes.get(60..68) != Some(b"BOOKMOBI") {
        return Err("Unsupported Kindle container".into());
    }
    let count = usize::from(short(&bytes, 76)?);
    let mut offsets = (0..count)
        .map(|i| number(&bytes, 78 + 8 * i).map(|n| n as usize))
        .collect::<Result<Vec<_>>>()?;
    offsets.push(bytes.len());
    if count < 2 || offsets[0] < 78 + 8 * count || offsets.windows(2).any(|w| w[0] > w[1]) {
        return Err("Invalid Kindle record table".into());
    }
    let header = &mut bytes[offsets[0]..offsets[1]];
    if short(header, 12)? != 2 {
        return Err("This import requires a PID-bound Mobipocket or KF8 book".into());
    }
    let records = usize::from(short(header, 8)?);
    if records >= count {
        return Err("Truncated Kindle text".into());
    }
    let len = number(header, 20)? as usize;
    let version = number(header, 104)?;
    let mut flags = if len >= 0xe4 && version >= 5 {
        short(header, 0xf2)?
    } else {
        0
    };
    if short(header, 0)? != 17480 {
        flags &= !1
    }
    let ptr = number(header, 0xa8)? as usize;
    let entries = number(header, 0xac)? as usize;
    let size = number(header, 0xb0)? as usize;
    let cookies = header
        .get(ptr..ptr.checked_add(size).ok_or("Invalid licence table")?)
        .ok_or("Truncated licence table")?;
    if ptr < 0xb8 || entries == 0 || entries > cookies.len() / 48 {
        return Err("Invalid Mobipocket licence table".into());
    }
    let mut wrap = Zeroizing::new([0u8; 16]);
    wrap[..8].copy_from_slice(&pid.as_bytes()[..8]);
    pc1(
        &[
            0x72, 0x38, 0x33, 0xb0, 0xb4, 0xf2, 0xe3, 0xca, 0xdf, 0x09, 0x01, 0xd6, 0xe2, 0xe0,
            0x3f, 0x96,
        ],
        &mut wrap[..],
        false,
    );
    let check = wrap.iter().copied().fold(0u8, u8::wrapping_add);
    let mut key = None;
    for item in cookies.as_chunks::<48>().0.iter().take(entries) {
        if item[12] != check {
            continue;
        }
        let mut cookie = Zeroizing::new(<[u8; 32]>::try_from(&item[16..])?);
        pc1(&wrap, &mut cookie[..], true);
        if cookie[..4] == item[..4] && number(&cookie[..], 4)? & 31 == 1 {
            key = Some(Zeroizing::new(<[u8; 16]>::try_from(&cookie[8..24])?));
            break;
        }
    }
    let key = key.ok_or("The supplied Mobipocket PID does not match this book")?;
    header[ptr..ptr + size].fill(0);
    header[0xa8..0xac].fill(255);
    header[0xac..0xb8].fill(0);
    header[12..14].fill(0);
    for i in 1..=records {
        let data = &mut bytes[offsets[i]..offsets[i + 1]];
        let end = payload_end(data, flags)?;
        pc1(&key, &mut data[..end], true);
    }
    let ext = if bytes.get(offsets[1]..offsets[1] + 4) == Some(b"%MOP") {
        ".azw4"
    } else if version >= 8 {
        ".azw3"
    } else {
        ".mobi"
    };
    let mut tmp = temporary(ext)?;
    tmp.write_all(&bytes)?;
    tmp.as_file().sync_all()?;
    Ok(tmp.into_temp_path())
}
