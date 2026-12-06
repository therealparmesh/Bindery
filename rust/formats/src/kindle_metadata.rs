//! Edit Palm database metadata and image records without decoding or rebuilding a book.
use crate::metadata::BookMetadata;
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Cursor, Read, Seek, SeekFrom, Write},
    ops::Range,
    path::Path,
};
#[path = "kindle_locales.rs"]
mod locales;
#[path = "mobi_page_text.rs"]
pub(crate) mod page_text;

fn locale(language: &str) -> u32 {
    let mut parts = language.split('-');
    let raw = parts.next().unwrap_or_default();
    let prefix = isolang::Language::from_639_3(raw)
        .and_then(|l| l.to_639_1())
        .unwrap_or(raw);
    for region in parts {
        let tag = format!("{prefix}-{region}");
        if let Some((_, value)) = locales::LOCALES
            .iter()
            .find(|(code, _)| code.eq_ignore_ascii_case(&tag))
        {
            return *value;
        }
    }
    locales::LOCALES
        .iter()
        .find(|(code, _)| code.eq_ignore_ascii_case(prefix))
        .map_or(0, |row| row.1)
}
type Fields = BTreeMap<String, String>;

fn read32(data: &[u8], at: usize) -> Result<u32, String> {
    data.get(at..at + 4)
        .and_then(|s| s.try_into().ok())
        .map(u32::from_be_bytes)
        .ok_or("Truncated Kindle header".into())
}
fn put32(data: &mut [u8], at: usize, value: usize) -> Result<(), String> {
    let value = u32::try_from(value).map_err(|_| "Kindle records exceed 4 GiB")?;
    data.get_mut(at..at + 4)
        .ok_or("Truncated Kindle header")?
        .copy_from_slice(&value.to_be_bytes());
    Ok(())
}
struct Database {
    source: File,
    directory: Vec<u8>,
    offsets: Vec<u64>,
    directory_end: usize,
}
impl Database {
    fn open(path: &Path) -> Result<Self, String> {
        let mut source = File::open(path).map_err(|e| e.to_string())?;
        let size = source.metadata().map_err(|e| e.to_string())?.len();
        let mut directory = vec![0; 78];
        source
            .read_exact(&mut directory)
            .map_err(|e| e.to_string())?;
        if directory.get(60..68) != Some(b"BOOKMOBI") || read32(&directory, 72)? != 0 {
            return Err("Expected a single-list Kindle BOOK/MOBI database".into());
        }
        let count = u16::from_be_bytes([directory[76], directory[77]]) as usize;
        if count == 0 {
            return Err("Empty Kindle database".into());
        }
        directory.resize(78 + count * 8, 0);
        source
            .read_exact(&mut directory[78..])
            .map_err(|e| e.to_string())?;
        let mut offsets = (0..count)
            .map(|i| read32(&directory, 78 + i * 8).map(u64::from))
            .collect::<Result<Vec<_>, _>>()?;
        offsets.push(size);
        if offsets[0] < directory.len() as u64 || !offsets.is_sorted() {
            return Err("Invalid Kindle record offsets".into());
        }
        Ok(Self {
            source,
            directory_end: directory.len(),
            directory,
            offsets,
        })
    }
    fn range(&self, id: usize) -> Result<Range<u64>, String> {
        let p = self
            .offsets
            .get(id..=id.checked_add(1).ok_or("Invalid record")?)
            .ok_or("Kindle record index outside the database")?;
        Ok(p[0]..p[1])
    }
    fn record(&mut self, id: usize, limit: u64) -> Result<Vec<u8>, String> {
        let r = self.range(id)?;
        if r.end - r.start > limit {
            return Err(format!("Kindle record {id} exceeds its size limit"));
        }
        self.source
            .seek(SeekFrom::Start(r.start))
            .map_err(|e| e.to_string())?;
        let mut buf = vec![0; (r.end - r.start) as usize];
        self.source
            .read_exact(&mut buf)
            .map_err(|e| e.to_string())?;
        Ok(buf)
    }
    fn add_image_slot(&mut self) -> Result<usize, String> {
        // Keep the end-of-file marker last when present; otherwise append at the end.
        let rec_count = self.offsets.len() - 1;
        let last = rec_count - 1;
        let has_eof = self.range(last).is_ok_and(|r| r.end - r.start == 4)
            && self
                .record(last, 4)
                .is_ok_and(|r| r.as_slice() == [0xe9, 0x8e, 0x0d, 0x0a]);
        let insert_at = if has_eof { last } else { rec_count };
        let count = u16::try_from(rec_count + 1).map_err(|_| "Kindle record directory is full")?;
        let ids = self.directory[78..]
            .as_chunks::<8>()
            .0
            .iter()
            .map(|r| u32::from_be_bytes([0, r[5], r[6], r[7]]))
            .collect::<std::collections::BTreeSet<_>>();
        let id = (1..=0x00ff_ffff)
            .find(|v| !ids.contains(v))
            .ok_or("No Kindle record identifiers available")?;
        let mut entry = vec![0; 4];
        entry.extend(id.to_be_bytes());
        self.directory
            .splice(78 + insert_at * 8..78 + insert_at * 8, entry);
        self.directory[76..78].copy_from_slice(&count.to_be_bytes());
        self.offsets.insert(insert_at, self.offsets[insert_at]);
        Ok(insert_at)
    }
    fn save(mut self, path: &Path, changes: BTreeMap<usize, Vec<u8>>) -> Result<(), String> {
        let meta = self.source.metadata().map_err(|e| e.to_string())?;
        if read32(&self.directory, 52)? != 0 || read32(&self.directory, 56)? != 0 {
            return Err("Editing Kindle databases with application or sort-information pointers is unsupported.".into());
        }
        let mut pos = self.offsets[0] + (self.directory.len() - self.directory_end) as u64;
        for i in 0..self.offsets.len() - 1 {
            let range = self.range(i)?;
            put32(
                &mut self.directory,
                78 + i * 8,
                usize::try_from(pos).map_err(|_| "Kindle file too large")?,
            )?;
            pos += changes
                .get(&i)
                .map_or(range.end - range.start, |b| b.len() as u64);
        }
        if pos > u64::from(u32::MAX) {
            return Err("Kindle file exceeds 4 GiB".into());
        }
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
        let out = temp.as_file_mut();
        out.write_all(&self.directory).map_err(|e| e.to_string())?;
        let mut copy = |range: Range<u64>, out: &mut File| -> Result<(), String> {
            self.source
                .seek(SeekFrom::Start(range.start))
                .map_err(|e| e.to_string())?;
            if io::copy(&mut (&mut self.source).take(range.end - range.start), out)
                .map_err(|e| e.to_string())?
                != range.end - range.start
            {
                return Err("Kindle file changed while writing".into());
            }
            Ok(())
        };
        copy(self.directory_end as u64..self.offsets[0], out)?;
        for (i, r) in self.offsets.windows(2).enumerate() {
            if let Some(data) = changes.get(&i) {
                out.write_all(data).map_err(|e| e.to_string())?;
            } else {
                copy(r[0]..r[1], out)?;
            }
        }
        drop(self.source);
        out.flush().map_err(|e| e.to_string())?;
        out.set_permissions(meta.permissions())
            .map_err(|e| e.to_string())?;
        temp.persist(path).map_err(|e| e.to_string())?;
        Ok(())
    }
}

