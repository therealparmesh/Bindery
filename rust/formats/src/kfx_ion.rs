//! Lossless Ion 1.0 binary codec for Kindle KFX metadata editing.
//! Preserves Float, Timestamp, Clob, SExp, typed nulls, large/min ints, and skips
//! 1-byte NOP pads (`0x00`) without corrupting untouched fields on re-serialization.

pub(crate) const ION_BVM: [u8; 4] = [0xE0, 0x01, 0x00, 0xEA];

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum IonValue {
    Int(i64),
    Symbol(u64),
    String(String),
    List(Vec<IonValue>),
    Struct(Vec<(u64, IonValue)>),
    Annotated(Vec<u64>, Box<IonValue>),
    /// Exact original Ion binary value bytes (header + length + payload) for pass-through
    /// types we don't mutate (Null, Bool, Float, Decimal, Timestamp, Clob, Blob, SExp, extreme ints).
    Raw(Vec<u8>),
}

impl IonValue {
    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            Self::Annotated(_, inner) => inner.as_str(),
            _ => None,
        }
    }

    pub(crate) fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Int(n) if *n >= 0 => Some(*n as u64),
            Self::Symbol(s) => Some(*s),
            Self::Annotated(_, inner) => inner.as_u64(),
            _ => None,
        }
    }

    pub(crate) fn as_symbol(&self) -> Option<u64> {
        match self {
            Self::Symbol(s) => Some(*s),
            Self::Annotated(_, inner) => inner.as_symbol(),
            _ => None,
        }
    }

    pub(crate) fn as_list(&self) -> Option<&[IonValue]> {
        match self {
            Self::List(items) => Some(items),
            Self::Annotated(_, inner) => inner.as_list(),
            _ => None,
        }
    }

    pub(crate) fn as_struct(&self) -> Option<&[(u64, IonValue)]> {
        match self {
            Self::Struct(fields) => Some(fields),
            Self::Annotated(_, inner) => inner.as_struct(),
            _ => None,
        }
    }

    pub(crate) fn get_field(&self, key: u64) -> Option<&IonValue> {
        self.as_struct()?
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v)
    }
}

fn read_var_uint(data: &[u8]) -> Result<(u64, usize), String> {
    let mut val = 0u64;
    for (i, &b) in data.iter().enumerate() {
        if val > (u64::MAX >> 7) {
            return Err("Ion VarUInt overflow".into());
        }
        val = (val << 7) | u64::from(b & 0x7F);
        if b & 0x80 != 0 {
            return Ok((val, i + 1));
        }
    }
    Err("Truncated Ion VarUInt".into())
}

fn write_var_uint(out: &mut Vec<u8>, mut val: u64) {
    let mut buf = [0u8; 10];
    let mut n = 0usize;
    loop {
        buf[n] = (val & 0x7F) as u8;
        val >>= 7;
        n += 1;
        if val == 0 {
            break;
        }
    }
    buf[0] |= 0x80;
    for i in (0..n).rev() {
        out.push(buf[i]);
    }
}

fn write_type_and_len(out: &mut Vec<u8>, type_code: u8, len: usize) {
    if len < 14 {
        out.push((type_code << 4) | (len as u8));
    } else {
        out.push((type_code << 4) | 0x0E);
        write_var_uint(out, len as u64);
    }
}

fn write_typed_uint(out: &mut Vec<u8>, type_code: u8, mag: u64) {
    let bytes = mag.to_be_bytes();
    let start = bytes.iter().position(|&b| b != 0).unwrap_or(7);
    let slice = &bytes[start..];
    write_type_and_len(out, type_code, slice.len());
    out.extend_from_slice(slice);
}

fn read_uint_be(data: &[u8]) -> Option<u64> {
    if data.len() > 8 {
        return None;
    }
    let mut v = 0u64;
    for &b in data {
        v = (v << 8) | u64::from(b);
    }
    Some(v)
}

