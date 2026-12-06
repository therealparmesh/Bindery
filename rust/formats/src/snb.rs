//! SNBP000B layout from calibre's snbfile.py (GPLv3, Li Fanxi, 2010).
use crate::legacy_content::{Content, Item};
use ebook_rs::{Book, dom::xml_escape as esc};
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
};

const MAGIC: &[u8; 8] = b"SNBP000B";
const BLOCK: usize = 32768;
fn integer(out: &mut Vec<u8>, n: usize) -> Result<(), String> {
    out.extend(
        u32::try_from(n)
            .map_err(|_| "SNB exceeds 32-bit length")?
            .to_be_bytes(),
    );
    Ok(())
}
fn deflate(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut w = ZlibEncoder::new(Vec::new(), Compression::default());
    w.write_all(data).map_err(|e| e.to_string())?;
    w.finish().map_err(|e| e.to_string())
}
fn inflate(reader: impl Read, limit: usize) -> Result<Vec<u8>, String> {
    let mut dst = Vec::new();
    reader
        .take(limit as u64 + 1)
        .read_to_end(&mut dst)
        .map_err(|e| e.to_string())?;
    if dst.len() > limit {
        return Err("SNB block exceeds declared size".into());
    }
    Ok(dst)
}

pub(crate) fn encode(book: &Book) -> Result<Vec<u8>, String> {
    let mut files = BTreeMap::new();
    let content = Content::from_book(book)?;
    let mut image_names = Vec::new();
    for (i, data) in content.images.into_iter().enumerate() {
        let kind = image::guess_format(&data).map_err(|e| e.to_string())?;
        let name = format!("image{i}.{}", kind.extensions_str()[0]);
        files.insert(format!("snbc/images/{name}"), (true, data));
        image_names.push(name);
    }
    let m = book.metadata();
    let cover = content
        .cover
        .and_then(|i| image_names.get(i))
        .map_or("", String::as_str);
    let info = format!(
        "<book-snbf version=\"1.0\"><head><name>{}</name><author>{}</author><language>{}</language><publisher>{}</publisher><rights>{}</rights><abstract>{}</abstract><cover>{cover}</cover><generator>Calibre Rune</generator></head></book-snbf>",
        esc(&m.title),
        esc(&m.creators.join(" & ")),
        esc(m.language()),
        esc(m.publisher().unwrap_or("")),
        esc(m.rights.as_deref().unwrap_or("")),
        esc(m.description.as_deref().unwrap_or(""))
    );
    files.insert("snbf/book.snbf".into(), (false, info.into_bytes()));
    let mut toc = format!(
        "<toc-snbf><head><chapters>{}</chapters></head><body>",
        content.chapters.len()
    );
    for (i, c) in content.chapters.into_iter().enumerate() {
        let file = format!("ch{i}.snbc");
        toc.push_str(&format!(
            "<chapter src=\"{file}\">{}</chapter>",
            esc(&c.title)
        ));
        let mut chapter = format!("<snbc><head><title>{}</title></head><body>", esc(&c.title));
        for item in c.items {
            match item {
                Item::Text(s) => chapter.push_str(&format!("<text>{}</text>", esc(&s))),
                Item::Image(id) => chapter.push_str(&format!("<img>{}</img>", image_names[id])),
            }
        }
        chapter.push_str("</body></snbc>");
        files.insert(format!("snbc/{file}"), (false, chapter.into_bytes()));
    }
    toc.push_str("</body></toc-snbf>");
    files.insert("snbf/toc.snbf".into(), (false, toc.into_bytes()));
    pack(files)
}