struct Header {
    raw: Vec<u8>,
    start: usize,
    exth_end: usize,
    title: Range<usize>,
    entries: Vec<(u32, Vec<u8>)>,
    codec: &'static encoding_rs::Encoding,
}
impl Header {
    fn parse(raw: Vec<u8>) -> Result<Self, String> {
        if raw.get(16..20) != Some(b"MOBI") {
            return Err("Missing Kindle MOBI header".into());
        }
        let start = 16 + read32(&raw, 20)? as usize;
        if start < 132 || start > raw.len() {
            return Err("Unsupported Kindle MOBI header length".into());
        }
        let codec = match read32(&raw, 28)? {
            65001 => encoding_rs::UTF_8,
            1252 => encoding_rs::WINDOWS_1252,
            _ => return Err("Unsupported Kindle text encoding".into()),
        };
        let title_pos = read32(&raw, 84)? as usize;
        let title = title_pos
            ..title_pos
                .checked_add(read32(&raw, 88)? as usize)
                .ok_or("Invalid Kindle title")?;
        if raw.get(title.clone()).is_none() {
            return Err("Invalid Kindle title range".into());
        }
        let mut entries = vec![];
        let mut exth_end = start;
        if read32(&raw, 128)? & 0x40 != 0 {
            if raw.get(start..start + 4) != Some(b"EXTH") {
                return Err("Missing Kindle EXTH metadata".into());
            }
            let len = read32(&raw, start + 4)? as usize;
            exth_end = start.checked_add(len).ok_or("Invalid EXTH size")?;
            if len < 12 || exth_end > raw.len() {
                return Err("Invalid EXTH size".into());
            }
            let count = read32(&raw, start + 8)? as usize;
            if count > (len - 12) / 8 {
                return Err("Invalid EXTH record count".into());
            }
            let mut p = start + 12;
            for _ in 0..count {
                let id = read32(&raw, p)?;
                let len = read32(&raw, p + 4)? as usize;
                let end = p.checked_add(len).ok_or("Invalid EXTH entry")?;
                if len < 8 || end > exth_end {
                    return Err("Invalid EXTH entry".into());
                }
                entries.push((id, raw[p + 8..end].to_vec()));
                p = end;
            }
        }
        if title.start < exth_end {
            return Err("Overlapping Kindle title and metadata".into());
        }
        Ok(Self {
            raw,
            start,
            exth_end,
            title,
            entries,
            codec,
        })
    }
    fn index(&self, code: u32) -> Option<usize> {
        let v = self
            .entries
            .iter()
            .find(|(k, _)| *k == code)
            .and_then(|(_, b)| read32(b, 0).ok())?;
        (v != u32::MAX).then_some(v as usize)
    }
    fn strings(&self, code: u32) -> Vec<String> {
        self.entries
            .iter()
            .filter(|(k, _)| *k == code)
            .map(|(_, v)| self.codec.decode(v).0.into_owned())
            .collect()
    }
    fn encode(&self, s: &str) -> Result<Vec<u8>, String> {
        let (bytes, _, _) = self.codec.encode(s);
        Ok(bytes.into_owned())
    }
    fn set(&mut self, code: u32, values: Vec<Vec<u8>>) {
        let pos = self
            .entries
            .iter()
            .position(|(n, _)| *n == code)
            .unwrap_or(self.entries.len());
        self.entries.retain(|(id, _)| *id != code);
        self.entries
            .splice(pos..pos, values.into_iter().map(|v| (code, v)));
    }
    fn render(mut self, fields: &Fields) -> Result<Vec<u8>, String> {
        // The protected payload is independent of the visible MOBI metadata.
        // A DRM table in record zero must move with the bytes it describes.
        let mut drm_offset = None;
        if self.raw.get(12..14) != Some(&[0, 0]) {
            if read32(&self.raw, 128)? & 0x40 == 0 {
                return Err("Cannot safely update protected Kindle metadata without EXTH.".into());
            }
            let count = read32(&self.raw, 0xac)? as usize;
            if count != 0 {
                let start = read32(&self.raw, 0xa8)? as usize;
                let size = count
                    .checked_mul(48)
                    .ok_or("Invalid Kindle DRM table size")?;
                let end = start
                    .checked_add(size)
                    .ok_or("Invalid Kindle DRM table range")?;
                if end > self.raw.len()
                    || !(start >= self.title.end
                        || (start >= self.exth_end && end <= self.title.start))
                {
                    return Err(
                        "Cannot safely relocate the protected Kindle metadata table.".into(),
                    );
                }
                drm_offset = Some(start);
            }
        }
        if let Some(langs) = fields.get("languages")
            && let Some(primary) = langs.split(',').map(str::trim).find(|s| !s.is_empty())
        {
            let value = locale(primary);
            put32(&mut self.raw, 92, value as usize)?;
        }
        let mut title = self.raw[self.title.clone()].to_vec();
        for (name, value) in fields {
            let (id, values) = match name.as_str() {
                "title" => {
                    if value.trim().is_empty() {
                        return Err("A Kindle book needs a title".into());
                    }
                    title = self.encode(value)?;
                    (503, vec![value.clone()])
                }
                "authors" => (100, crate::split_authors(value)),
                "uuid" => (112, vec![format!("calibre:{value}")]),
                "publisher" => (101, vec![value.clone()]),
                "comments" => (103, vec![value.clone()]),
                "isbn" => (104, vec![value.clone()]),
                "tags" => (
                    105,
                    vec![
                        value
                            .split(',')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join("; "),
                    ],
                ),
                "pubdate" => (106, vec![value.clone()]),
                "languages" => (
                    524,
                    value
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .take(1)
                        .map(|s| {
                            isolang::Language::from_639_3(s)
                                .and_then(|l| l.to_639_1())
                                .unwrap_or(s)
                                .to_owned()
                        })
                        .collect(),
                ),
                "identifiers" => {
                    self.set(104, vec![]);
                    for (kind, val) in crate::edit::split_identifier_pairs(value)? {
                        let codes: &[u32] = match kind.as_str() {
                            "isbn" => &[104],
                            "amazon" | "asin" | "mobi-asin" => &[113, 504],
                            other => {
                                return Err(format!("Kindle cannot store identifier type {other}"));
                            }
                        };
                        for code in codes {
                            let values = if val.is_empty() {
                                vec![]
                            } else {
                                vec![self.encode(&val)?]
                            };
                            self.set(*code, values);
                        }
                    }
                    continue;
                }
                key => return Err(format!("Kindle embedded metadata does not define {key}")),
            };
            let bytes = values
                .iter()
                .filter(|s| !s.is_empty())
                .map(|s| self.encode(s))
                .collect::<Result<Vec<_>, _>>()?;
            self.set(id, bytes);
        }
        let mut ext = b"EXTH\0\0\0\0\0\0\0\0".to_vec();
        put32(&mut ext, 8, self.entries.len())?;
        for (code, data) in self.entries {
            ext.extend(code.to_be_bytes());
            ext.extend(
                u32::try_from(data.len() + 8)
                    .map_err(|_| "Metadata too large")?
                    .to_be_bytes(),
            );
            ext.extend(data);
        }
        while !ext.len().is_multiple_of(4) {
            ext.push(0);
        }
        let len = ext.len();
        put32(&mut ext, 4, len)?;
        let mut result = self.raw[..self.start].to_vec();
        let flags = read32(&result, 128)? | 0x40;
        put32(&mut result, 128, flags as usize)?;
        result.extend(ext);
        // Retain unrecognized bytes between the EXTH block and the full title.
        let gap = &self.raw[self.exth_end..self.title.start];
        let new_gap_start = result.len();
        if drm_offset.is_some_and(|p| p < self.title.start) || gap.iter().any(|b| *b != 0) {
            result.extend(gap);
        }
        let offset = result.len();
        put32(&mut result, 84, offset)?;
        put32(&mut result, 88, title.len())?;
        result.extend(title);
        if let Some(old) = drm_offset {
            let new = if old >= self.title.end {
                result.len() + (old - self.title.end)
            } else {
                new_gap_start + (old - self.exth_end)
            };
            put32(&mut result, 0xa8, new)?;
        }
        result.extend(&self.raw[self.title.end..]);
        Ok(result)
    }
}
fn picture(db: &mut Database, index: usize) -> Result<Option<Vec<u8>>, String> {
    if index >= db.offsets.len() - 1 {
        return Ok(None);
    }
    // Check the signature before allocating an arbitrary non-image body record.
    let r = db.range(index)?;
    db.source
        .seek(SeekFrom::Start(r.start))
        .map_err(|e| e.to_string())?;
    let mut signature = vec![0; (r.end - r.start).min(32) as usize];
    db.source
        .read_exact(&mut signature)
        .map_err(|e| e.to_string())?;
    if image::guess_format(&signature).is_err() {
        return Ok(None);
    }
    db.record(index, 128 << 20).map(Some)
}
pub(crate) fn read(path: &Path) -> Result<BookMetadata, String> {
    let mut db = Database::open(path)?;
    let header = Header::parse(db.record(0, 16 << 20)?)?;
    let first = |k| header.strings(k).into_iter().next();
    let title = first(503).unwrap_or_else(|| {
        header
            .codec
            .decode(&header.raw[header.title.clone()])
            .0
            .into_owned()
    });
    let mut identifiers = BTreeMap::new();
    if let Some(s) = first(104).filter(|s| !s.trim().is_empty()) {
        identifiers.insert("isbn".into(), s);
    }
    if let Some(s) = first(113)
        .or_else(|| first(504))
        .filter(|s| !s.trim().is_empty())
    {
        identifiers.insert("mobi-asin".into(), s);
    }
    let tags = header
        .strings(105)
        .iter()
        .flat_map(|s| s.split(';'))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    let mut languages: Vec<_> = header
        .strings(524)
        .into_iter()
        .map(|s| crate::metadata::language(&s))
        .filter(|s| !s.is_empty())
        .collect();
    if languages.is_empty() {
        let code = read32(&header.raw, 92)?;
        let language = locales::LOCALES
            .iter()
            .find(|(_, v)| *v == code)
            .or_else(|| {
                locales::LOCALES
                    .iter()
                    .find(|(_, v)| *v & 0xff == code & 0xff)
            });
        if let Some((name, _)) = language {
            let base = name.split('-').next().unwrap_or(name);
            languages.push(
                isolang::Language::from_639_1(base)
                    .map(|l| l.to_639_3().to_string())
                    .unwrap_or_else(|| base.to_string()),
            );
        }
    }
    let index = read32(&header.raw, 108)? as usize + header.index(201).unwrap_or_default();
    let cover = picture(&mut db, index)?;
    Ok(BookMetadata {
        title,
        authors: header.strings(100),
        tags,
        languages,
        identifiers,
        cover,
        publisher: first(101),
        comments: first(103),
        pubdate: first(106),
        ..Default::default()
    })
}
pub(crate) fn edit(
    path: &Path,
    fields: &Fields,
    mut cover: Option<Option<&[u8]>>,
    device_send: bool,
) -> Result<(), String> {
    let mut db = Database::open(path)?;
    let primary = Header::parse(db.record(0, 16 << 20)?)?;
    let mut image_base = read32(&primary.raw, 108)? as usize;
    let mut changes = BTreeMap::new();
    let secondary = primary.index(121);
    let mut headers = vec![(0, primary)];
    if let Some(index) = secondary {
        if index == 0 || db.record(index - 1, 16)?.as_slice() != b"BOUNDARY" {
            return Err("Invalid joint Kindle header boundary".into());
        }
        headers.push((index, Header::parse(db.record(index, 16 << 20)?)?));
    }
    // Stock's send-time writer replaces existing jackets, and leaves a book
    // without a designated cover alone. Explicit edits may add a jacket.
    if device_send && cover.is_some() {
        let slot = headers[0].1.index(201).map(|offset| image_base + offset);
        if let Some(slot) = slot {
            if picture(&mut db, slot)?.is_none() {
                cover = None;
            }
        } else {
            cover = None;
        }
    }
    if let Some(replacement) = cover {
        if let Some(bytes) = replacement {
            let declared = headers[0].1.index(201).map(|offset| image_base + offset);
            let slot = if let Some(slot) = declared
                && picture(&mut db, slot)?.is_some()
            {
                slot
            } else {
                let slot = db.add_image_slot()?;
                if image_base > slot {
                    image_base = slot;
                    put32(&mut headers[0].1.raw, 108, slot)?;
                }
                slot
            };
            let image = image::ImageReader::new(Cursor::new(bytes))
                .with_guessed_format()
                .map_err(|e| e.to_string())?
                .decode()
                .map_err(|e| e.to_string())?;
            let format = image::guess_format(bytes).map_err(|e| e.to_string())?;
            let mut full = Cursor::new(vec![]);
            let art = if matches!(
                format,
                image::ImageFormat::Jpeg | image::ImageFormat::Png | image::ImageFormat::Gif
            ) {
                bytes.to_vec()
            } else {
                image
                    .write_to(&mut full, image::ImageFormat::Jpeg)
                    .map_err(|e| e.to_string())?;
                full.into_inner()
            };
            changes.insert(slot, art);
            if let Some(thumb) = headers[0].1.index(202).map(|i| image_base + i)
                && thumb != slot
                && let Some(old) = picture(&mut db, thumb)?
            {
                let (w, h) = image::ImageReader::new(Cursor::new(old))
                    .with_guessed_format()
                    .map_err(|e| e.to_string())?
                    .into_dimensions()
                    .map_err(|e| e.to_string())?;
                let mut data = Cursor::new(vec![]);
                let thumb_image = image.thumbnail(w.clamp(1, 1024), h.clamp(1, 1024));
                thumb_image
                    .write_to(&mut data, image::ImageFormat::Jpeg)
                    .map_err(|e| e.to_string())?;
                changes.insert(thumb, data.into_inner());
            }
            for (_, h) in &mut headers {
                let mut h_base = read32(&h.raw, 108)? as usize;
                if h_base > slot {
                    h_base = slot;
                    put32(&mut h.raw, 108, slot)?;
                }
                let h_offset = slot - h_base;
                h.set(201, vec![(h_offset as u32).to_be_bytes().to_vec()]);
                h.set(203, vec![vec![0; 4]]);
            }
        } else {
            // A jacket added to an originally imageless book is beyond the terminal
            // control records. Unlist it without removing or shifting any body record.
            let terminal_jacket = image_base > 0
                && image_base + 3 == db.offsets.len()
                && db
                    .record(image_base + 1, 4)
                    .is_ok_and(|r| r == [0xe9, 0x8e, 0x0d, 0x0a])
                && db
                    .record(image_base - 1, 1 << 20)
                    .is_ok_and(|r| r.starts_with(b"FCIS") || r.starts_with(b"FLIS"));
            if terminal_jacket {
                put32(&mut headers[0].1.raw, 108, db.offsets.len() - 1)?;
            } else if picture(&mut db, image_base)?.is_some() {
                return Err("Kindle readers use the first image as the cover when no cover is designated. Removing it would also remove book artwork.".into());
            }
            for (_, h) in &mut headers {
                for id in [201, 202, 203] {
                    h.set(id, vec![]);
                }
            }
        }
    }
    for (i, h) in headers {
        changes.insert(i, h.render(fields)?);
    }
    db.save(path, changes)
}

