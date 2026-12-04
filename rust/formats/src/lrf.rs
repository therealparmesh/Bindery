//! Sony BBeB object stream and object index. Tag IDs and units follow
//! calibre's pylrs/pylrf implementation and its 600 × 775 Sony device profile.
use crate::legacy_content::{Content, Item};
use ebook_rs::{Book, dom::xml_escape as esc};
use std::io::{Cursor, Write};

#[derive(Default)]
struct Tags(Vec<u8>);
impl Tags {
    fn tag(&mut self, id: u8) {
        self.0.extend([id, 0xf5]);
    }
    fn word(&mut self, id: u8, value: u16) {
        self.tag(id);
        self.0.extend(value.to_le_bytes());
    }
    fn dword(&mut self, id: u8, value: u32) {
        self.tag(id);
        self.0.extend(value.to_le_bytes());
    }
    fn unicode(&mut self, s: &str) -> Result<(), String> {
        let data: Vec<_> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
        self.0.extend(
            u16::try_from(data.len())
                .map_err(|_| "Sony BBeB string exceeds 65535 bytes")?
                .to_le_bytes(),
        );
        self.0.extend(data);
        Ok(())
    }
    fn stream(&mut self, flags: u16, bytes: &[u8]) -> Result<(), String> {
        self.word(0x54, flags);
        self.dword(
            0x04,
            u32::try_from(bytes.len()).map_err(|_| "Sony BBeB stream too large")?,
        );
        self.tag(0x05);
        self.0.extend(bytes);
        self.tag(0x06);
        Ok(())
    }
}

struct Object {
    id: u32,
    bytes: Vec<u8>,
}
fn object(id: u32, kind: u16, data: Tags) -> Object {
    let mut tags = Tags::default();
    tags.dword(0, id);
    tags.0.extend(kind.to_le_bytes());
    tags.0.extend(data.0);
    tags.tag(1);
    Object { id, bytes: tags.0 }
}

fn image(bytes: &[u8]) -> Result<(Vec<u8>, u16, u16, u16), String> {
    let mut decoded = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    if decoded.width() > 576 || decoded.height() > 750 {
        decoded = decoded.thumbnail(576, 750);
    }
    let (w, h) = (decoded.width() as u16, decoded.height() as u16);
    let mut png = Cursor::new(Vec::new());
    decoded
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok((png.into_inner(), 0x12, w, h))
}
fn metadata(book: &Book) -> String {
    let m = book.metadata();
    format!(
        "\u{feff}<?xml version=\"1.0\" encoding=\"utf-8\"?><Info version=\"1.1\"><BookInfo><Title reading=\"\">{}</Title><Author reading=\"\">{}</Author><BookID>{}</BookID><Publisher reading=\"\">{}</Publisher><Label/><Category>{}</Category><Classification/><FreeText>{}</FreeText></BookInfo><DocInfo><Language>{}</Language><Creator>Calibre Rune</Creator><Producer>Calibre Rune</Producer><Page>0</Page></DocInfo></Info>",
        esc(&m.title),
        esc(&m.creators.join(" & ")),
        esc(m.identifier.as_deref().unwrap_or("")),
        esc(m.publisher().unwrap_or("")),
        esc(&m.subjects.join(", ")),
        esc(m.description.as_deref().unwrap_or("")),
        esc(m.language())
    )
}
fn styles() -> Result<Vec<Object>, String> {
    let mut book = Tags::default();
    book.dword(0x7b, 2);
    let mut page = Tags::default();
    for (tag, value) in [
        (0x21, 11),
        (0x24, 11),
        (0x2c, 11),
        (0x25, 751),
        (0x26, 576),
        (0x35, 0x34),
    ] {
        page.word(tag, value);
    }
    let mut block = Tags::default();
    for (tag, value) in [(0x31, 576), (0x32, 100), (0x33, 0x12), (0x35, 0x34)] {
        block.word(tag, value);
    }
    let mut text = Tags::default();
    for (tag, value) in [
        (0x11, 100),
        (0x15, 400),
        (0x19, 25),
        (0x1b, 120),
        (0x1c, 12),
        (0x1d, 100),
        (0x3c, 1),
    ] {
        text.word(tag, value);
    }
    text.tag(0x16);
    text.unicode("Dutch801 Rm BT Roman")?;
    Ok(vec![
        object(1, 0x1c, book),
        object(3, 5, page),
        object(4, 7, block),
        object(5, 0x0b, text),
    ])
}

