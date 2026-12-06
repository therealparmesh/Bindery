//! Encoding and PalmDOC record conventions used by calibre's legacy writers.
use ebook_rs::Book;
use std::fmt::Write as _;
use std::io::{Cursor, Read, Write};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

pub(crate) fn plain_text(book: &Book) -> Result<String, String> {
    let bytes = book.export_txt_bytes().map_err(|e| e.to_string())?;
    let mut text = String::from_utf8(bytes).map_err(|e| e.to_string())?;
    let metadata = book.metadata();
    if !metadata.title.trim().is_empty() {
        let mut prefix = metadata.title.trim().to_owned();
        prefix.push('\n');
        if let Some(author) = metadata
            .creators
            .first()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            prefix.push_str(author);
            prefix.push('\n');
        }
        prefix.push('\n');
        if text.starts_with(&prefix) {
            text.drain(..prefix.len());
        }
    }
    Ok(text)
}

pub(crate) fn write_pdb(book: &Book) -> Result<Vec<u8>, String> {
    let text = plain_text(book)?
        .replace("\r\n", "\n")
        .replace('\n', "\r\n");
    let mut encoded = Vec::with_capacity(text.len());
    let mut utf8 = [0; 4];
    for ch in text.chars() {
        let (bytes, _, lost) = encoding_rs::WINDOWS_1252.encode(ch.encode_utf8(&mut utf8));
        if lost {
            encoded.push(b'?')
        } else {
            encoded.extend_from_slice(&bytes);
        }
    }
    let count = encoded.len() / 4096 + 1;
    let record_count = u16::try_from(count + 1).map_err(|_| "PalmDOC has too many text records")?;
    let mut doc = vec![0; 16];
    doc[0..2].copy_from_slice(&2u16.to_be_bytes());
    doc[4..8].copy_from_slice(&(encoded.len() as u32).to_be_bytes());
    doc[8..10].copy_from_slice(&(count as u16).to_be_bytes());
    doc[10..12].copy_from_slice(&4096u16.to_be_bytes());
    let mut records = vec![doc];
    for i in 0..count {
        records.push(
            calibre_palmdoc::compress(&encoded[i * 4096..((i + 1) * 4096).min(encoded.len())])
                .map_err(|e| e.to_string())?,
        );
    }
    let mut output = vec![0u8; 78];
    let mut title = Vec::new();
    for ch in book.metadata().title.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, ' ' | '-') {
            title.push(ch as u8);
        } else if title.last() != Some(&b'_') {
            title.push(b'_');
        }
        if title.len() == 31 {
            break;
        }
    }
    output[..title.len()].copy_from_slice(&title);
    output[60..68].copy_from_slice(b"TEXtREAd");
    output[68..72].copy_from_slice(&u32::from(record_count).to_be_bytes());
    output[76..78].copy_from_slice(&record_count.to_be_bytes());
    let mut offset = 80 + 8 * records.len();
    for record in &records {
        output.extend_from_slice(&(offset as u32).to_be_bytes());
        output.extend_from_slice(&[0; 4]);
        offset += record.len();
    }
    output.extend_from_slice(&[0; 2]);
    for record in records {
        output.extend(record);
    }
    Ok(output)
}

pub(crate) fn read_pdb(bytes: &[u8]) -> Result<Book, String> {
    let read16 = |p| {
        bytes
            .get(p..p + 2)
            .map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])))
            .ok_or("Truncated PalmDOC header")
    };
    let total = read16(76)?;
    if total < 2 || 78 + total * 8 > bytes.len() {
        return Err("Invalid PalmDOC record count".into());
    }
    let mut offsets: Vec<usize> = (0..total)
        .map(|i| {
            let p = 78 + i * 8;
            u32::from_be_bytes([bytes[p], bytes[p + 1], bytes[p + 2], bytes[p + 3]]) as usize
        })
        .collect();
    offsets.push(bytes.len());
    if offsets[0] < 78 + 8 * total
        || offsets.windows(2).any(|v| v[0] > v[1])
        || offsets[1] - offsets[0] < 16
    {
        return Err("Invalid PalmDOC record directory".into());
    }
    let first = offsets[0];
    let method = read16(first)?;
    let count = read16(first + 8)?;
    let declared = u32::from_be_bytes(
        bytes[first + 4..first + 8]
            .try_into()
            .map_err(|_| "Invalid PalmDOC header")?,
    ) as usize;
    if count >= total || !matches!(method, 1 | 2) {
        return Err("Invalid or unsupported PalmDOC record encoding".into());
    }
    let mut data = Vec::new();
    for bounds in offsets[1..=count + 1].windows(2) {
        let record = &bytes[bounds[0]..bounds[1]];
        if method == 1 {
            data.extend_from_slice(record);
        } else {
            data.extend(calibre_palmdoc::decompress(record).map_err(|e| e.to_string())?);
        }
        if data.len() > declared + 4096 {
            return Err("PalmDOC records exceed declared text size".into());
        }
    }
    data.truncate(declared);
    let title = String::from_utf8_lossy(&bytes[..32])
        .trim_end_matches('\0')
        .to_owned();
    let (text, _) = encoding_rs::WINDOWS_1252.decode_without_bom_handling(&data);
    let text = std::str::from_utf8(&data).unwrap_or(&text);
    ebook_rs::TxtBook::parse(text.as_bytes(), &title, false).map_err(|e| e.to_string())
}

