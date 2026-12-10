//! Unlock standard password-protected PDFs and Adobe ADEPT / NOOK `/EBX_HANDLER` PDFs.
use super::*;
use flate2::read::DeflateDecoder;
use lopdf::{Document, Object, ObjectId, xref::XrefEntry};
use md5::{Digest as _, Md5};
use std::io::Read;

fn rc4(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut s = [0u8; 256];
    for (i, slot) in s.iter_mut().enumerate() {
        *slot = i as u8;
    }
    let mut j: u8 = 0;
    for i in 0..256 {
        j = j.wrapping_add(s[i]).wrapping_add(key[i % key.len()]);
        s.swap(i, j as usize);
    }
    let (mut i, mut j) = (0u8, 0u8);
    let mut out = Vec::with_capacity(data.len());
    for &b in data {
        i = i.wrapping_add(1);
        j = j.wrapping_add(s[i as usize]);
        s.swap(i as usize, j as usize);
        let k = s[s[i as usize].wrapping_add(s[j as usize]) as usize];
        out.push(b ^ k);
    }
    out
}

fn object_key(bookkey: &[u8], version: u8, obj_id: ObjectId) -> Vec<u8> {
    let mut hasher = Md5::new();
    hasher.update(bookkey);
    let num = obj_id.0;
    let gen_no = u32::from(obj_id.1);
    if version == 3 {
        let o = (num ^ 0x3569ac).to_le_bytes();
        let g = (gen_no ^ 0xca96).to_le_bytes();
        hasher.update([o[0], g[0], o[1], g[1], o[2]]);
        hasher.update(b"sAlT");
    } else {
        let o = num.to_le_bytes();
        let g = gen_no.to_le_bytes();
        hasher.update(&o[..3]);
        hasher.update(&g[..2]);
    }
    let digest = hasher.finalize();
    let len = (bookkey.len() + 5).min(16);
    digest[..len].to_vec()
}

fn decrypt_object(obj: &mut Object, key: &[u8], encrypt_metadata: bool) {
    match obj {
        Object::String(bytes, _) => {
            *bytes = rc4(key, bytes);
        }
        Object::Stream(stream) => {
            let is_metadata = stream
                .dict
                .get(b"Type")
                .ok()
                .and_then(|v| v.as_name().ok())
                .is_some_and(|n| n == b"Metadata");
            if !is_metadata || encrypt_metadata {
                stream.content = rc4(key, &stream.content);
            }
            for (_, v) in stream.dict.iter_mut() {
                decrypt_object(v, key, encrypt_metadata);
            }
        }
        Object::Array(items) => {
            for item in items {
                decrypt_object(item, key, encrypt_metadata);
            }
        }
        Object::Dictionary(dict) => {
            for (_, v) in dict.iter_mut() {
                decrypt_object(v, key, encrypt_metadata);
            }
        }
        _ => {}
    }
}

// lopdf only authenticates Standard encryption. Reuse its parsed cross-reference
// table to load the original objects without invoking a second password handler.
fn load_ebx_objects(mut raw: Vec<u8>, probe: &Document) -> Result<Document> {
    raw.push(b'\n');
    let offset = raw.len();
    writeln!(raw, "xref")?;
    for (&id, entry) in &probe.reference_table.entries {
        writeln!(raw, "{id} 1")?;
        entry.write_xref_entry(&mut raw)?;
    }
    let (root, generation) = probe.trailer.get(b"Root")?.as_reference()?;
    writeln!(
        raw,
        "trailer\n<< /Size {} /Root {root} {generation} R >>\nstartxref\n{offset}\n%%EOF",
        probe.reference_table.size
    )?;

    // Defer expansion until after decryption. Only change the parsed type of
    // the object stream, leaving stream bytes and ordinary PDF names intact.
    let mut options = lopdf::LoadOptions::with_filter(|id, obj| {
        if let Object::Stream(stream) = obj {
            if stream.dict.has_type(b"XRef") {
                return None;
            }
            if stream.dict.has_type(b"ObjStm") {
                stream.dict.set(
                    "Type",
                    Object::Array(vec![Object::Name(b"ObjStm".to_vec())]),
                );
            }
        }
        Some((id, obj.clone()))
    });
    options.strict = true;
    let mut doc = Document::load_mem_with_options(&raw, options)?;
    doc.reference_table.cross_reference_type = probe.reference_table.cross_reference_type;
    doc.trailer = probe.trailer.clone();
    doc.trailer.remove(b"Encrypt");
    Ok(doc)
}