pub fn encode(book: &Book) -> Result<Vec<u8>, String> {
    let content = Content::from_book(book)?;
    let mut objects = styles()?;
    let mut next = 7u32;
    let mut image_ids = Vec::new();
    let mut thumb = Vec::new();
    for (i, raw) in content.images.iter().enumerate() {
        let (bytes, kind, w, h) = image(raw)?;
        let mut stream = Tags::default();
        stream.stream(kind, &bytes)?;
        objects.push(object(next, 0x11, stream));
        let mut picture = Tags::default();
        picture.tag(0x4a);
        for value in [0, 0, w, h] {
            picture.0.extend(value.to_le_bytes());
        }
        picture.tag(0x4b);
        picture.0.extend(w.to_le_bytes());
        picture.0.extend(h.to_le_bytes());
        picture.dword(0x4c, next);
        objects.push(object(next + 1, 0x0c, picture));
        image_ids.push((next + 1, w, h));
        next += 2;
        if content.cover == Some(i) {
            image::load_from_memory(&bytes)
                .map_err(|e| e.to_string())?
                .thumbnail(160, 220)
                .write_to(&mut Cursor::new(&mut thumb), image::ImageFormat::Jpeg)
                .map_err(|e| e.to_string())?;
        }
    }
    let mut pages = Vec::new();
    let mut toc_entries = Vec::new();
    for chapter in content.chapters {
        let (page_id, block_id, text_id) = (next, next + 1, next + 2);
        next += 3;
        let mut body = Tags::default();
        for item in chapter.items {
            body.dword(0xa1, 0); // Begin paragraph.
            match item {
                Item::Text(s) => {
                    let mut chunk = String::new();
                    let mut units = 0;
                    for ch in s.chars() {
                        if units + ch.len_utf16() > 32767 {
                            body.tag(0xcc);
                            body.unicode(&chunk)?;
                            chunk.clear();
                            units = 0;
                        }
                        chunk.push(ch);
                        units += ch.len_utf16();
                    }
                    if !chunk.is_empty() {
                        body.tag(0xcc);
                        body.unicode(&chunk)?;
                    }
                }
                Item::Image(i) => {
                    let (id, w, h) = image_ids[i];
                    body.tag(0xd1);
                    // BBeB plot dimensions are in 1/720 inch, display is 166 dpi.
                    body.0
                        .extend(((u32::from(w) * 720 / 166) as u16).to_le_bytes());
                    body.0
                        .extend(((u32::from(h) * 720 / 166) as u16).to_le_bytes());
                    body.0.extend(id.to_le_bytes());
                    body.0.extend(4u32.to_le_bytes());
                }
            }
            body.tag(0xa2);
            body.tag(0xd2);
        }
        let mut text = Tags::default();
        text.dword(3, 5);
        text.stream(0, &body.0)?;
        objects.push(object(text_id, 0x0a, text));
        let mut inner = Tags::default();
        inner.dword(3, text_id);
        let mut block = Tags::default();
        block.dword(3, 4);
        block.stream(0, &inner.0)?;
        objects.push(object(block_id, 6, block));
        let mut links = Tags::default();
        links.dword(3, block_id);
        let mut page = Tags::default();
        page.dword(3, 3);
        page.dword(0x7c, 2);
        page.stream(0, &links.0)?;
        objects.push(object(page_id, 2, page));
        pages.push(page_id);
        let mut entry = Tags::default();
        entry.0.extend(page_id.to_le_bytes());
        entry.0.extend(block_id.to_le_bytes());
        entry.unicode(&chapter.title)?;
        toc_entries.push(entry.0);
    }
    let mut tree = Tags::default();
    tree.word(
        0x5c,
        u16::try_from(pages.len()).map_err(|_| "Too many Sony BBeB chapter pages")?,
    );
    for id in pages {
        tree.0.extend(id.to_le_bytes());
    }
    objects.push(object(2, 1, tree));
    let mut toc_data = (toc_entries.len() as u32).to_le_bytes().to_vec();
    let mut offset = 0u32;
    for entry in &toc_entries {
        toc_data.extend(offset.to_le_bytes());
        offset += entry.len() as u32;
    }
    for entry in toc_entries {
        toc_data.extend(entry);
    }
    let mut toc = Tags::default();
    toc.stream(0, &toc_data)?;
    objects.push(object(6, 0x1e, toc));
    let doc = metadata(book);
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder
        .write_all(doc.as_bytes())
        .map_err(|e| e.to_string())?;
    let info = encoder.finish().map_err(|e| e.to_string())?;
    let size =
        u16::try_from(4 + info.len()).map_err(|_| "Sony BBeB metadata exceeds the header limit")?;
    let mut out = vec![0u8; 88];
    out[..8].copy_from_slice(b"L\0R\0F\0\0\0");
    for (pos, n) in [
        (8, 1000u16),
        (10, 65024),
        (36, 1),
        (42, 600),
        (44, 775),
        (46, 24),
        (76, size),
        (78, 0x11),
    ] {
        out[pos..pos + 2].copy_from_slice(&n.to_le_bytes());
    }
    for (pos, n) in [
        (12, 1u32),
        (38, 1660),
        (68, 6),
        (80, thumb.len() as u32),
        (84, doc.len() as u32),
    ] {
        out[pos..pos + 4].copy_from_slice(&n.to_le_bytes());
    }
    out[16..24].copy_from_slice(&(objects.len() as u64).to_le_bytes());
    out.extend(info);
    out.extend(thumb);
    let mut index = Vec::new();
    for obj in objects {
        let start = u32::try_from(out.len()).map_err(|_| "Sony BBeB file exceeds 4 GiB")?;
        if obj.id == 6 {
            out[72..76].copy_from_slice(&start.to_le_bytes());
        }
        for n in [obj.id, start, obj.bytes.len() as u32, 0] {
            index.extend(n.to_le_bytes());
        }
        out.extend(obj.bytes);
    }
    let start = out.len() as u64;
    out[24..32].copy_from_slice(&start.to_le_bytes());
    out.extend(index);
    Ok(out)
}