fn encode_vwi_forward(mut val: u32, out: &mut Vec<u8>) {
    let mut bytes = [0u8; 5];
    let mut len = 0;
    loop {
        bytes[len] = (val & 0x7f) as u8;
        val >>= 7;
        len += 1;
        if val == 0 {
            break;
        }
    }
    for i in (0..len).rev() {
        let mut b = bytes[i];
        if i == 0 {
            b |= 0x80;
        }
        out.push(b);
    }
}

fn build_mobi6_ncx(entries: &[(String, u32, u32, u32)]) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let mut cncx = Vec::new();
    let mut label_offsets = Vec::with_capacity(entries.len());
    for (label, _, _, _) in entries {
        label_offsets.push(cncx.len() as u32);
        let bytes = label.as_bytes();
        encode_vwi_forward(bytes.len() as u32, &mut cncx);
        cncx.extend_from_slice(bytes);
    }

    // Leaf INDX record
    let mut leaf = vec![0u8; 192];
    leaf[0..4].copy_from_slice(b"INDX");
    leaf[4..8].copy_from_slice(&192u32.to_be_bytes());
    leaf[16..20].copy_from_slice(&1u32.to_be_bytes()); // leaf
    leaf[24..28].copy_from_slice(&(entries.len() as u32).to_be_bytes());
    leaf[28..32].copy_from_slice(&0xFFFF_FFFFu32.to_be_bytes());
    leaf[32..36].copy_from_slice(&0xFFFF_FFFFu32.to_be_bytes());

    let mut leaf_offsets = Vec::with_capacity(entries.len());
    let mut last_key = [b'0'; 4];
    for (i, (_, pos, len, depth)) in entries.iter().enumerate() {
        leaf_offsets.push(leaf.len() as u16);
        let key = format!("{i:04x}");
        last_key.copy_from_slice(&key.as_bytes()[..4]);
        leaf.push(4);
        leaf.extend_from_slice(&last_key);
        leaf.push(0x0F); // tags 1, 2, 3, 4 present
        encode_vwi_forward(*pos, &mut leaf);
        encode_vwi_forward(*len, &mut leaf);
        encode_vwi_forward(label_offsets[i], &mut leaf);
        encode_vwi_forward(*depth, &mut leaf);
    }
    let leaf_idxt = leaf.len() as u32;
    leaf[20..24].copy_from_slice(&leaf_idxt.to_be_bytes());
    leaf.extend_from_slice(b"IDXT");
    for off in leaf_offsets {
        leaf.extend_from_slice(&off.to_be_bytes());
    }
    while !leaf.len().is_multiple_of(4) {
        leaf.push(0);
    }

    // Header INDX record
    let mut hdr = vec![0u8; 192];
    hdr[0..4].copy_from_slice(b"INDX");
    hdr[4..8].copy_from_slice(&192u32.to_be_bytes());
    hdr[16..20].copy_from_slice(&2u32.to_be_bytes()); // header
    hdr[24..28].copy_from_slice(&1u32.to_be_bytes()); // 1 leaf record
    hdr[28..32].copy_from_slice(&65001u32.to_be_bytes()); // UTF-8
    hdr[32..36].copy_from_slice(&0xFFFF_FFFFu32.to_be_bytes());
    hdr[36..40].copy_from_slice(&(entries.len() as u32).to_be_bytes());
    hdr[52..56].copy_from_slice(&1u32.to_be_bytes()); // 1 CNCX record
    hdr[180..184].copy_from_slice(&192u32.to_be_bytes()); // TAGX offset

    // TAGX table
    hdr.extend_from_slice(b"TAGX");
    hdr.extend_from_slice(&32u32.to_be_bytes());
    hdr.extend_from_slice(&1u32.to_be_bytes());
    hdr.extend_from_slice(&[1, 1, 0x01, 0]);
    hdr.extend_from_slice(&[2, 1, 0x02, 0]);
    hdr.extend_from_slice(&[3, 1, 0x04, 0]);
    hdr.extend_from_slice(&[4, 1, 0x08, 0]);
    hdr.extend_from_slice(&[0, 0, 0x00, 1]);

    let hdr_entry_off = hdr.len() as u16;
    hdr.push(4);
    hdr.extend_from_slice(&last_key);
    hdr.extend_from_slice(&(entries.len() as u16).to_be_bytes());

    let hdr_idxt = hdr.len() as u32;
    hdr[20..24].copy_from_slice(&hdr_idxt.to_be_bytes());
    hdr.extend_from_slice(b"IDXT");
    hdr.extend_from_slice(&hdr_entry_off.to_be_bytes());
    while !hdr.len().is_multiple_of(4) {
        hdr.push(0);
    }

    (hdr, leaf, cncx)
}

