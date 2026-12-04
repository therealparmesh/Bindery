//! PalmDOC records used by calibre's MOBI, PDB, eReader and Plucker readers/writers.
#![forbid(unsafe_code)]

use std::{error::Error, fmt};

const MAX_DISTANCE: usize = 2047;
const MAX_LENGTH: usize = 10;
const HASH_BITS: u32 = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecError {
    InputTooLarge,
    Allocation,
    InvalidBackReference,
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InputTooLarge => "Input too large for palmdoc compression",
            Self::Allocation => "Unable to allocate PalmDOC record",
            Self::InvalidBackReference => "Invalid PalmDOC back-reference distance",
        })
    }
}

impl Error for CodecError {}

fn literal(byte: u8) -> bool {
    byte == 0 || (9..=127).contains(&byte)
}

fn hash(bytes: &[u8]) -> usize {
    let word = u32::from_be_bytes([0, bytes[0], bytes[1], bytes[2]]);
    (word.wrapping_mul(2_654_435_761) >> (32 - HASH_BITS)) as usize
}

/// Indexed positions are visited nearest first. The ring keeps all candidates within
/// the 11-bit distance window even when a record exceeds the usual 4096 bytes.
struct Matches {
    head: Vec<usize>,
    previous: [usize; MAX_DISTANCE + 1],
    indexed: usize,
}

impl Matches {
    fn new() -> Result<Self, CodecError> {
        let mut head = Vec::new();
        head.try_reserve_exact(1 << HASH_BITS)
            .map_err(|_| CodecError::Allocation)?;
        head.resize(1 << HASH_BITS, usize::MAX);
        Ok(Self {
            head,
            previous: [usize::MAX; MAX_DISTANCE + 1],
            indexed: 0,
        })
    }

    fn longest(&mut self, data: &[u8], pos: usize) -> Option<(usize, usize)> {
        for i in self.indexed..pos {
            let head = &mut self.head[hash(&data[i..])];
            self.previous[i & MAX_DISTANCE] = std::mem::replace(head, i);
        }
        self.indexed = pos;
        let mut candidate = self.head[hash(&data[pos..])];
        let mut longest = 2;
        let mut distance = 0;
        while candidate < pos && pos - candidate <= MAX_DISTANCE {
            let gap = pos - candidate;
            // A repeat selected by the encoder ends before this input position.
            let available = MAX_LENGTH.min(gap);
            let len = data[candidate..candidate + available]
                .iter()
                .zip(&data[pos..])
                .take_while(|(a, b)| a == b)
                .count();
            if len > longest {
                longest = len;
                distance = gap;
                if len == MAX_LENGTH {
                    break;
                }
            }
            candidate = self.previous[candidate & MAX_DISTANCE];
        }
        (longest >= 3).then_some((distance, longest))
    }
}

pub fn compress(data: &[u8]) -> Result<Vec<u8>, CodecError> {
    if data.len() > i32::MAX as usize {
        return Err(CodecError::InputTooLarge);
    }
    let mut out = Vec::new();
    out.try_reserve_exact(data.len().saturating_mul(2))
        .map_err(|_| CodecError::Allocation)?;
    let mut matches = if data.len() > 21 {
        Some(Matches::new()?)
    } else {
        None
    };
    let mut i = 0;
    while i < data.len() {
        if i > 10
            && data.len() - i > 10
            && let Some((distance, len)) = matches.as_mut().and_then(|m| m.longest(data, i))
        {
            let code = 0x8000 | ((distance as u16) << 3) | (len as u16 - 3);
            out.extend_from_slice(&code.to_be_bytes());
            i += len;
            continue;
        }
        let byte = data[i];
        i += 1;
        if byte == b' ' && data.get(i).is_some_and(|b| (0x40..=0x7f).contains(b)) {
            out.push(data[i] ^ 0x80);
            i += 1;
        } else if literal(byte) {
            out.push(byte);
        } else {
            let start = i - 1;
            while i < data.len() && i - start < 8 && !literal(data[i]) {
                i += 1;
            }
            out.push((i - start) as u8);
            out.extend_from_slice(&data[start..i]);
        }
    }
    Ok(out)
}

pub fn decompress(data: &[u8]) -> Result<Vec<u8>, CodecError> {
    let mut out = Vec::new();
    out.try_reserve(data.len())
        .map_err(|_| CodecError::Allocation)?;
    let mut i = 0;
    while i < data.len() {
        let byte = data[i];
        i += 1;
        // Any one opcode appends at most ten bytes, including overlapping repeats.
        out.try_reserve(MAX_LENGTH)
            .map_err(|_| CodecError::Allocation)?;
        match byte {
            1..=8 => {
                let end = i + (data.len() - i).min(byte as usize);
                out.extend_from_slice(&data[i..end]);
                i = end;
            }
            0..=0x7f => out.push(byte),
            0xc0..=0xff => out.extend_from_slice(&[b' ', byte ^ 0x80]),
            _ if i < data.len() => {
                let code = u16::from_be_bytes([byte, data[i]]);
                i += 1;
                let distance = usize::from((code & 0x3fff) >> 3);
                if distance == 0 {
                    return Err(CodecError::InvalidBackReference);
                }
                if distance <= out.len() {
                    for _ in 0..(code & 7) + 3 {
                        out.push(out[out.len() - distance]);
                    }
                }
            }
            _ => {} // calibre ignores a trailing, incomplete repeat.
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spaces_and_binary_runs() {
        let encoded = compress(b" A\x00\x01\x80\xff").unwrap();
        assert_eq!(encoded, b"\xc1\x00\x03\x01\x80\xff");
        assert_eq!(decompress(&encoded).unwrap(), b" A\x00\x01\x80\xff");
    }

    #[test]
    fn overlapping_repeat_and_partial_records() {
        assert_eq!(decompress(b"A\x80\x0f").unwrap(), vec![b'A'; 11]);
        assert_eq!(decompress(b"\x80\x08\x04xy").unwrap(), b"xy");
        assert_eq!(decompress(b"\x90").unwrap(), b"");
        assert_eq!(
            decompress(b"\x80\x00"),
            Err(CodecError::InvalidBackReference)
        );
    }
}
