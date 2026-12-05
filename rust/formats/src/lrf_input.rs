//! Read unencrypted Sony BBeB objects in their page-tree and stream order.
//! Object IDs, stream formats and tag sizes follow calibre's LRF parser.
use ebook_rs::{Book, EpubArchive, NavPoint, dom::xml_escape as esc};
use flate2::read::ZlibDecoder;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    io::Read,
};

fn take<'a>(src: &mut &'a [u8], n: usize) -> Result<&'a [u8], String> {
    let (p, tail) = src.split_at_checked(n).ok_or("Truncated Sony BBeB data")?;
    *src = tail;
    Ok(p)
}
fn w(b: &[u8], p: usize) -> Result<u16, String> {
    Ok(u16::from_le_bytes(
        b.get(p..p + 2)
            .ok_or("Invalid BBeB word")?
            .try_into()
            .unwrap(),
    ))
}
fn d(b: &[u8], p: usize) -> Result<u32, String> {
    Ok(u32::from_le_bytes(
        b.get(p..p + 4)
            .ok_or("Invalid BBeB dword")?
            .try_into()
            .unwrap(),
    ))
}
fn q(b: &[u8], p: usize) -> Result<usize, String> {
    usize::try_from(u64::from_le_bytes(
        b.get(p..p + 8)
            .ok_or("Invalid BBeB index")?
            .try_into()
            .unwrap(),
    ))
    .map_err(|e| e.to_string())
}
fn unicode(b: &[u8]) -> String {
    String::from_utf16_lossy(
        &b.as_chunks::<2>()
            .0
            .iter()
            .map(|v| u16::from_le_bytes([v[0], v[1]]))
            .collect::<Vec<_>>(),
    )
}

fn tag<'a>(src: &mut &'a [u8]) -> Result<(u8, &'a [u8]), String> {
    let head = take(src, 2)?;
    if head[1] != 0xf5 {
        return Err("Invalid Sony BBeB tag".into());
    }
    let size = match head[0] {
        0x0 | 0x29 | 0xf9 => 6,
        0x1 | 0x5 | 0x6 | 0x4d | 0x62 | 0x63 | 0x64 | 0x65 | 0x66 | 0x67 | 0x68 | 0x69 | 0x6a
        | 0x6b | 0x6e | 0x71 | 0x72 | 0x81 | 0x82 | 0xa2 | 0xa6 | 0xa8 | 0xa9 | 0xaa | 0xab
        | 0xac | 0xad | 0xae | 0xb1 | 0xb2 | 0xb3 | 0xb4 | 0xb5 | 0xb6 | 0xb7 | 0xb8 | 0xb9
        | 0xba | 0xbb | 0xbc | 0xbd | 0xbe | 0xc1 | 0xc2 | 0xc4 | 0xc7 | 0xc9 | 0xd2 | 0xd6 => 0,
        0x2 | 0x3 | 0x4 | 0x7 | 0x8 | 0x9 | 0xa | 0x17 | 0x18 | 0x2d | 0x34 | 0x37 | 0x44
        | 0x45 | 0x4b | 0x4c | 0x53 | 0x5b | 0x7b | 0x7c | 0xa1 | 0xa7 | 0xd8 | 0xf2 | 0xf3
        | 0xf5 | 0xf6 | 0xf7 | 0xf8 => 4,
        0xd | 0xe | 0x11 | 0x12 | 0x13 | 0x14 | 0x15 | 0x19 | 0x1a | 0x1b | 0x1c | 0x1d | 0x1e
        | 0x21 | 0x22 | 0x23 | 0x24 | 0x25 | 0x26 | 0x27 | 0x28 | 0x2a | 0x2b | 0x2c | 0x2e
        | 0x31 | 0x32 | 0x33 | 0x35 | 0x36 | 0x38 | 0x39 | 0x3a | 0x3c | 0x3d | 0x3e | 0x41
        | 0x42 | 0x46 | 0x47 | 0x48 | 0x51 | 0x52 | 0x54 | 0x56 | 0x57 | 0x58 | 0x5e | 0x61
        | 0x6d | 0x75 | 0x76 | 0x77 | 0x79 | 0x7a | 0xc3 | 0xc5 | 0xc6 | 0xc8 | 0xca | 0xcc
        | 0xd4 | 0xda | 0xdb | 0xdc | 0xdd | 0xf1 | 0xf4 => 2,
        0x49 | 0x4a | 0x6c | 0xd9 => 8,
        0x4e | 0xd1 => 12,
        0x73 => 10,
        0xd7 => 14,
        0x0b | 0x5c => 2 + 4 * usize::from(w(src, 0)?),
        0x16 | 0x55 | 0x59 | 0x5a | 0x5d => 2 + usize::from(w(src, 0)?),
        0x78 => {
            if src.get(4..6) != Some(&[0x16, 0xf5]) {
                return Err("Bad Sony BBeB font attribute".into());
            }
            10 + usize::from(w(src, 6)?)
        }
        other => return Err(format!("Unsupported Sony BBeB tag f5{other:02x}")),
    };
    Ok((head[0], take(src, size)?))
}

