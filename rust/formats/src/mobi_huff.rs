//! Decode a Mobipocket HUFF code table and CDIC phrase dictionaries.
use super::{Database, read32, short};
use std::sync::Arc;
struct Phrase {
    data: Arc<[u8]>,
    literal: bool,
}
pub(super) struct Decoder {
    first: [(usize, bool, u64); 256],
    bounds: [(u64, u64); 33],
    phrases: Vec<Option<Phrase>>,
    cached: usize,
}
impl Decoder {
    pub(super) fn read(db: &mut Database, start: usize, n: usize) -> Result<Self, String> {
        let end = start
            .checked_add(n)
            .filter(|&e| n >= 2 && e < db.offsets.len())
            .ok_or("Invalid MOBI HUFF/CDIC section range")?;
        let h = db.record(start, 4 << 20)?;
        if h.get(..8) != Some(b"HUFF\0\0\0\x18") {
            return Err("Invalid HUFF header".into());
        }
        let p = read32(&h, 8)? as usize;
        let q = read32(&h, 12)? as usize;
        let mut first = [(0, false, 0); 256];
        for (i, slot) in first.iter_mut().enumerate() {
            let v = read32(&h, p + 4 * i)?;
            let len = (v & 31) as usize;
            let terminal = v & 128 != 0;
            if len == 0 || (len <= 8 && !terminal) {
                return Err("Invalid HUFF code length".into());
            }
            *slot = (len, terminal, (((v as u64 >> 8) + 1) << (32 - len)) - 1);
        }
        let mut bounds = [(0, 0); 33];
        for (i, slot) in bounds.iter_mut().enumerate().skip(1) {
            let off = q + 8 * (i - 1);
            let shift = 32 - i;
            *slot = (
                (read32(&h, off)? as u64) << shift,
                ((read32(&h, off + 4)? as u64 + 1) << shift) - 1,
            );
        }
        let mut phrases = Vec::new();
        let mut total = 0usize;
        for i in start + 1..end {
            let d = db.record(i, 16 << 20)?;
            if d.get(..8) != Some(b"CDIC\0\0\0\x10") {
                return Err("Invalid CDIC header".into());
            }
            let count = read32(&d, 8)? as usize;
            let bits = read32(&d, 12)?;
            let available = count
                .checked_sub(phrases.len())
                .ok_or("Invalid CDIC phrase count")?;
            let n = 1usize
                .checked_shl(bits)
                .ok_or("Invalid CDIC table size")?
                .min(available);
            for j in 0..n {
                let pos = 16 + short(&d, 16 + 2 * j)? as usize;
                let len = short(&d, pos)?;
                let slice = d
                    .get(pos + 2..pos + 2 + (len & 0x7fff) as usize)
                    .ok_or("Invalid CDIC phrase")?;
                total += slice.len();
                if total > 64 << 20 || phrases.len() > 1_000_000 {
                    return Err("CDIC dictionary exceeds memory limit".into());
                }
                phrases.push(Some(Phrase {
                    data: Arc::from(slice),
                    literal: len & 0x8000 != 0,
                }));
            }
        }
        Ok(Self {
            first,
            bounds,
            phrases,
            cached: total,
        })
    }
    pub(super) fn expand(&mut self, data: &[u8], depth: usize) -> Result<Vec<u8>, String> {
        if depth > 32 {
            return Err("CDIC phrase recursion limit".into());
        }
        let mut pos = 0;
        let mut out = Vec::new();
        while pos < data.len() * 8 {
            let byte = pos / 8;
            let mut look = [0u8; 8];
            let n = (data.len() - byte).min(5);
            look[..n].copy_from_slice(&data[byte..byte + n]);
            let code = ((u64::from_be_bytes(look) << (pos % 8)) >> 32) as u32 as u64;
            let (mut len, terminal, mut max) = self.first[(code >> 24) as usize];
            if !terminal {
                while len <= 32 && code < self.bounds[len].0 {
                    len += 1;
                }
                max = self.bounds.get(len).ok_or("Invalid HUFF code")?.1;
            }
            pos += len;
            if pos > data.len() * 8 {
                break;
            }
            let id = (max.checked_sub(code).ok_or("Invalid HUFF interval")? >> (32 - len)) as usize;
            let entry = self.phrases.get_mut(id).ok_or("Unknown CDIC phrase")?;
            let phrase = entry.as_ref().ok_or("Recursive CDIC phrase")?;
            let bytes = if phrase.literal {
                phrase.data.clone()
            } else {
                let packed = entry.take().unwrap();
                let plain: Arc<[u8]> = self.expand(&packed.data, depth + 1)?.into();
                self.cached += plain.len();
                if self.cached > 128 << 20 {
                    return Err("Expanded CDIC dictionary exceeds memory limit".into());
                }
                self.phrases[id] = Some(Phrase {
                    data: plain.clone(),
                    literal: true,
                });
                plain
            };
            if out.len() + bytes.len() > 16 << 20 {
                return Err("Expanded MOBI text record exceeds memory limit".into());
            }
            out.extend_from_slice(&bytes);
        }
        Ok(out)
    }
}