fn encode_value(out: &mut Vec<u8>, val: &IonValue) {
    match val {
        IonValue::Int(n) => {
            if *n == 0 {
                out.push(0x20);
            } else {
                let (tc, mag) = if *n > 0 {
                    (0x2u8, *n as u64)
                } else {
                    (0x3u8, n.unsigned_abs())
                };
                write_typed_uint(out, tc, mag);
            }
        }
        IonValue::Symbol(s) => {
            if *s == 0 {
                out.push(0x70);
            } else {
                write_typed_uint(out, 0x7, *s);
            }
        }
        IonValue::String(s) => {
            write_type_and_len(out, 0x8, s.len());
            out.extend_from_slice(s.as_bytes());
        }
        IonValue::List(items) => {
            let mut body = Vec::new();
            for item in items {
                encode_value(&mut body, item);
            }
            write_type_and_len(out, 0xB, body.len());
            out.extend_from_slice(&body);
        }
        IonValue::Struct(fields) => {
            let mut body = Vec::new();
            for (k, v) in fields {
                write_var_uint(&mut body, *k);
                encode_value(&mut body, v);
            }
            write_type_and_len(out, 0xD, body.len());
            out.extend_from_slice(&body);
        }
        IonValue::Annotated(annots, inner) => {
            let mut annot_bytes = Vec::new();
            for &a in annots {
                write_var_uint(&mut annot_bytes, a);
            }
            let mut body = Vec::new();
            write_var_uint(&mut body, annot_bytes.len() as u64);
            body.extend_from_slice(&annot_bytes);
            encode_value(&mut body, inner);
            write_type_and_len(out, 0xE, body.len());
            out.extend_from_slice(&body);
        }
        IonValue::Raw(bytes) => out.extend_from_slice(bytes),
    }
}

pub(crate) fn encode_stream(values: &[IonValue]) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    out.extend_from_slice(&ION_BVM);
    for v in values {
        encode_value(&mut out, v);
    }
    out
}

pub(crate) fn decode_stream(data: &[u8]) -> Result<Vec<IonValue>, String> {
    if data.len() < 4 || data[..4] != ION_BVM {
        return Err("Missing Ion 1.0 BVM".into());
    }
    let mut pos = 4;
    let mut out = Vec::new();
    while pos < data.len() {
        if data[pos..].starts_with(&ION_BVM) {
            pos += 4;
            continue;
        }
        let header = data[pos];
        let (val, consumed) = decode_value(&data[pos..], 0)?;
        pos += consumed;
        // Skip Ion NOP pads (type code 0x0 with nibble != 0xF, including 1-byte 0x00).
        if (header >> 4) == 0x0 && (header & 0x0F) != 0x0F {
            continue;
        }
        out.push(val);
    }
    Ok(out)
}