fn pack(files: BTreeMap<String, (bool, Vec<u8>)>) -> Result<Vec<u8>, String> {
    let count = files.len();
    let (mut fat, mut names, mut binary, mut plain, mut records) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (name, (is_binary, data)) in files {
        integer(&mut fat, if is_binary { 0x01000000 } else { 0x41000000 })?;
        integer(&mut fat, names.len())?;
        integer(&mut fat, data.len())?;
        names.extend(name.as_bytes());
        names.push(0);
        let stream = if is_binary { &mut binary } else { &mut plain };
        records.push((is_binary, stream.len()));
        stream.extend(data);
    }
    fat.extend(names);
    let compressed = deflate(&fat)?;
    let mut out = MAGIC.to_vec();
    for n in [
        0x8000,
        0xA3A3A3,
        0,
        count,
        fat.len(),
        compressed.len(),
        binary.len(),
        plain.len(),
        0,
    ] {
        integer(&mut out, n)?;
    }
    out.extend(compressed);
    let mut tail = Vec::new();
    let binary_blocks = binary.len().div_ceil(BLOCK);
    for block in binary.chunks(BLOCK) {
        integer(&mut tail, out.len())?;
        out.extend(block);
    }
    for block in plain.chunks(BLOCK) {
        integer(&mut tail, out.len())?;
        let mut compressor = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::best());
        compressor.write_all(block).map_err(|e| e.to_string())?;
        let data = compressor.finish().map_err(|e| e.to_string())?;
        if data.len() >= BLOCK && block.len() == BLOCK {
            out.extend(block);
        } else {
            out.extend(data);
        }
    }
    for (binary, pos) in records {
        integer(
            &mut tail,
            pos / BLOCK + if binary { 0 } else { binary_blocks },
        )?;
        integer(&mut tail, pos % BLOCK)?;
    }
    let end = out.len();
    let tail = deflate(&tail)?;
    let size = tail.len();
    out.extend(tail);
    integer(&mut out, size)?;
    integer(&mut out, end)?;
    out.extend(MAGIC);
    Ok(out)
}

fn unpack(data: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let bad = || "Invalid or truncated SNB container".to_owned();
    fn num(b: &[u8], pos: usize) -> Option<usize> {
        Some(u32::from_be_bytes(b.get(pos..pos.checked_add(4)?)?.try_into().ok()?) as usize)
    }
    if data.len() < 60 || !data.starts_with(MAGIC) || !data.ends_with(MAGIC) {
        return Err(bad());
    }
    let n = num(data, 20).ok_or_else(bad)?;
    let fat_len = num(data, 24).ok_or_else(bad)?;
    let fat_zip = num(data, 28).ok_or_else(bad)?;
    let bin_len = num(data, 32).ok_or_else(bad)?;
    let plain_len = num(data, 36).ok_or_else(bad)?;
    if fat_len > 16 * 1024 * 1024
        || plain_len > 256 * 1024 * 1024
        || n.checked_mul(12).is_none_or(|v| v > fat_len)
    {
        return Err(bad());
    }
    let tail_pos = num(data, data.len() - 12).ok_or_else(bad)?;
    let tail_size = num(data, data.len() - 16).ok_or_else(bad)?;
    if tail_pos.checked_add(tail_size) != Some(data.len() - 16) {
        return Err(bad());
    }
    let get = |start: usize, size: usize| data.get(start..start.checked_add(size)?);
    let fat = inflate(ZlibDecoder::new(get(44, fat_zip).ok_or_else(bad)?), fat_len)?;
    let a = bin_len.div_ceil(BLOCK);
    let b = plain_len.div_ceil(BLOCK);
    let tail = inflate(
        ZlibDecoder::new(get(tail_pos, tail_size).ok_or_else(bad)?),
        (a + b) * 4 + 8 * n,
    )?;
    let binary = get(44 + fat_zip, bin_len).ok_or_else(bad)?;
    let mut plain = Vec::new();
    for i in a..a + b {
        let start = num(&tail, i * 4).ok_or_else(bad)?;
        let end = if i + 1 < a + b {
            num(&tail, (i + 1) * 4).ok_or_else(bad)?
        } else {
            tail_pos
        };
        let block = data.get(start..end).ok_or_else(bad)?;
        if block.len() == BLOCK {
            plain.extend(block);
        } else {
            plain.extend(inflate(bzip2::read::BzDecoder::new(block), BLOCK)?);
        }
    }
    if plain.len() != plain_len {
        return Err(bad());
    }
    let mut files = BTreeMap::new();
    for i in 0..n {
        let attr = num(&fat, i * 12).ok_or_else(bad)?;
        let names = fat
            .get(12 * n + num(&fat, i * 12 + 4).ok_or_else(bad)?..)
            .ok_or_else(bad)?;
        let name = std::str::from_utf8(names.split(|&b| b == 0).next().ok_or_else(bad)?)
            .map_err(|e| e.to_string())?;
        let size = num(&fat, i * 12 + 8).ok_or_else(bad)?;
        let entry = (a + b) * 4 + i * 8;
        let block = num(&tail, entry).ok_or_else(bad)?;
        let local = num(&tail, entry + 4).ok_or_else(bad)?;
        let (stream, base) = if attr & 0x41000000 == 0x41000000 {
            (plain.as_slice(), a)
        } else {
            (binary, 0)
        };
        let start = block
            .checked_sub(base)
            .and_then(|v| v.checked_mul(BLOCK))
            .and_then(|v| v.checked_add(local))
            .ok_or_else(bad)?;
        let bytes = stream
            .get(start..start.checked_add(size).ok_or_else(bad)?)
            .ok_or_else(bad)?;
        files.insert(name.to_owned(), bytes.to_vec());
    }
    Ok(files)
}

