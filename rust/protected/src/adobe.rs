use super::*;
use percent_encoding::percent_decode_str;
use roxmltree::{Document, Node};
use rsa::{Pkcs1v15Encrypt, RsaPrivateKey, pkcs1::DecodeRsaPrivateKey, pkcs8::DecodePrivateKey};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
const ENC: &str = "http://www.w3.org/2001/04/xmlenc#";
const ADEPT: &str = "http://ns.adobe.com/adept";
fn tag<'a>(doc: &'a Document<'a>, name: &str) -> Result<Node<'a, 'a>> {
    doc.descendants()
        .find(|n| n.has_tag_name((ADEPT, name)))
        .ok_or_else(|| format!("Missing Adobe rights field {name}").into())
}
pub(super) fn bookkey(rights: &str, user: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    let doc = Document::parse(rights)?;
    let elem = tag(&doc, "encryptedKey")?;
    let typ = elem.attribute("keyType").unwrap_or("0");
    let mut wrapped = decode64(elem.text().ok_or("Missing content key")?.as_bytes())?;
    if wrapped.len() <= 64 && wrapped.len() >= 16 && wrapped.len().is_multiple_of(16) {
        let key = Zeroizing::new(decode64(user)?);
        aes_blocks(
            key.get(..16).ok_or("Invalid Barnes & Noble exported key")?,
            &mut wrapped,
            Some([0; 16]),
        )?;
        unpad(&mut wrapped)?;
        let offset = wrapped.len().saturating_sub(16);
        return Ok(Zeroizing::new(wrapped.split_off(offset)));
    }
    if typ.parse::<u32>()? > 2 {
        let uid = |name| -> Result<[u8; 16]> {
            let field = tag(&doc, name)?
                .text()
                .ok_or("Missing Adobe identifier")?
                .trim_start_matches("urn:uuid:");
            Ok(
                *uuid::Uuid::parse_str(field.get(..36).ok_or("Invalid rights identifier")?)?
                    .as_bytes(),
            )
        };
        let mut iv = uid("resource")?;
        let device = uid("device")?;
        let fulfil = uid("fulfillment")?;
        for i in 0..16 {
            iv[i] ^= device[i] ^ fulfil[i];
        }
        let rem = typ.parse::<usize>()? % 16;
        let hash = Sha256::digest(typ.as_bytes());
        let mut kek = Zeroizing::new(Vec::from(&hash[2 * rem..16 + rem]));
        kek.extend_from_slice(&hash[rem..2 * rem]);
        aes_blocks(&kek, &mut wrapped, Some(iv))?;
        unpad(&mut wrapped)?
    }
    let key = RsaPrivateKey::from_pkcs1_der(user)
        .ok()
        .or_else(|| RsaPrivateKey::from_pkcs8_der(user).ok())
        .or_else(|| {
            let pem = std::str::from_utf8(user).ok()?;
            RsaPrivateKey::from_pkcs1_pem(pem)
                .ok()
                .or_else(|| RsaPrivateKey::from_pkcs8_pem(pem).ok())
        })
        .ok_or("Choose the exported Adobe Digital Editions private key for this book")?;
    Ok(Zeroizing::new(
        key.decrypt(Pkcs1v15Encrypt, &wrapped)
            .map_err(|_| "The supplied Adobe key did not unlock this book")?,
    ))
}
fn encryption_method<'a>(block: Node<'a, '_>) -> Option<&'a str> {
    block
        .children()
        .find(|n| n.has_tag_name((ENC, "EncryptionMethod")))
        .and_then(|n| n.attribute("Algorithm"))
}

fn is_font_obfuscation(method: Option<&str>) -> bool {
    matches!(
        method,
        Some("http://www.idpf.org/2008/embedding" | "http://ns.adobe.com/pdf/enc#RC")
    )
}

pub(super) fn check_clear_manifest(zip: &mut Archive) -> Result<()> {
    if zip.index_for_name("META-INF/encryption.xml").is_none() {
        return Ok(());
    }
    let (source, _) = xml(zip, "META-INF/encryption.xml")?;
    let manifest = Document::parse(&source)?;
    for block in manifest
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "EncryptedData")
    {
        if !is_font_obfuscation(encryption_method(block)) {
            return Err("This download declares encrypted resources and the Kobo database has no page keys for this title.".into());
        }
    }
    Ok(())
}

pub(super) fn unlock(mut zip: Archive, user: &[u8]) -> Result<TempPath> {
    let (rights, _) = xml(&mut zip, "META-INF/rights.xml")
        .map_err(|_| "This book has no supported Adobe or Barnes & Noble EPUB rights record")?;
    let key = bookkey(&rights, user)?;
    if key.len() != 16 {
        return Err("Invalid book key".into());
    }
    let (mut encryption, encoding) = xml(&mut zip, "META-INF/encryption.xml")?;
    let mut entries = HashMap::new();
    let mut remove = Vec::new();
    let mut remaining = false;
    {
        let doc = Document::parse(&encryption)?;
        for block in doc.root_element().children().filter(|n| n.is_element()) {
            if block.tag_name().name() != "EncryptedData" {
                remaining = true;
                continue;
            }
            let inflate = match encryption_method(block) {
                Some("http://www.w3.org/2001/04/xmlenc#aes128-cbc") => true,
                Some("http://ns.adobe.com/adept/xmlenc#aes128-cbc-uncompressed") => false,
                method if is_font_obfuscation(method) => {
                    remaining = true;
                    continue;
                }
                Some(algorithm) => {
                    return Err(format!("Unsupported EPUB resource encryption: {algorithm}").into());
                }
                None => return Err("Missing EPUB resource encryption method".into()),
            };
            let path = block
                .descendants()
                .find(|n| n.has_tag_name((ENC, "CipherReference")))
                .and_then(|n| n.attribute("URI"))
                .ok_or("Missing encrypted resource name")?;
            // CipherReference is a URI. Some older manifests use the literal ZIP
            // member name, including percent signs, so retain that fallback.
            let name = match percent_decode_str(path).decode_utf8() {
                Ok(decoded) if zip.index_for_name(&decoded).is_some() => decoded.into_owned(),
                _ => path.to_owned(),
            };
            entries.insert(name, inflate);
            remove.push(block.range());
        }
    }
    if entries.is_empty() {
        return Err("No supported encrypted resources".into());
    }
    for r in remove.into_iter().rev() {
        encryption.replace_range(r, "")
    }
    let mut changes: HashSet<_> = entries.keys().cloned().collect();
    changes.extend([
        "META-INF/rights.xml".into(),
        "META-INF/encryption.xml".into(),
    ]);
    rewrite(zip, &changes, |name, mut data| {
        if name == "META-INF/encryption.xml" {
            return Ok(remaining.then(|| encoding.encode(&encryption)));
        }
        if name == "META-INF/rights.xml" {
            return Ok(None);
        }
        aes_blocks(&key, &mut data, Some([0; 16]))?;
        unpad(&mut data)?;
        let content = data.get(16..).ok_or("Truncated EPUB resource")?;
        if entries[name] {
            let mut inflated = Vec::new();
            let mut decoder = flate2::read::DeflateDecoder::new(content).take(MEMBER_LIMIT + 1);
            if decoder.read_to_end(&mut inflated).is_ok() && decoder.get_ref().total_in() > 0 {
                if inflated.len() as u64 > MEMBER_LIMIT {
                    return Err("Inflated EPUB resource exceeds size limit".into());
                }
                return Ok(Some(inflated));
            }
        }
        Ok(Some(content.to_vec()))
    })
}