pub(crate) fn rocket_book(book: &mut Book) -> Result<Vec<u8>, String> {
    // RocketBook readers decode body HTML as Windows-1252. Use numeric HTML
    // entities so a reader can display every character in Unicode HTML input.
    book.hydrate_all_sections();
    for sec in book.sections_mut() {
        let mut ascii = String::with_capacity(sec.raw_html.len());
        for ch in sec.raw_html.chars() {
            if ch.is_ascii() {
                ascii.push(ch);
            } else {
                let _ = write!(ascii, "&#{};", ch as u32);
            }
        }
        sec.raw_html = ascii;
    }
    book.export_rb_bytes().map_err(|e| e.to_string())
}

pub(crate) fn pmlz(book: &Book) -> Result<Vec<u8>, String> {
    // Palm markup's Unicode command is case sensitive; lowercase u enables
    // underlining. Preserve quoted backslashes and the encoder's image records.
    let data = book.export_pmlz_bytes().map_err(|e| e.to_string())?;
    let mut src = ZipArchive::new(Cursor::new(data)).map_err(|e| e.to_string())?;
    let mut out = ZipWriter::new(Cursor::new(Vec::new()));
    for i in 0..src.len() {
        let mut entry = src.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name().map_err(|e| e.to_string())?.into_owned();
        if name.ends_with(".pml") {
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
            let mut i = 0;
            while i + 1 < bytes.len() {
                if bytes[i] == b'\\' {
                    if bytes[i + 1] == b'u'
                        && bytes
                            .get(i + 2..i + 6)
                            .is_some_and(|v| v.iter().all(u8::is_ascii_hexdigit))
                    {
                        bytes[i + 1] = b'U';
                    }
                    i += 2;
                } else {
                    i += 1;
                }
            }
            out.start_file(
                name,
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
            )
            .map_err(|e| e.to_string())?;
            out.write_all(&bytes).map_err(|e| e.to_string())?;
        } else {
            out.raw_copy_file(entry).map_err(|e| e.to_string())?;
        }
    }
    Ok(out.finish().map_err(|e| e.to_string())?.into_inner())
}

/// Palm Markup Language stores text in Windows-1252, with Unicode escapes,
/// and companion PNG artwork next to the document in a bookname_img folder.
pub(crate) fn open_pml(path: &std::path::Path, name: &str) -> Result<Book, String> {
    use std::fs;
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    let source = encoding_rs::WINDOWS_1252.decode(&bytes).0;
    let mut decoded = String::with_capacity(source.len());
    let mut chars = source.chars();
    while let Some(c) = chars.next() {
        decoded.push(c);
        if c == '\\'
            && let Some(next) = chars.next()
        {
            decoded.push(if next == 'U' { 'u' } else { next });
        }
    }
    let mut archive = ebook_rs::EpubArchive::empty();
    archive.insert("book.pml", decoded.into_bytes());
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."))
        .canonicalize()
        .map_err(|e| e.to_string())?;
    for directory in [parent.join(format!("{name}_img")), parent.join("images")] {
        let Ok(directory) = directory.canonicalize() else {
            continue;
        };
        if !directory.starts_with(&parent) || !directory.is_dir() {
            continue;
        }
        let mut count = 0;
        for file in fs::read_dir(&directory).map_err(|e| e.to_string())? {
            let path = file.map_err(|e| e.to_string())?.path();
            if !path
                .extension()
                .and_then(|v| v.to_str())
                .is_some_and(|s| s.eq_ignore_ascii_case("png"))
            {
                continue;
            }
            let file = path.canonicalize().map_err(|e| e.to_string())?;
            if !file.starts_with(&directory) || !file.is_file() {
                continue;
            }
            let name = path
                .file_name()
                .and_then(|v| v.to_str())
                .ok_or("Invalid PML image name")?;
            archive.insert(
                format!("images/{name}"),
                fs::read(file).map_err(|e| e.to_string())?,
            );
            count += 1;
        }
        if count > 0 {
            break;
        }
    }
    ebook_rs::formats::parse_pmlz_archive(&archive, name).map_err(|e| e.to_string())
}