pub(crate) fn decode(data: &[u8]) -> Result<Book, String> {
    let files = unpack(data)?;
    let text = |name: &str| {
        std::str::from_utf8(files.get(name).ok_or_else(|| format!("Missing {name}"))?)
            .map_err(|e| e.to_string())
    };
    let info = roxmltree::Document::parse(text("snbf/book.snbf")?).map_err(|e| e.to_string())?;
    let value = |tag: &str| {
        info.descendants()
            .find(|n| n.tag_name().name() == tag)
            .and_then(|n| n.text())
            .unwrap_or("")
    };
    let toc = roxmltree::Document::parse(text("snbf/toc.snbf")?).map_err(|e| e.to_string())?;
    let mut archive = ebook_rs::EpubArchive::empty();
    let mut items = String::new();
    let mut spine = String::new();
    for (i, n) in toc
        .descendants()
        .filter(|n| n.tag_name().name() == "chapter")
        .enumerate()
    {
        let name = n.attribute("src").ok_or("Missing SNB chapter")?;
        let doc = roxmltree::Document::parse(text(&format!("snbc/{name}"))?)
            .map_err(|e| e.to_string())?;
        let mut html = format!(
            "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>{}</title></head><body>",
            esc(n.text().unwrap_or(""))
        );
        for part in doc.descendants().filter(|n| n.is_element()) {
            let v = esc(part.text().unwrap_or(""));
            match part.tag_name().name() {
                "text" => html.push_str(&format!("<p>{v}</p>")),
                "img" => html.push_str(&format!("<img src=\"images/{v}\"/>")),
                _ => {}
            }
        }
        html.push_str("</body></html>");
        let href = format!("chapter{i}.xhtml");
        items.push_str(&format!(
            "<item id=\"ch{i}\" href=\"{href}\" media-type=\"application/xhtml+xml\"/>"
        ));
        spine.push_str(&format!("<itemref idref=\"ch{i}\"/>"));
        archive.insert(href, html.into_bytes());
    }
    let mut cover = String::new();
    for (i, (path, bytes)) in files
        .iter()
        .filter(|(p, _)| p.starts_with("snbc/images/"))
        .enumerate()
    {
        let relative = &path[5..];
        let mime = ebook_rs::EpubArchive::get_mime_type(path);
        items.push_str(&format!(
            "<item id=\"img{i}\" href=\"{}\" media-type=\"{mime}\"/>",
            esc(relative)
        ));
        if relative.strip_prefix("images/") == Some(value("cover")) {
            cover = format!("<meta name=\"cover\" content=\"img{i}\"/>");
        }
        archive.insert(relative, bytes.clone());
    }
    let opf = format!(
        "<package xmlns=\"http://www.idpf.org/2007/opf\" version=\"2.0\"><metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:title>{}</dc:title><dc:creator>{}</dc:creator><dc:publisher>{}</dc:publisher><dc:language>{}</dc:language><dc:description>{}</dc:description>{cover}</metadata><manifest>{items}</manifest><spine>{spine}</spine></package>",
        esc(value("name")),
        esc(value("author")),
        esc(value("publisher")),
        esc(value("language")),
        esc(value("abstract"))
    );
    archive.insert("book.opf", opf.into_bytes());
    archive.insert(
        "META-INF/container.xml",
        br#"<container><rootfiles><rootfile full-path="book.opf"/></rootfiles></container>"#
            .to_vec(),
    );
    Book::from_archive_with_passphrase(archive, None).map_err(|e| e.to_string())
}
