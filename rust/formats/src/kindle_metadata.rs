//! Edit Palm database metadata and image records without decoding or rebuilding a book.
use crate::metadata::{BookMetadata, save_edited_with_meta};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Cursor, Read, Seek, SeekFrom, Write},
    ops::Range,
    path::Path,
};
#[path = "kindle_locales.rs"]
mod locales;

fn locale(language: &str) -> u32 {
    let trimmed = language.trim();
    if let Some((iso3, _script, region)) = crate::languages::locale(trimmed) {
        let prefix = crate::languages::short_code(iso3).unwrap_or(iso3);
        if let Some(region) = region {
            let tag = format!("{prefix}-{region}");
            if let Some((_, value)) = locales::LOCALES
                .iter()
                .find(|(code, _)| code.eq_ignore_ascii_case(&tag))
            {
                return *value;
            }
        }
        if let Some((_, value)) = locales::LOCALES
            .iter()
            .find(|(code, _)| code.eq_ignore_ascii_case(prefix))
        {
            return *value;
        }
    }
    let mut parts = trimmed.split(['-', '_']);
    let prefix = parts.next().unwrap_or_default();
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
        save_edited_with_meta(path, &meta, None, move |out| {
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
            Ok(())
        })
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
        let start = 16usize
            .checked_add(read32(&raw, 20)? as usize)
            .ok_or("Unsupported Kindle MOBI header length")?;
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
        if !title.is_empty() && title.start < exth_end {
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
    fn encode(&self, s: &str) -> Vec<u8> {
        if self.codec == encoding_rs::UTF_8 {
            return s.as_bytes().to_vec();
        }
        let mut encoder = self.codec.new_encoder();
        let mut out = Vec::with_capacity(s.len());
        let mut buf = [0u8; 64];
        let mut rest = s;
        loop {
            let (res, read, written) =
                encoder.encode_from_utf8_without_replacement(rest, &mut buf, true);
            out.extend_from_slice(&buf[..written]);
            rest = &rest[read..];
            match res {
                encoding_rs::EncoderResult::InputEmpty => break,
                encoding_rs::EncoderResult::OutputFull => {}
                encoding_rs::EncoderResult::Unmappable(ch) => {
                    out.extend_from_slice(transliterate_cp1252(ch).as_bytes());
                }
            }
        }
        out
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
        // When an existing MOBI has an empty full title (e.g. offset 0, length 0),
        // it sits before `exth_end` and has no region after EXTH; place the title at the end.
        let title_range = if self.title.start < self.exth_end {
            self.raw.len()..self.raw.len()
        } else {
            self.title.clone()
        };
        // The protected payload is independent of the visible MOBI metadata.
        // A DRM table in record zero must move with the bytes it describes.
        let mut drm_offset = None;
        if self.raw.get(12..14) != Some(&[0, 0]) {
            if self.start < 0xb0 {
                return Err("Unsupported protected Kindle MOBI header length.".into());
            }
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
                    || !(start >= title_range.end
                        || (start >= self.exth_end && end <= title_range.start))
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
            if value != 0 {
                put32(&mut self.raw, 92, value as usize)?;
            }
        }
        let mut title = self.raw[self.title.clone()].to_vec();
        for (name, value) in fields {
            let (id, values) = match name.as_str() {
                "title" => {
                    if value.trim().is_empty() {
                        return Err("A Kindle book needs a title".into());
                    }
                    title = self.encode(value);
                    (503, vec![value.clone()])
                }
                "authors" => (100, crate::split_authors(value)),
                "uuid" => (112, vec![format!("calibre:{value}")]),
                "publisher" => (101, vec![value.clone()]),
                "comments" => (103, vec![value.clone()]),
                "isbn" => (104, vec![value.clone()]),
                "tags" => (
                    105,
                    value
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect(),
                ),
                "pubdate" => (106, vec![value.clone()]),
                "languages" => (
                    524,
                    value
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .take(1)
                        .map(crate::metadata::bcp47_or_short)
                        .collect(),
                ),
                "identifiers" => {
                    self.set(104, vec![]);
                    let pairs = crate::edit::split_identifier_pairs(value)?;
                    if pairs.is_empty() {
                        self.set(113, vec![]);
                        self.set(504, vec![]);
                        continue;
                    }
                    for (kind, val) in pairs {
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
                                vec![self.encode(&val)]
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
                .collect();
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
        let gap = &self.raw[self.exth_end..title_range.start];
        let new_gap_start = result.len();
        if drm_offset.is_some_and(|p| p < title_range.start) || gap.iter().any(|b| *b != 0) {
            result.extend(gap);
        }
        let offset = result.len();
        put32(&mut result, 84, offset)?;
        put32(&mut result, 88, title.len())?;
        result.extend(title);
        if let Some(old) = drm_offset {
            let new = if old >= title_range.end {
                result.len() + (old - title_range.end)
            } else {
                new_gap_start + (old - self.exth_end)
            };
            put32(&mut result, 0xa8, new)?;
        }
        result.extend(&self.raw[title_range.end..]);
        Ok(result)
    }
}

/// ASCII transliteration for characters unmappable in Windows-1252, avoiding
/// `encoding_rs`'s literal `&#NNNN;` HTML entity fallback on Kindle devices.
fn transliterate_cp1252(ch: char) -> &'static str {
    match ch {
        'Ā' | 'Ă' | 'Ą' => "A",
        'ā' | 'ă' | 'ą' => "a",
        'Ć' | 'Ĉ' | 'Ċ' | 'Č' => "C",
        'ć' | 'ĉ' | 'ċ' | 'č' => "c",
        'Ď' | 'Đ' => "D",
        'ď' | 'đ' => "d",
        'Ē' | 'Ĕ' | 'Ė' | 'Ę' | 'Ě' => "E",
        'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
        'Ĝ' | 'Ğ' | 'Ġ' | 'Ģ' => "G",
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => "g",
        'Ĥ' | 'Ħ' => "H",
        'ĥ' | 'ħ' => "h",
        'Ĩ' | 'Ī' | 'Ĭ' | 'Į' | 'İ' => "I",
        'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => "i",
        'Ĳ' => "IJ",
        'ĳ' => "ij",
        'Ĵ' => "J",
        'ĵ' => "j",
        'Ķ' => "K",
        'ķ' | 'ĸ' => "k",
        'Ĺ' | 'Ļ' | 'Ľ' | 'Ŀ' | 'Ł' => "L",
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => "l",
        'Ń' | 'Ņ' | 'Ň' | 'Ŋ' => "N",
        'ń' | 'ņ' | 'ň' | 'ŉ' | 'ŋ' => "n",
        'Ō' | 'Ŏ' | 'Ő' => "O",
        'ō' | 'ŏ' | 'ő' => "o",
        'Ŕ' | 'Ŗ' | 'Ř' => "R",
        'ŕ' | 'ŗ' | 'ř' => "r",
        'Ś' | 'Ŝ' | 'Ş' => "S",
        'ś' | 'ŝ' | 'ş' => "s",
        'Ţ' | 'Ť' | 'Ŧ' => "T",
        'ţ' | 'ť' | 'ŧ' => "t",
        'Ũ' | 'Ū' | 'Ŭ' | 'Ů' | 'Ű' | 'Ų' => "U",
        'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u",
        'Ŵ' => "W",
        'ŵ' => "w",
        'Ŷ' => "Y",
        'ŷ' => "y",
        'Ź' | 'Ż' => "Z",
        'ź' | 'ż' => "z",
        '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2015}' | '\u{2212}' => "-",
        '\u{2000}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => " ",
        '\u{2032}' | '\u{02BC}' | '\u{02BB}' => "'",
        '\u{2033}' => "\"",
        _ => "?",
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
fn read_header_metadata(db: &mut Database, header: &Header) -> Result<BookMetadata, String> {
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
    let cover = (read32(&header.raw, 108)? as usize)
        .checked_add(header.index(201).unwrap_or_default())
        .map(|index| picture(db, index))
        .transpose()?
        .flatten();
    let copy = crate::kindle_authors::copy_authors();
    let mut authors = Vec::new();
    let mut sorts = Vec::new();
    for raw in header.strings(100) {
        let author = raw.trim();
        if author.is_empty() {
            continue;
        }
        if let Some(display) = crate::kindle_authors::inverted_name(author, copy) {
            sorts.push(author.to_owned());
            authors.push(display);
        } else {
            authors.push(author.to_owned());
        }
    }
    Ok(BookMetadata {
        title,
        authors,
        author_sort: (!sorts.is_empty()).then(|| sorts.join(" & ")),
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

pub(crate) fn read(path: &Path) -> Result<BookMetadata, String> {
    let mut db = Database::open(path)?;
    let header = Header::parse(db.record(0, 16 << 20)?)?;
    let mut primary = read_header_metadata(&mut db, &header)?;
    if let Some(index) = header.index(121)
        && index > 0
        && db
            .record(index - 1, 16)
            .is_ok_and(|b| b.as_slice() == b"BOUNDARY")
        && let Ok(raw_kf8) = db.record(index, 16 << 20)
        && let Ok(kf8_header) = Header::parse(raw_kf8)
        && let Ok(kf8) = read_header_metadata(&mut db, &kf8_header)
    {
        let prefer_kf8 =
            header.codec != encoding_rs::UTF_8 && kf8_header.codec == encoding_rs::UTF_8;
        if (prefer_kf8 || primary.title.trim().is_empty()) && !kf8.title.trim().is_empty() {
            primary.title = kf8.title;
        }
        if (prefer_kf8 || primary.authors.is_empty()) && !kf8.authors.is_empty() {
            primary.authors = kf8.authors;
            primary.author_sort = kf8.author_sort;
        }
        if (prefer_kf8 || primary.tags.is_empty()) && !kf8.tags.is_empty() {
            primary.tags = kf8.tags;
        }
        if (prefer_kf8 || primary.languages.is_empty()) && !kf8.languages.is_empty() {
            primary.languages = kf8.languages;
        }
        if (prefer_kf8 || primary.publisher.is_none()) && kf8.publisher.is_some() {
            primary.publisher = kf8.publisher;
        }
        if (prefer_kf8 || primary.comments.is_none()) && kf8.comments.is_some() {
            primary.comments = kf8.comments;
        }
        if (prefer_kf8 || primary.pubdate.is_none()) && kf8.pubdate.is_some() {
            primary.pubdate = kf8.pubdate;
        }
        for (k, v) in kf8.identifiers {
            if prefer_kf8 {
                primary.identifiers.insert(k, v);
            } else {
                primary.identifiers.entry(k).or_insert(v);
            }
        }
        if primary.cover.is_none() && kf8.cover.is_some() {
            primary.cover = kf8.cover;
        }
    }
    Ok(primary)
}
pub(crate) fn edit(
    path: &Path,
    fields: &Fields,
    mut cover: Option<Option<&[u8]>>,
    device_send: bool,
) -> Result<(), String> {
    if fields.is_empty() && cover.is_none() {
        return Ok(());
    }
    let mut db = Database::open(path)?;
    let primary = Header::parse(db.record(0, 16 << 20)?)?;
    let image_base = read32(&primary.raw, 108)? as usize;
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
        let slot = headers[0]
            .1
            .index(201)
            .and_then(|offset| image_base.checked_add(offset));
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
            let old_rec_count = db.offsets.len() - 1;
            let declared = headers[0]
                .1
                .index(201)
                .and_then(|offset| image_base.checked_add(offset));
            let slot = if let Some(slot) = declared
                && picture(&mut db, slot)?.is_some()
            {
                slot
            } else {
                db.add_image_slot()?
            };
            let reader = image::ImageReader::new(Cursor::new(bytes))
                .with_guessed_format()
                .map_err(|e| e.to_string())?;
            let format = reader
                .format()
                .ok_or_else(|| "Unrecognized Kindle cover image format".to_owned())?;
            let image = reader.decode().map_err(|e| e.to_string())?;
            let mut full = Cursor::new(vec![]);
            let art = if matches!(
                format,
                image::ImageFormat::Jpeg | image::ImageFormat::Png | image::ImageFormat::Gif
            ) {
                bytes.to_vec()
            } else {
                image::DynamicImage::ImageRgb8(image.to_rgb8())
                    .write_to(&mut full, image::ImageFormat::Jpeg)
                    .map_err(|e| e.to_string())?;
                full.into_inner()
            };
            changes.insert(slot, art.clone());
            let update_thumb = |db: &mut Database,
                                changes: &mut BTreeMap<usize, Vec<u8>>,
                                thumb_slot: usize,
                                cover_slot: usize|
             -> Result<(), String> {
                if thumb_slot != cover_slot
                    && !changes.contains_key(&thumb_slot)
                    && let Some(old) = picture(db, thumb_slot)?
                {
                    let (w, h) = image::ImageReader::new(Cursor::new(old))
                        .with_guessed_format()
                        .map_err(|e| e.to_string())?
                        .into_dimensions()
                        .map_err(|e| e.to_string())?;
                    let mut data = Cursor::new(vec![]);
                    let thumb_image = image.thumbnail(w.clamp(1, 1024), h.clamp(1, 1024));
                    image::DynamicImage::ImageRgb8(thumb_image.to_rgb8())
                        .write_to(&mut data, image::ImageFormat::Jpeg)
                        .map_err(|e| e.to_string())?;
                    changes.insert(thumb_slot, data.into_inner());
                }
                Ok(())
            };
            let dual = headers.len() > 1;
            for (_, h) in &mut headers {
                let mut h_base = read32(&h.raw, 108)? as usize;
                let unset = h_base == 0xffff_ffff || h_base >= old_rec_count;
                if unset {
                    h_base = slot;
                    put32(&mut h.raw, 108, slot)?;
                } else if h_base > slot {
                    if dual {
                        // In a dual MOBI6+KF8 file, never lower KF8's first_image_index
                        // to a MOBI6 slot — doing so shifts every KF8 kindle:embed image.
                        if let Some(kf8_slot) = h.index(201).and_then(|o| h_base.checked_add(o))
                            && picture(&mut db, kf8_slot)?.is_some()
                        {
                            changes.insert(kf8_slot, art.clone());
                            if let Some(kf8_thumb) =
                                h.index(202).and_then(|o| h_base.checked_add(o))
                            {
                                update_thumb(&mut db, &mut changes, kf8_thumb, kf8_slot)?;
                            }
                            h.set(203, vec![vec![0; 4]]);
                        }
                        continue;
                    }
                    h_base = slot;
                    put32(&mut h.raw, 108, slot)?;
                }
                if !unset && let Some(thumb) = h.index(202).and_then(|i| h_base.checked_add(i)) {
                    update_thumb(&mut db, &mut changes, thumb, slot)?;
                }
                let h_offset = slot - h_base;
                h.set(201, vec![(h_offset as u32).to_be_bytes().to_vec()]);
                h.set(203, vec![vec![0; 4]]);
            }
        } else {
            // A jacket added to an originally imageless book is beyond the terminal
            // control records. Unlist it without removing or shifting any body record.
            let at_end = image_base.checked_add(2) == Some(db.offsets.len())
                || (image_base.checked_add(3) == Some(db.offsets.len())
                    && db
                        .record(image_base + 1, 4)
                        .is_ok_and(|r| r == [0xe9, 0x8e, 0x0d, 0x0a]));
            let terminal_jacket = image_base > 0
                && at_end
                && headers.iter().all(|(_, h)| {
                    read32(&h.raw, 108).is_ok_and(|b| {
                        let b = b as usize;
                        b == image_base || b >= db.offsets.len() - 1
                    })
                })
                && db
                    .record(image_base - 1, 1 << 20)
                    .is_ok_and(|r| r.starts_with(b"FCIS") || r.starts_with(b"FLIS"));
            if terminal_jacket {
                for (_, h) in &mut headers {
                    put32(&mut h.raw, 108, db.offsets.len() - 1)?;
                }
            } else {
                for (_, h) in &headers {
                    let h_base = read32(&h.raw, 108)? as usize;
                    if h_base < db.offsets.len() - 1 && picture(&mut db, h_base)?.is_some() {
                        return Err("Kindle readers use the first image as the cover when no cover is designated. Removing it would also remove book artwork.".into());
                    }
                }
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

#[cfg(test)]
mod tests {
    use super::Header;

    #[test]
    fn header_parse_rejects_overflowing_mobi_header_length() {
        let mut raw = vec![0u8; 160];
        raw[16..20].copy_from_slice(b"MOBI");
        raw[20..24].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(Header::parse(raw).is_err());
    }

    #[test]
    fn render_identifiers_empty_json_clears_exth_asin_while_empty_isbn_preserves_it() {
        use super::Fields;

        let build_header = |entries: &[(u32, &[u8])]| -> Header {
            let mut exth = b"EXTH\0\0\0\0".to_vec();
            exth.extend_from_slice(&(entries.len() as u32).to_be_bytes());
            for &(code, val) in entries {
                exth.extend_from_slice(&code.to_be_bytes());
                exth.extend_from_slice(&((val.len() + 8) as u32).to_be_bytes());
                exth.extend_from_slice(val);
            }
            while !exth.len().is_multiple_of(4) {
                exth.push(0);
            }
            let exth_len = exth.len() as u32;
            exth[4..8].copy_from_slice(&exth_len.to_be_bytes());

            let mobi_len: u32 = 132;
            let header_end = 16 + mobi_len as usize;
            let mut raw = vec![0u8; header_end];
            raw[16..20].copy_from_slice(b"MOBI");
            raw[20..24].copy_from_slice(&mobi_len.to_be_bytes());
            raw[28..32].copy_from_slice(&65001u32.to_be_bytes());
            raw[128..132].copy_from_slice(&0x40u32.to_be_bytes());
            raw.extend_from_slice(&exth);
            let title_pos = raw.len() as u32;
            let title = b"Book";
            raw.extend_from_slice(title);
            raw[84..88].copy_from_slice(&title_pos.to_be_bytes());
            raw[88..92].copy_from_slice(&(title.len() as u32).to_be_bytes());
            Header::parse(raw).unwrap()
        };

        let seed = &[
            (104, b"9780140449136".as_slice()),
            (113, b"B00MOBI123".as_slice()),
            (504, b"B00MOBI123".as_slice()),
        ];

        // "isbn:" clears EXTH 104 but preserves EXTH 113 and 504.
        let keep_asin = Header::parse(
            build_header(seed)
                .render(&Fields::from([("identifiers".into(), "isbn:".into())]))
                .unwrap(),
        )
        .unwrap();
        assert!(keep_asin.strings(104).is_empty());
        assert_eq!(keep_asin.strings(113), vec!["B00MOBI123"]);
        assert_eq!(keep_asin.strings(504), vec!["B00MOBI123"]);

        // "{}" clears EXTH 104, 113, and 504.
        let cleared = Header::parse(
            build_header(seed)
                .render(&Fields::from([("identifiers".into(), "{}".into())]))
                .unwrap(),
        )
        .unwrap();
        assert!(cleared.strings(104).is_empty());
        assert!(cleared.strings(113).is_empty());
        assert!(cleared.strings(504).is_empty());
    }
}