fn decode_value(data: &[u8], depth: usize) -> Result<(IonValue, usize), String> {
    if depth > 64 {
        return Err("Ion nesting depth exceeded".into());
    }
    if data.is_empty() {
        return Err("Unexpected EOF in Ion value".into());
    }
    let header = data[0];
    let type_code = header >> 4;
    let nibble = header & 0x0F;
    let mut pos = 1usize;

    if nibble == 0x0F || type_code == 0x1 {
        return Ok((IonValue::Raw(vec![header]), 1));
    }

    let len = if nibble == 0x0E || (type_code == 0xD && nibble == 0x01) {
        let (l, c) = read_var_uint(&data[pos..])?;
        pos += c;
        usize::try_from(l).map_err(|_| "Ion length overflow".to_owned())?
    } else {
        usize::from(nibble)
    };

    if pos.saturating_add(len) > data.len() {
        return Err("Truncated Ion value payload".into());
    }
    let payload = &data[pos..pos + len];
    let total = pos + len;
    let raw_slice = &data[..total];

    let val = match type_code {
        0x0 => IonValue::Raw(Vec::new()), // NOP pad (filtered by callers)
        0x2 => match read_uint_be(payload).and_then(|u| i64::try_from(u).ok()) {
            Some(n) => IonValue::Int(n),
            None => IonValue::Raw(raw_slice.to_vec()),
        },
        0x3 => match read_uint_be(payload) {
            Some(u) if u <= i64::MAX as u64 => IonValue::Int(-(u as i64)),
            Some(u) if u == (i64::MAX as u64) + 1 => IonValue::Int(i64::MIN),
            _ => IonValue::Raw(raw_slice.to_vec()),
        },
        0x7 => match read_uint_be(payload) {
            Some(s) => IonValue::Symbol(s),
            None => IonValue::Raw(raw_slice.to_vec()),
        },
        0x8 => match std::str::from_utf8(payload) {
            Ok(s) => IonValue::String(s.to_owned()),
            Err(_) => IonValue::Raw(raw_slice.to_vec()),
        },
        0xB => {
            let mut items = Vec::new();
            let mut sub = 0;
            while sub < payload.len() {
                let h = payload[sub];
                let (item, c) = decode_value(&payload[sub..], depth + 1)?;
                sub += c;
                if (h >> 4) == 0x0 && (h & 0x0F) != 0x0F {
                    continue;
                }
                items.push(item);
            }
            IonValue::List(items)
        }
        0xD => {
            let mut fields = Vec::new();
            let mut sub = 0;
            while sub < payload.len() {
                let (k, kc) = read_var_uint(&payload[sub..])?;
                sub += kc;
                if sub >= payload.len() {
                    return Err("Truncated Ion struct value".into());
                }
                let h = payload[sub];
                let (v, vc) = decode_value(&payload[sub..], depth + 1)?;
                sub += vc;
                if (h >> 4) == 0x0 && (h & 0x0F) != 0x0F {
                    continue;
                }
                fields.push((k, v));
            }
            IonValue::Struct(fields)
        }
        0xE => {
            let (annot_len, alc) = read_var_uint(payload)?;
            let annot_len =
                usize::try_from(annot_len).map_err(|_| "Ion annotation length overflow")?;
            let mut sub = alc;
            if sub.saturating_add(annot_len) > payload.len() {
                return Err("Truncated Ion annotation".into());
            }
            let annot_end = sub + annot_len;
            let mut annots = Vec::new();
            while sub < annot_end {
                let (a, ac) = read_var_uint(&payload[sub..annot_end])?;
                sub += ac;
                annots.push(a);
            }
            let (inner, _) = decode_value(&payload[annot_end..], depth + 1)?;
            IonValue::Annotated(annots, Box::new(inner))
        }
        // Preserve Float (0x4), Decimal (0x5), Timestamp (0x6), Clob (0x9), Blob (0xA),
        // SExp (0xC), and any reserved types verbatim.
        _ => IonValue::Raw(raw_slice.to_vec()),
    };

    Ok((val, total))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn var_uint_handles_u64_max_padded_inputs_and_overflow() {
        for &n in &[0u64, 1, 127, 128, (1u64 << 63) - 1, 1u64 << 63, u64::MAX] {
            let mut buf = Vec::new();
            write_var_uint(&mut buf, n);
            let (decoded, consumed) = read_var_uint(&buf).unwrap();
            assert_eq!(decoded, n);
            assert_eq!(consumed, buf.len());
        }
        // Padded 11-byte VarUInt encoding 1 must not falsely overflow.
        let mut padded = vec![0x00u8; 10];
        padded.push(0x81);
        assert_eq!(read_var_uint(&padded).unwrap(), (1, 11));
        // Value exceeding u64::MAX (top byte 0x02 followed by nine 7-bit groups = 2 * 2^63) must error.
        let mut overflow = vec![0x02u8];
        overflow.extend_from_slice(&[0x7Fu8; 8]);
        overflow.push(0xFF);
        assert!(read_var_uint(&overflow).is_err());
    }

    #[test]
    fn decode_stream_skips_mid_stream_bvm_and_preserves_raw_values() {
        let mut bytes = encode_stream(&[IonValue::String("first".into())]);
        bytes.extend_from_slice(&ION_BVM);
        bytes.push(0x11); // bool true -> Raw
        bytes.push(0x0F); // null.null -> Raw
        bytes.extend_from_slice(&encode_stream(&[IonValue::Int(42)])[4..]);

        let vals = decode_stream(&bytes).unwrap();
        assert_eq!(
            vals,
            vec![
                IonValue::String("first".into()),
                IonValue::Raw(vec![0x11]),
                IonValue::Raw(vec![0x0F]),
                IonValue::Int(42),
            ]
        );
        let roundtripped = decode_stream(&encode_stream(&vals)).unwrap();
        assert_eq!(vals, roundtripped);
    }

    #[test]
    fn int_and_symbol_stack_encoding_roundtrips_edge_values() {
        let vals = vec![
            IonValue::Int(0),
            IonValue::Int(1),
            IonValue::Int(-1),
            IonValue::Int(255),
            IonValue::Int(-256),
            IonValue::Int(65_535),
            IonValue::Int(i64::MAX),
            IonValue::Int(i64::MIN),
            IonValue::Symbol(0),
            IonValue::Symbol(1),
            IonValue::Symbol(255),
            IonValue::Symbol(256),
            IonValue::Symbol(65_535),
            IonValue::Symbol(u64::MAX),
        ];
        let encoded = encode_stream(&vals);
        let decoded = decode_stream(&encoded).unwrap();
        assert_eq!(decoded, vals);
    }
}
