//! MOBI HUFF/CDIC text record decompressor.
//! Based on calibre's `ebooks/mobi/huffcdic.py` (Kovid Goyal, GPL-3.0).

fn word(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

/// Strip MOBI trailing extra-data entries indicated by the 32-bit `extra_flags` field.
pub fn strip_mobi_trailers(mut data: &[u8], flags: u32) -> Option<&[u8]> {
    for _ in 0..(flags >> 1).count_ones() {
        let mut size = 0usize;
        let mut consumed = 0usize;
        let mut terminated = false;
        for (j, b) in data.iter().rev().take(4).enumerate() {
            size |= usize::from(b & 0x7f) << (7 * j);
            consumed = j + 1;
            if b & 0x80 != 0 {
                terminated = true;
                break;
            }
        }
        if !terminated || size < consumed {
            return None;
        }
        data = data.get(..data.len().checked_sub(size)?)?;
    }
    if flags & 1 != 0 {
        let trim = usize::from(*data.last()? & 3) + 1;
        data = data.get(..data.len().checked_sub(trim)?)?;
    }
    Some(data)
}

pub struct Dictionary<'a> {
    prefixes: &'a [u8],
    ranges: &'a [u8],
    phrases: Vec<(bool, &'a [u8])>,
}

impl<'a> Dictionary<'a> {
    pub fn load(records: &'a [Vec<u8>]) -> Option<Self> {
        let (header, dictionaries) = records.split_first()?;
        if !header.starts_with(b"HUFF\0\0\0\x18") {
            return None;
        }
        let prefixes = header.get(word(header, 8)? as usize..)?.get(..256 * 4)?;
        let ranges = header.get(word(header, 12)? as usize..)?.get(..32 * 8)?;
        let mut phrases = Vec::new();
        for record in dictionaries {
            if !record.starts_with(b"CDIC\0\0\0\x10") {
                return None;
            }
            let total = word(record, 8)? as usize;
            if total > 1 << 20 {
                return None;
            }
            let count = total
                .checked_sub(phrases.len())?
                .min(1usize.checked_shl(word(record, 12)?)?);
            let data = record.get(16..)?;
            for offset in data.get(..2 * count)?.as_chunks::<2>().0 {
                let phrase = data.get(usize::from(u16::from_be_bytes(*offset))..)?;
                let size = u16::from_be_bytes(phrase.get(..2)?.try_into().ok()?);
                phrases.push((
                    size & 0x8000 != 0,
                    phrase.get(2..2 + usize::from(size & 0x7fff))?,
                ));
            }
        }
        Some(Self {
            prefixes,
            ranges,
            phrases,
        })
    }

    fn symbol(&self, bits: u32) -> Option<(usize, usize)> {
        let entry = word(self.prefixes, (bits >> 24) as usize * 4)?;
        let mut width = (entry & 31) as usize;
        if width == 0 {
            return None;
        }
        let mut max = entry >> 8;
        if entry & 0x80 == 0 {
            // Long codes share an eight-bit prefix. The second table gives
            // the inclusive interval for each candidate length.
            while bits >> (32 - width) < word(self.ranges, (width - 1) * 8)? {
                width += 1;
                if width > 32 {
                    return None;
                }
            }
            max = word(self.ranges, (width - 1) * 8 + 4)?;
        }
        Some((width, max.checked_sub(bits >> (32 - width))? as usize))
    }

    /// A phrase can itself contain compressed symbols. Bound both recursion
    /// and work, even for cyclic dictionaries or repeated empty phrases.
    pub fn unpack(
        &self,
        data: &[u8],
        out: &mut Vec<u8>,
        limit: usize,
        budget: &mut usize,
        depth: u8,
    ) -> Option<()> {
        let mut pos = 0;
        while pos < data.len() * 8 {
            *budget = budget.checked_sub(1)?;
            let tail = &data[pos / 8..];
            let mut window = [0; 8];
            let n = tail.len().min(5);
            window[..n].copy_from_slice(&tail[..n]);
            let bits = (u64::from_be_bytes(window) >> (32 - pos % 8)) as u32;
            let (width, index) = self.symbol(bits)?;
            pos += width;
            if pos > data.len() * 8 {
                break; // Padding at the end of this record.
            }
            let &(literal, bytes) = self.phrases.get(index)?;
            if literal {
                if bytes.len() > limit.checked_sub(out.len())? {
                    return None;
                }
                out.extend_from_slice(bytes);
            } else {
                self.unpack(bytes, out, limit, budget, depth.checked_sub(1)?)?;
            }
        }
        Some(())
    }
}