fn inflated(raw: &[u8], n: usize, budget: &mut usize) -> Result<Vec<u8>, String> {
    *budget = budget.checked_sub(n).ok_or("Sony BBeB book is too large")?;
    let mut data = Vec::new();
    ZlibDecoder::new(raw)
        .take(n as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    if data.len() != n {
        return Err("Invalid Sony BBeB stream size".into());
    }
    Ok(data)
}
struct Object {
    kind: u16,
    flags: u16,
    stream: Vec<u8>,
    links: Vec<u32>,
}
fn object(
    mut src: &[u8],
    id: u32,
    xor_key: u16,
    budget: &mut usize,
) -> Result<Option<Object>, String> {
    let (kind, h) = tag(&mut src)?;
    if kind != 0 || d(h, 0)? != id {
        return Err("Invalid Sony BBeB object index".into());
    }
    let kind = w(h, 4)?;
    if !matches!(
        kind,
        1 | 2 | 6 | 8 | 0xa | 0xc | 0xd | 0x11 | 0x1c | 0x1d | 0x1e
    ) {
        return Ok(None);
    }
    let mut result = Object {
        kind,
        flags: 0,
        stream: vec![],
        links: vec![],
    };
    let mut len = 0;
    while !src.is_empty() {
        let (t, value) = tag(&mut src)?;
        match t {
            1 => break,
            4 => len = d(value, 0)? as usize,
            0x54 => result.flags = w(value, 0)?,
            5 => {
                let data = take(&mut src, len)?;
                let descrambled;
                let payload = if result.flags & 0x200 != 0 {
                    let mut buf = data.to_vec();
                    let raw_key = xor_key & 0xFF;
                    let key = if raw_key != 0 && raw_key <= 0xF0 {
                        ((buf.len() % usize::from(raw_key)) + 0xF) as u8
                    } else {
                        0
                    };
                    let limit = if buf.len() > 0x400 && matches!(kind, 0x11 | 0x17 | 0x19) {
                        0x400
                    } else {
                        buf.len()
                    };
                    for b in &mut buf[..limit] {
                        *b ^= key;
                    }
                    descrambled = buf;
                    descrambled.as_slice()
                } else {
                    data
                };
                result.stream = if result.flags & 0x100 != 0 {
                    let decoded = d(payload, 0)? as usize;
                    inflated(&payload[4..], decoded, budget)?
                } else {
                    *budget = budget
                        .checked_sub(payload.len())
                        .ok_or("Sony BBeB book is too large")?;
                    payload.to_vec()
                };
            }
            0x5c if kind == 1 => {
                for p in value[2..].as_chunks::<4>().0 {
                    result.links.push(d(p, 0)?)
                }
            }
            0x4c if kind == 0xc => result.links.push(d(value, 0)?),
            0x7b if kind == 0x1c => result.links.push(d(value, 0)?),
            _ => {}
        }
    }
    Ok(Some(result))
}

fn write_obj(
    id: u32,
    objects: &BTreeMap<u32, Object>,
    html: &mut String,
    stack: &mut BTreeSet<u32>,
    remaining: &mut usize,
) -> Result<(), String> {
    if stack.len() > 64 || !stack.insert(id) {
        return Err("Cyclic Sony BBeB page objects".into());
    }
    *remaining = remaining
        .checked_sub(1)
        .ok_or("Too many Sony BBeB page references")?;
    let Some(obj) = objects.get(&id) else {
        stack.remove(&id);
        return Ok(());
    };
    let mut data = obj.stream.as_slice();
    match obj.kind {
        2 | 6 | 8 | 0xd => {
            while !data.is_empty() {
                let (t, v) = tag(&mut data)?;
                match t {
                    3 => write_obj(d(v, 0)?, objects, html, stack, remaining)?,
                    0x49 => write_obj(d(v, 4)?, objects, html, stack, remaining)?,
                    _ => {}
                }
            }
        }
        0xc => {
            if let Some(image) = obj.links.first()
                && let Some(raw) = objects.get(image)
                && let Some(ext) = image_ext(raw.flags)
            {
                let _ = write!(html, r#"<img src="image{image}.{ext}" alt=""/>"#);
            }
        }
        0xa | 0x1d => {
            while !data.is_empty() {
                if data.len() < 2 {
                    return Err("Truncated Sony Unicode text".into());
                }
                if data[1] != 0xf5 {
                    let n = data
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .take_while(|v| v[1] != 0xf5)
                        .count()
                        * 2;
                    html.push_str(&esc(&unicode(take(&mut data, n)?)));
                    continue;
                }
                let (t, v) = tag(&mut data)?;
                match t {
                    0xcc => html.push_str(&esc(&unicode(take(&mut data, w(v, 0)? as usize)?))),
                    0xa1 => html.push_str("<p>"),
                    0xa2 => html.push_str("</p>"),
                    0xd2 => html.push_str("<br/>"),
                    0x81 => html.push_str("<i>"),
                    0x82 => html.push_str("</i>"),
                    0xb7 => html.push_str("<sup>"),
                    0xb8 => html.push_str("</sup>"),
                    0xb9 => html.push_str("<sub>"),
                    0xba => html.push_str("</sub>"),
                    0xa9 => html.push_str("<ruby>"),
                    0xaa => html.push_str("</ruby>"),
                    0xad => html.push_str("<rt>"),
                    0xae => html.push_str("</rt>"),
                    0xca => html.push(' '),
                    0xd1 => write_obj(d(v, 4)?, objects, html, stack, remaining)?,
                    _ => {}
                }
            }
        }
        _ => {}
    }
    stack.remove(&id);
    Ok(())
}
fn image_ext(flags: u16) -> Option<&'static str> {
    match flags & 255 {
        0x11 => Some("jpeg"),
        0x12 => Some("png"),
        0x13 => Some("bmp"),
        0x14 => Some("gif"),
        _ => None,
    }
}
pub fn read(bytes: &[u8]) -> Result<Book, String> {
    if !bytes.starts_with(b"L\0R\0F\0\0\0") {
        return Err("Invalid Sony BBeB signature".into());
    }
    let version = w(bytes, 8)?;
    let xor_key = w(bytes, 10)?;
    let root = d(bytes, 12)?;
    let count = q(bytes, 16)?;
    let table = q(bytes, 24)?;
    let mut budget = 512 * 1024 * 1024;
    let info_start: usize = if version > 800 { 88 } else { 83 };
    let compressed = w(bytes, 76)? as usize;
    let mut info = String::new();
    let mut thumb = None;
    if compressed >= 4 {
        let end = info_start + compressed - 4;
        let compressed = bytes
            .get(info_start..end)
            .ok_or("Truncated Sony book information")?;
        let text = inflated(compressed, d(bytes, info_start - 4)? as usize, &mut budget)?;
        info = ebook_rs::decode_bytes_with_encoding(&text, None);
        if version > 800 {
            let len = d(bytes, 80)? as usize;
            if len > 0 {
                thumb = bytes.get(end..end + len);
            }
        }
    }
    if count > 1_000_000 {
        return Err("Too many Sony BBeB objects".into());
    }
    let table = bytes
        .get(table..table.checked_add(count * 16).ok_or("Invalid BBeB index")?)
        .ok_or("Missing Sony BBeB object directory")?;
    let mut objects = BTreeMap::new();
    let mut trees = Vec::new();
    for row in table.as_chunks::<16>().0 {
        let id = d(row, 0)?;
        let offset = d(row, 4)? as usize;
        let n = d(row, 8)? as usize;
        let obj = object(
            bytes
                .get(offset..offset.checked_add(n).ok_or("Invalid BBeB object")?)
                .ok_or("Truncated Sony BBeB object")?,
            id,
            xor_key,
            &mut budget,
        )?;
        if let Some(obj) = obj {
            if obj.kind == 1 {
                trees.push(id);
            }
            objects.insert(id, obj);
        }
    }
    if let Some(root) = objects.get(&root).and_then(|o| o.links.first()) {
        trees.retain(|v| v != root);
        trees.insert(0, *root);
    }
    let mut archive = EpubArchive::empty();
    let (mut manifest, mut spine, mut cover) = (String::new(), String::new(), String::new());
    let mut pages = BTreeSet::new();
    let mut remaining = 1_000_000;
    for tree in trees {
        let Some(tree) = objects.get(&tree) else {
            continue;
        };
        for &p in &tree.links {
            if !pages.insert(p) {
                continue;
            }
            let mut html = format!(
                "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>Page {p}</title></head><body>"
            );
            write_obj(p, &objects, &mut html, &mut BTreeSet::new(), &mut remaining)?;
            html.push_str("</body></html>");
            archive.insert(format!("page{p}.xhtml"), html.into_bytes());
            let _ = write!(
                manifest,
                r#"<item id="page{p}" href="page{p}.xhtml" media-type="application/xhtml+xml"/>"#
            );
            let _ = write!(spine, r#"<itemref idref="page{p}"/>"#);
        }
    }
    if pages.is_empty() {
        return Err("Sony BBeB book has no readable pages".into());
    }
    let mut toc = vec![];
    for (id, obj) in objects {
        if obj.kind == 0x11
            && let Some(ext) = image_ext(obj.flags)
        {
            archive.insert(format!("image{id}.{ext}"), obj.stream);
            let _ = write!(
                manifest,
                r#"<item id="image{id}" href="image{id}.{ext}" media-type="image/{ext}"/>"#
            );
        } else if obj.kind == 0x1e && obj.stream.len() >= 4 {
            let n = w(&obj.stream, 0)? as usize;
            let mut raw = obj
                .stream
                .get(4 * (n + 1)..)
                .ok_or("Invalid BBeB contents")?;
            for _ in 0..n {
                let entry = take(&mut raw, 10)?;
                let page = d(entry, 0)?;
                let label = unicode(take(&mut raw, w(entry, 8)? as usize)?);
                if pages.contains(&page) {
                    let href = format!("page{page}.xhtml");
                    toc.push(NavPoint {
                        id: format!("bookmark{}", toc.len()),
                        label,
                        href: href.clone(),
                        full_path: href,
                        subitems: vec![],
                    });
                }
            }
        }
    }
    if let Some(bytes) = thumb
        && let Ok(fmt) = image::guess_format(bytes)
    {
        let name = format!("cover.{}", fmt.extensions_str()[0]);
        archive.insert(&name, bytes.to_vec());
        let _ = write!(
            manifest,
            r#"<item id="cover" href="{name}" media-type="{}"/>"#,
            fmt.to_mime_type()
        );
        cover = r#"<meta name="cover" content="cover"/>"#.into();
    }
    let doc = roxmltree::Document::parse(info.trim_start_matches('\u{feff}')).ok();
    let value = |tag: &str| {
        doc.as_ref()
            .and_then(|d| d.descendants().find(|n| n.tag_name().name() == tag))
            .and_then(|n| n.text())
            .unwrap_or("")
    };
    let opf = format!(
        r#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>{}</dc:title><dc:creator>{}</dc:creator><dc:language>{}</dc:language><dc:publisher>{}</dc:publisher><dc:subject>{}</dc:subject><dc:description>{}</dc:description>{cover}</metadata><manifest>{manifest}</manifest><spine>{spine}</spine></package>"#,
        esc(value("Title")),
        esc(value("Author")),
        esc(value("Language")),
        esc(value("Publisher")),
        esc(value("Category")),
        esc(value("FreeText"))
    );
    archive.insert("book.opf", opf.into_bytes());
    archive.insert(
        "META-INF/container.xml",
        br#"<container><rootfiles><rootfile full-path="book.opf"/></rootfiles></container>"#
            .to_vec(),
    );
    let mut book = Book::from_archive_with_passphrase(archive, None).map_err(|e| e.to_string())?;
    if !toc.is_empty() {
        *book.toc_mut() = toc;
    }
    Ok(book)
}
