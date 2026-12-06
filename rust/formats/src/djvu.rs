//! DjVu text-layer conversion follows calibre's DJVUFile and DJVUInput.
//! IFF boundaries use 16-bit alignment and the text zone tree follows the text.
use ebook_rs::Book;
use std::{fs, path::Path};

fn chunks(mut data: &[u8], depth: u8, text: &mut String) -> Result<(), String> {
    if depth > 64 {
        return Err("Too many nested DjVu forms".into());
    }
    while !data.is_empty() {
        let header = data.get(..8).ok_or("Truncated DjVu chunk")?;
        let n = u32::from_be_bytes(header[4..8].try_into().unwrap()) as usize;
        let payload = data.get(8..8 + n).ok_or("Truncated DjVu payload")?;
        match &header[..4] {
            b"FORM" => chunks(
                payload.get(4..).ok_or("Missing DjVu form type")?,
                depth + 1,
                text,
            )?,
            b"TXTz" | b"TXTa" => {
                let decoded;
                let bytes = if &header[..4] == b"TXTz" {
                    decoded = djvu_bzz::bzz_decode(payload).map_err(|e| e.to_string())?;
                    decoded.as_slice()
                } else {
                    payload
                };
                let header = bytes.get(..3).ok_or("Missing DjVu text length")?;
                let length = u32::from_be_bytes([0, header[0], header[1], header[2]]) as usize;
                let page =
                    std::str::from_utf8(bytes.get(3..3 + length).ok_or("Truncated DjVu text")?)
                        .map_err(|e| e.to_string())?;
                if text.len() + page.len() > 256 * 1024 * 1024 {
                    return Err("DjVu text is too large".into());
                }
                text.push_str(&page.replace('\n', " ").replace('\u{1f}', "\n\n"));
                text.push_str("\n\n");
            }
            _ => {}
        }
        data = data.get(8 + n + n % 2..).unwrap_or_default();
    }
    Ok(())
}

pub(crate) fn open(path: &Path, name: &str) -> Result<Book, String> {
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    let data = bytes
        .strip_prefix(b"AT&T")
        .filter(|v| v.starts_with(b"FORM"))
        .ok_or("Invalid DjVu signature")?;
    let mut text = String::new();
    chunks(data, 0, &mut text)?;
    if text.trim().is_empty() {
        return Err(
            "This DjVu file contains no text layer. Scanned pages require OCR for text conversion."
                .into(),
        );
    }
    ebook_rs::TxtBook::parse(text.as_bytes(), name, false).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plain_and_compressed_page_text_excludes_zone_tree() {
        let page = "Fenêtre ouverte.";
        let mut payload = (page.len() as u32).to_be_bytes()[1..].to_vec();
        payload.extend(page.as_bytes());
        payload.extend(b"unrendered zone data");
        for (kind, body) in [
            (b"TXTa", payload.clone()),
            (b"TXTz", djvu_bzz::bzz_encode(&payload)),
        ] {
            let mut chunk = kind.to_vec();
            chunk.extend((body.len() as u32).to_be_bytes());
            chunk.extend(body);
            let mut text = String::new();
            chunks(&chunk, 0, &mut text).unwrap();
            assert_eq!(text.trim(), page);
        }
    }
}
