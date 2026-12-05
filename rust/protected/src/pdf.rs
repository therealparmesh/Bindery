//! Unlock standard password-protected PDFs and Adobe ADEPT / NOOK `/EBX_HANDLER` PDFs.
use super::*;
use flate2::read::DeflateDecoder;
use lopdf::{Document, Object, ObjectId};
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

fn mask_pdf_name(buf: &mut [u8], needle: &[u8], replacement: &[u8]) {
    debug_assert_eq!(needle.len(), replacement.len());
    let mut i = 0;
    while i + needle.len() <= buf.len() {
        if &buf[i..i + needle.len()] == needle {
            let next = buf.get(i + needle.len()).copied();
            let boundary = next.is_none_or(|b| !b.is_ascii_alphanumeric());
            if boundary {
                buf[i..i + needle.len()].copy_from_slice(replacement);
                i += needle.len();
                continue;
            }
        }
        i += 1;
    }
}

fn unlock_ebx(
    raw: &[u8],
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
    let mut raw_bookkey = crate::adobe::bookkey(&rights_xml, user_key)?;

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

    let (version, key_slice): (u8, &[u8]) = if byte_length > 0 {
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
    let bookkey = Zeroizing::new(key_slice.to_vec());
    raw_bookkey.clear();

    // Load all objects without lopdf withholding them behind its Standard-only encrypt handler.
    // Same-length name masking preserves every xref byte offset in the file.
    let mut masked = raw.to_vec();
    mask_pdf_name(&mut masked, b"/Encrypt", b"/Xncrypt");
    mask_pdf_name(&mut masked, b"/ObjStm", b"/XbjStm");
    let mut doc = Document::load_mem(&masked)?;

    let ids: Vec<ObjectId> = doc.objects.keys().copied().collect();
    for id in ids {
        if Some(id) == encrypt_id {
            continue;
        }
        let key = object_key(&bookkey, version, id);
        if let Some(obj) = doc.objects.get_mut(&id) {
            decrypt_object(obj, &key, encrypt_metadata);
        }
    }

    let objstm_ids: Vec<ObjectId> = doc
        .objects
        .iter()
        .filter_map(|(&id, obj)| {
            let stream = obj.as_stream().ok()?;
            stream
                .dict
                .get(b"Type")
                .ok()
                .and_then(|v| v.as_name().ok())
                .filter(|&name| name == b"XbjStm")
                .map(|_| id)
        })
        .collect();
    for id in objstm_ids {
        if let Some(Object::Stream(mut stream)) = doc.objects.remove(&id) {
            stream.dict.set("Type", Object::Name(b"ObjStm".to_vec()));
            if let Ok(obj_stream) = lopdf::ObjectStream::new(&stream) {
                for (inner_id, inner_obj) in obj_stream.objects {
                    doc.objects.entry(inner_id).or_insert(inner_obj);
                }
            }
        }
    }

    doc.trailer.remove(b"Encrypt");
    doc.trailer.remove(b"Xncrypt");
    if let Some(id) = encrypt_id {
        doc.objects.remove(&id);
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
            return unlock_ebx(&raw, &doc, encrypt_ref, key);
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

    #[test]
    fn mask_pdf_name_preserves_length_and_skips_longer_names() {
        let mut buf = b"<< /Encrypt 5 0 R /EncryptMetadata false /ObjStm /ObjStmExtra >>".to_vec();
        let orig_len = buf.len();
        mask_pdf_name(&mut buf, b"/Encrypt", b"/Xncrypt");
        mask_pdf_name(&mut buf, b"/ObjStm", b"/XbjStm");
        assert_eq!(buf.len(), orig_len);
        assert_eq!(
            &buf,
            b"<< /Xncrypt 5 0 R /EncryptMetadata false /XbjStm /ObjStmExtra >>"
        );
    }
}