fn encode_jpeg_thumbnail(cover_bytes: &[u8]) -> Result<Vec<u8>, String> {
    let img = image::ImageReader::new(Cursor::new(cover_bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .decode()
        .map_err(|e| e.to_string())?;
    let thumb = img.thumbnail(200, 300).to_rgb8();
    let mut out = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(thumb)
        .write_to(&mut out, image::ImageFormat::Jpeg)
        .map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

fn convert_image_to_jpeg(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let img = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .decode()
        .map_err(|e| e.to_string())?;
    let rgb = img.to_rgb8();
    let mut out = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(rgb)
        .write_to(&mut out, image::ImageFormat::Jpeg)
        .map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

fn decompress_mobi_text(db: &mut Database, primary: &Header) -> Option<String> {
    let method = u16::from_be_bytes([primary.raw[0], primary.raw[1]]);
    let text_count = u16::from_be_bytes([primary.raw[8], primary.raw[9]]) as usize;
    if text_count == 0 || text_count >= db.offsets.len() - 1 || !matches!(method, 1 | 2) {
        return None;
    }
    let mut html = Vec::new();
    for rec_idx in 1..=text_count {
        let rec = db.record(rec_idx, 1 << 20).ok()?;
        if method == 1 {
            html.extend_from_slice(&rec);
        } else {
            html.extend(bindery_palmdoc::decompress(&rec).ok()?);
        }
    }
    Some(String::from_utf8_lossy(&html).into_owned())
}

/// Postprocess a freshly converted MOBI6 or AZW3 file:
/// - Write full EXTH metadata (all authors, identifiers, language, cdetype=EBOK)
/// - For MOBI6, transcode PNG/WebP image records to JPEG for legacy Kindle compatibility
/// - For MOBI6, emit an NCX INDX/CNCX record tree when TOC entries are provided
/// - Ensure EXTH 202 points to a dedicated resized JPEG cover thumbnail
pub(crate) fn postprocess_converted(
    path: &Path,
    fields: &Fields,
    is_mobi6: bool,
    toc_entries: &[(String, usize, u32)],
) -> Result<(), String> {
    let mut db = Database::open(path)?;
    let primary = Header::parse(db.record(0, 16 << 20)?)?;
    let image_base = read32(&primary.raw, 108)? as usize;
    let rec_count = db.offsets.len() - 1;
    let mut changes = BTreeMap::new();

    let secondary = primary.index(121);
    let mut headers = vec![(0, primary)];
    if let Some(index) = secondary {
        if index == 0 || db.record(index - 1, 16)?.as_slice() != b"BOUNDARY" {
            return Err("Invalid joint Kindle header boundary".into());
        }
        headers.push((index, Header::parse(db.record(index, 16 << 20)?)?));
    }

    // 1. For MOBI6, transcode PNG/WebP image records to JPEG.
    if is_mobi6 && image_base < rec_count {
        for idx in image_base..rec_count {
            if let Some(raw_img) = picture(&mut db, idx)?
                && let Ok(fmt) = image::guess_format(&raw_img)
                && !matches!(fmt, image::ImageFormat::Jpeg | image::ImageFormat::Gif)
                && let Ok(jpeg) = convert_image_to_jpeg(&raw_img)
            {
                changes.insert(idx, jpeg);
            }
        }
    }

    // 2. Ensure EXTH 501 (cdetype) = "EBOK" on all headers.
    for (_, h) in &mut headers {
        if h.strings(501).is_empty() {
            h.set(501, vec![b"EBOK".to_vec()]);
        }
    }

    // 3. Ensure EXTH 202 (thumbnail_offset) points to a dedicated resized JPEG thumbnail.
    if image_base < rec_count {
        let cover_rel = headers[0].1.index(201);
        let cover_slot = cover_rel.map(|off| image_base + off);
        let cover_bytes = if let Some(slot) = cover_slot {
            if let Some(converted) = changes.get(&slot) {
                Some(converted.clone())
            } else {
                picture(&mut db, slot)?
            }
        } else {
            None
        };
        if let (Some(cover_slot), Some(cover_bytes)) = (cover_slot, cover_bytes) {
            let existing_thumb_slot = headers[0].1.index(202).map(|off| image_base + off);
            let needs_thumb = match existing_thumb_slot {
                None => true,
                Some(slot) if slot == cover_slot => true,
                Some(slot) => picture(&mut db, slot)?
                    .and_then(|b| image::guess_format(&b).ok())
                    .is_none_or(|fmt| fmt != image::ImageFormat::Jpeg),
            };
            if needs_thumb && let Ok(thumb_jpeg) = encode_jpeg_thumbnail(&cover_bytes) {
                let thumb_slot = db.add_image_slot()?;
                changes.insert(thumb_slot, thumb_jpeg);
                for (_, h) in &mut headers {
                    let mut h_base = read32(&h.raw, 108)? as usize;
                    if h_base > thumb_slot {
                        h_base = thumb_slot;
                        put32(&mut h.raw, 108, thumb_slot)?;
                    }
                    let h_offset = thumb_slot - h_base;
                    h.set(202, vec![(h_offset as u32).to_be_bytes().to_vec()]);
                }
            }
        }
    }

    // 4. For MOBI6, inject NCX INDX + CNCX records when TOC entries are present.
    if is_mobi6
        && !toc_entries.is_empty()
        && headers[0].1.raw.len() >= 248
        && read32(&headers[0].1.raw, 244)? == u32::MAX
        && let Some(html) = decompress_mobi_text(&mut db, &headers[0].1)
    {
        let mut section_starts = vec![0u32];
        let mut search_from = 0usize;
        while let Some(rel) = html[search_from..].find("<mbp:pagebreak/>") {
            let after = search_from + rel + "<mbp:pagebreak/>".len();
            section_starts.push(after as u32);
            search_from = after;
        }
        let html_len = html.len() as u32;
        let mut ncx_entries = Vec::with_capacity(toc_entries.len());
        for (i, (label, spine_idx, depth)) in toc_entries.iter().enumerate() {
            let pos = section_starts
                .get(*spine_idx)
                .copied()
                .unwrap_or_else(|| *section_starts.last().unwrap_or(&0));
            let next_pos = toc_entries
                .get(i + 1)
                .and_then(|(_, next_idx, _)| section_starts.get(*next_idx).copied())
                .unwrap_or(html_len);
            let len = next_pos.saturating_sub(pos).max(1);
            ncx_entries.push((label.clone(), pos, len, *depth));
        }
        if !ncx_entries.is_empty() {
            let (hdr_rec, leaf_rec, cncx_rec) = build_mobi6_ncx(&ncx_entries);
            let hdr_slot = db.add_image_slot()?;
            let leaf_slot = db.add_image_slot()?;
            let cncx_slot = db.add_image_slot()?;
            changes.insert(hdr_slot, hdr_rec);
            changes.insert(leaf_slot, leaf_rec);
            changes.insert(cncx_slot, cncx_rec);
            put32(&mut headers[0].1.raw, 244, hdr_slot)?;
        }
    }

    for (i, h) in headers {
        changes.insert(i, h.render(fields)?);
    }
    db.save(path, changes)
}