fn unlock_ebx(
    raw: Vec<u8>,
    probe: &Document,
    encrypt_id: Option<ObjectId>,
    user_key: &[u8],
) -> Result<TempPath> {
    let encrypt_dict = probe
        .trailer
        .get(b"Encrypt")
        .ok()
        .and_then(|v| match v {
            Object::Reference(id) => probe.get_dictionary(*id).ok(),
            Object::Dictionary(d) => Some(d),
            _ => None,
        })
        .ok_or("Missing PDF encryption dictionary")?
        .clone();

    let license_b64 = encrypt_dict
        .get(b"ADEPT_LICENSE")
        .and_then(Object::as_str)
        .map_err(|_| "Missing ADEPT_LICENSE in PDF encryption dictionary")?;
    let deflated = decode64(license_b64)?;
    let mut rights_bytes = Vec::new();
    DeflateDecoder::new(&deflated[..])
        .take(16 * 1024 * 1024 + 1)
        .read_to_end(&mut rights_bytes)?;
    if rights_bytes.len() > 16 * 1024 * 1024 {
        return Err("ADEPT license exceeds size limit".into());
    }
    let rights_xml = String::from_utf8(rights_bytes)?;
    let raw_bookkey = crate::adobe::bookkey(&rights_xml, user_key)?;

    let bit_length = encrypt_dict
        .get(b"Length")
        .and_then(Object::as_i64)
        .unwrap_or(0) as usize;
    let byte_length = bit_length / 8;
    let ebx_v = encrypt_dict.get(b"V").and_then(Object::as_i64).unwrap_or(4);
    let encrypt_metadata = encrypt_dict
        .get(b"EncryptMetadata")
        .and_then(Object::as_bool)
        .unwrap_or(true);

    let (version, bookkey): (u8, &[u8]) = if byte_length > 0 {
        if raw_bookkey.len() == byte_length {
            (if ebx_v == 3 { 3 } else { 2 }, &raw_bookkey)
        } else if raw_bookkey.len() == byte_length + 1 {
            (raw_bookkey[0], &raw_bookkey[1..])
        } else {
            return Err("The supplied Adobe key did not unlock this PDF".into());
        }
    } else {
        (if ebx_v == 3 { 3 } else { 2 }, &raw_bookkey)
    };
    if bookkey.is_empty() {
        return Err("Empty PDF content key".into());
    }

    let mut doc = load_ebx_objects(raw, probe)?;

    if let Some(id) = encrypt_id {
        doc.objects.remove(&id);
    }
    for (&id, obj) in &mut doc.objects {
        let key = object_key(bookkey, version, id);
        decrypt_object(obj, &key, encrypt_metadata);
    }

    let objstm_ids: Vec<ObjectId> = doc
        .objects
        .iter()
        .filter_map(|(&id, obj)| {
            let stream = obj.as_stream().ok()?;
            let marker = stream.dict.get(b"Type").ok()?.as_array().ok()?;
            matches!(marker.as_slice(), [Object::Name(name)] if name == b"ObjStm").then_some(id)
        })
        .collect();
    for id in objstm_ids {
        if let Some(Object::Stream(mut stream)) = doc.objects.remove(&id) {
            stream.dict.set("Type", Object::Name(b"ObjStm".to_vec()));
            let obj_stream =
                lopdf::ObjectStream::new_with_limit(&stream, Some(MEMBER_LIMIT as usize))?;
            let count = usize::try_from(stream.dict.get(b"N")?.as_i64()?)?;
            if obj_stream.objects.len() != count {
                return Err("Incomplete PDF object stream".into());
            }
            for (inner_id, inner_obj) in obj_stream.objects {
                if matches!(probe.reference_table.get(inner_id.0),
                    Some(XrefEntry::Compressed { container, .. }) if *container == id.0)
                {
                    doc.objects.insert(inner_id, inner_obj);
                }
            }
        }
    }

    for (&num, entry) in &probe.reference_table.entries {
        if matches!(entry, XrefEntry::Compressed { .. }) && !doc.objects.contains_key(&(num, 0)) {
            return Err("Missing compressed PDF object".into());
        }
    }
    let mut tmp = temporary(".pdf")?;
    doc.save_to(tmp.as_file_mut())?;
    tmp.as_file().sync_all()?;
    Ok(tmp.into_temp_path())
}

pub(super) fn unlock(input: &Path, key: &[u8]) -> Result<TempPath> {
    let raw = std::fs::read(input)?;
    if let Ok(doc) = Document::load_mem(&raw) {
        let encrypt_ref = doc
            .trailer
            .get(b"Encrypt")
            .ok()
            .and_then(|v| v.as_reference().ok());
        let is_ebx = doc
            .trailer
            .get(b"Encrypt")
            .ok()
            .and_then(|v| match v {
                Object::Reference(id) => doc.get_dictionary(*id).ok(),
                Object::Dictionary(d) => Some(d),
                _ => None,
            })
            .and_then(|d| d.get(b"Filter").ok())
            .and_then(|f| f.as_name().ok())
            .is_some_and(|name| name == b"EBX_HANDLER");
        if is_ebx {
            return unlock_ebx(raw, &doc, encrypt_ref, key);
        }
    }
    let pw = std::str::from_utf8(key)?.trim_end_matches(['\r', '\n']);
    let mut options = lopdf::LoadOptions::with_password(pw);
    options.strict = true;
    let mut doc = Document::load_mem_with_options(&raw, options)?;
    if doc.is_encrypted() {
        doc.decrypt(pw)?;
    }
    let mut tmp = temporary(".pdf")?;
    doc.save_to(tmp.as_file_mut())?;
    tmp.as_file().sync_all()?;
    Ok(tmp.into_temp_path())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rc4_matches_rfc6229_vector() {
        // Key = "Key", Plaintext = "Plaintext" -> BBF316E8D940AF0AD3
        let ct = rc4(b"Key", b"Plaintext");
        assert_eq!(ct, [0xBB, 0xF3, 0x16, 0xE8, 0xD9, 0x40, 0xAF, 0x0A, 0xD3]);
        assert_eq!(rc4(b"Key", &ct), b"Plaintext");
    }

    #[test]
    fn object_key_derives_distinct_v2_and_v3_keys() {
        let bookkey = [0x11u8; 16];
        let k2 = object_key(&bookkey, 2, (4, 0));
        let k3 = object_key(&bookkey, 3, (4, 0));
        assert_eq!(k2.len(), 16);
        assert_eq!(k3.len(), 16);
        assert_ne!(k2, k3);
        // Short 5-byte key produces 10-byte object key (len + 5 <= 16).
        assert_eq!(object_key(&[1, 2, 3, 4, 5], 2, (1, 0)).len(), 10);
    }
}
