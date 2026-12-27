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
pub(crate) fn strip_calibre_annotations(mut comments: &str) -> &str {
    for marker in [
        r#"<div class="user_annotations">"#,
        r#"<hr class="annotations_divider" />"#,
    ] {
        if let Some(offset) = comments.find(marker) {
            comments = &comments[..offset];
        }
    }
    comments
}

pub(crate) fn primary_language(langs: &str) -> Option<&str> {
    crate::metadata::split_comma_tags(langs)
        .find(|s| crate::languages::canonical(s).is_some_and(|c| c != "und"))
}

fn generate_uuid4() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let c = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut h1 = RandomState::new().build_hasher();
    h1.write_u64(c);
    let a = h1.finish().to_be_bytes();
    let mut h2 = RandomState::new().build_hasher();
    h2.write_u64(c.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    let b = h2.finish().to_be_bytes();
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&a);
    bytes[8..].copy_from_slice(&b);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    )
}

type Fields = BTreeMap<String, String>;

fn read32(data: &[u8], at: usize) -> Result<u32, String> {
    crate::be_u32(data, at).ok_or_else(|| "Truncated Kindle header".into())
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
        if start < 32 || start > raw.len() {
            return Err("Unsupported Kindle MOBI header length".into());
        }
        let codec = match read32(&raw, 28)? {
            65001 => encoding_rs::UTF_8,
            0 | 1252 => encoding_rs::WINDOWS_1252,
            _ => return Err("Unsupported Kindle text encoding".into()),
        };
        let title = if start >= 92 {
            let title_pos = read32(&raw, 84)? as usize;
            let range = title_pos
                ..title_pos
                    .checked_add(read32(&raw, 88)? as usize)
                    .ok_or("Invalid Kindle title")?;
            if raw.get(range.clone()).is_none() {
                return Err("Invalid Kindle title range".into());
            }
            range
        } else {
            0..0
        };
        let mut entries = vec![];
        let mut exth_end = start;
        if start >= 132 && read32(&raw, 128)? & 0x40 != 0 {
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
    fn render(
        mut self,
        fields: &Fields,
        mobi_prefs: &crate::kindle_authors::MobiOutputSettings,
    ) -> Result<Vec<u8>, String> {
        if self.start < 132 {
            return Err("Unsupported Kindle MOBI header length".into());
        }
        let orig_has_113 = self.entries.iter().any(|(k, _)| *k == 113);
        let orig_501_only_ebok = {
            let mut found = false;
            let mut all_ebok = true;
            for (k, v) in &self.entries {
                if *k == 501 {
                    found = true;
                    if v.as_slice() != b"EBOK" {
                        all_ebok = false;
                    }
                }
            }
            found && all_ebok
        };
        let existing_tags: Vec<String> = self
            .strings(105)
            .iter()
            .flat_map(|s| s.split(';'))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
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
        if let Some(langs) = fields.get("languages") {
            let value = primary_language(langs).map_or(0, locale);
            put32(&mut self.raw, 92, value as usize)?;
        }
        let mut title = self.raw[self.title.clone()].to_vec();
        let mut wrote_asin = false;
        let mut explicitly_cleared_asin = false;
        let mut effective_tags: Option<Vec<String>> = None;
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
                "publisher" => {
                    let trimmed = value.trim();
                    (
                        101,
                        if trimmed.is_empty() {
                            vec![]
                        } else {
                            vec![trimmed.to_owned()]
                        },
                    )
                }
                "comments" => {
                    let cleaned = strip_calibre_annotations(value);
                    if cleaned.trim().is_empty() {
                        (103, vec![])
                    } else {
                        (103, vec![cleaned.to_owned()])
                    }
                }
                "isbn" => (
                    104,
                    crate::metadata::normalize_isbn_value(value)
                        .into_iter()
                        .collect(),
                ),
                "tags" => {
                    let parsed: Vec<String> = crate::metadata::split_comma_tags(value)
                        .map(str::to_owned)
                        .collect();
                    effective_tags = Some(parsed.clone());
                    let joined = parsed.join("; ");
                    (
                        105,
                        if joined.is_empty() {
                            vec![]
                        } else {
                            vec![joined]
                        },
                    )
                }
                "pubdate" => (
                    106,
                    if crate::metadata::is_undefined_pubdate(value) {
                        vec![]
                    } else {
                        vec![value.clone()]
                    },
                ),
                "languages" => (
                    524,
                    primary_language(value)
                        .and_then(crate::languages::bcp47)
                        .into_iter()
                        .collect(),
                ),
                "identifiers" => {
                    self.set(104, vec![]);
                    let pairs = crate::edit::split_identifier_pairs(value)?;
                    if pairs.is_empty() {
                        self.set(113, vec![]);
                        self.set(504, vec![]);
                        explicitly_cleared_asin = true;
                        continue;
                    }
                    let mut asin_val: Option<String> = None;
                    let mut asin_priority = 0u8;
                    let mut saw_asin_key = false;
                    for (kind, val) in pairs {
                        match kind.as_str() {
                            "isbn" => {
                                let values = crate::metadata::normalize_isbn_value(&val)
                                    .map(|isbn| self.encode(&isbn))
                                    .into_iter()
                                    .collect();
                                self.set(104, values);
                            }
                            "mobi-asin" | "asin" | "amazon" => {
                                saw_asin_key = true;
                                let trimmed = val.trim();
                                if !trimmed.is_empty() {
                                    let prio = match kind.as_str() {
                                        "mobi-asin" => 3,
                                        "asin" => 2,
                                        _ => 1,
                                    };
                                    if prio >= asin_priority {
                                        asin_priority = prio;
                                        asin_val = Some(trimmed.to_owned());
                                    }
                                }
                            }
                            other => {
                                return Err(format!("Kindle cannot store identifier type {other}"));
                            }
                        }
                    }
                    if saw_asin_key {
                        if let Some(asin) = asin_val {
                            wrote_asin = true;
                            let enc = self.encode(&asin);
                            self.set(113, vec![enc.clone()]);
                            self.set(504, vec![enc]);
                        } else {
                            explicitly_cleared_asin = true;
                            self.set(113, vec![]);
                            self.set(504, vec![]);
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
        let mut added_501 = false;
        if !fields.is_empty() {
            if let Some(pdoc) = mobi_prefs.personal_doc.as_deref().filter(|s| !s.is_empty()) {
                let tags = effective_tags.as_deref().unwrap_or(&existing_tags);
                if pdoc == "*" || tags.iter().any(|t| t == pdoc) {
                    added_501 = true;
                    self.set(501, vec![b"PDOC".to_vec()]);
                }
            }
            if !orig_has_113
                && orig_501_only_ebok
                && !added_501
                && !mobi_prefs.share_not_sync
                && !wrote_asin
                && !explicitly_cleared_asin
            {
                self.set(113, vec![self.encode(&generate_uuid4())]);
            }
        }
        if wrote_asin
            && (added_501 || !self.entries.iter().any(|(k, v)| *k == 501 && !v.is_empty()))
        {
            self.set(501, vec![b"EBOK".to_vec()]);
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
    let title = first(503)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            header
                .codec
                .decode(&header.raw[header.title.clone()])
                .0
                .into_owned()
        });
    let mut identifiers = BTreeMap::new();
    if let Some(val) = header
        .strings(104)
        .into_iter()
        .find_map(|s| crate::metadata::normalize_isbn_value(&s))
    {
        identifiers.insert("isbn".into(), val);
    }
    if let Some(s) = header
        .strings(113)
        .into_iter()
        .find(|s| !s.trim().is_empty())
        .or_else(|| {
            header
                .strings(504)
                .into_iter()
                .find(|s| !s.trim().is_empty())
        })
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
    let mut languages = Vec::new();
    for s in header.strings(524) {
        if let Some(code) = crate::languages::canonical(&s).filter(|&c| c != "und")
            && !languages.iter().any(|existing| existing == code)
        {
            languages.push(code.to_owned());
        }
    }
    if languages.is_empty() && header.start >= 96 {
        let code = read32(&header.raw, 92)?;
        if code != 0 {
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
    }
    let cover = if header.start >= 112 {
        (read32(&header.raw, 108)? as usize)
            .checked_add(header.index(201).unwrap_or_default())
            .map(|index| picture(db, index))
            .transpose()?
            .flatten()
    } else {
        None
    };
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
        publisher: header
            .strings(101)
            .into_iter()
            .map(|s| s.trim().to_owned())
            .find(|s| !s.is_empty() && s != "Unknown"),
        comments: header
            .strings(103)
            .into_iter()
            .map(|s| s.trim().to_owned())
            .find(|s| !s.is_empty()),
        pubdate: header
            .strings(106)
            .into_iter()
            .find(|s| !crate::metadata::is_undefined_pubdate(s)),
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
    if primary.title.trim().is_empty() {
        let raw_name = &db.directory[..32];
        let end = raw_name
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(raw_name.len());
        let slice = &raw_name[..end];
        let fallback = if header.codec == encoding_rs::UTF_8 {
            match std::str::from_utf8(slice) {
                Ok(s) => s.to_owned(),
                Err(_) => encoding_rs::WINDOWS_1252.decode(slice).0.into_owned(),
            }
        } else {
            header.codec.decode(slice).0.into_owned()
        };
        if !fallback.trim().is_empty() {
            primary.title = fallback;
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
    let ext = crate::format(path).unwrap_or_default();
    let mobi_prefs = crate::kindle_authors::mobi_output_settings(&ext);
    let mut db = Database::open(path)?;
    let primary = Header::parse(db.record(0, 16 << 20)?)?;
    if primary.start < 132 {
        return Err("Unsupported Kindle MOBI header length".into());
    }
    let image_base = read32(&primary.raw, 108)? as usize;
    let mut changes = BTreeMap::new();
    let secondary = primary.index(121).filter(|&i| i > 0);
    let mut headers = vec![(0, primary)];
    if let Some(index) = secondary {
        if db.record(index - 1, 16)?.as_slice() != b"BOUNDARY" {
            return Err("Invalid joint Kindle header boundary".into());
        }
        let kf8 = Header::parse(db.record(index, 16 << 20)?)?;
        if kf8.start < 132 {
            return Err("Unsupported Kindle MOBI header length".into());
        }
        headers.push((index, kf8));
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
            let format = image::guess_format(bytes)
                .map_err(|_| "Unrecognized Kindle cover image format".to_owned())?;
            let mut decoded: Option<image::DynamicImage> = None;
            let art = if matches!(
                format,
                image::ImageFormat::Jpeg | image::ImageFormat::Png | image::ImageFormat::Gif
            ) {
                image::ImageReader::new(Cursor::new(bytes))
                    .with_guessed_format()
                    .map_err(|e| format!("Could not decode cover image: {e}"))?
                    .into_dimensions()
                    .map_err(|e| format!("Could not decode cover image: {e}"))?;
                bytes.to_vec()
            } else {
                let img = crate::cover::decode_oriented(bytes)?;
                let jpg = crate::cover::encode_jpeg(&img, 90)?;
                decoded = Some(img);
                jpg
            };
            changes.insert(slot, art.clone());
            let mut update_thumb = |db: &mut Database,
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
                    let image = match &decoded {
                        Some(img) => img,
                        None => decoded.insert(crate::cover::decode_oriented(bytes)?),
                    };
                    let thumb_image = image.thumbnail(w.clamp(1, 1024), h.clamp(1, 1024));
                    changes.insert(thumb_slot, crate::cover::encode_jpeg(&thumb_image, 90)?);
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
                        let kf8_off = h.index(201).unwrap_or(0);
                        let kf8_slot = if let Some(existing) = h_base.checked_add(kf8_off)
                            && picture(&mut db, existing)?.is_some()
                        {
                            existing
                        } else {
                            db.add_image_slot()?
                        };
                        changes.insert(kf8_slot, art.clone());
                        if let Some(kf8_thumb) = h.index(202).and_then(|o| h_base.checked_add(o)) {
                            update_thumb(&mut db, &mut changes, kf8_thumb, kf8_slot)?;
                        }
                        let kf8_offset = kf8_slot - h_base;
                        h.set(201, vec![(kf8_offset as u32).to_be_bytes().to_vec()]);
                        h.set(203, vec![vec![0; 4]]);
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
        changes.insert(i, h.render(fields, &mobi_prefs)?);
    }
    db.save(path, changes)
}

#[cfg(test)]
mod tests {
    use super::{Fields, Header, edit, read, read32};
    use crate::kindle_authors::MobiOutputSettings;
    use std::io::Cursor;

    fn build_exth(entries: &[(u32, &[u8])]) -> Vec<u8> {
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
        exth
    }

    fn build_header_raw(
        entries: &[(u32, &[u8])],
        locale: u32,
        encoding: u32,
        first_image_index: u32,
        full_name: &[u8],
    ) -> Vec<u8> {
        let mobi_len: u32 = 132;
        let header_end = 16 + mobi_len as usize;
        let mut raw = vec![0u8; header_end];
        raw[16..20].copy_from_slice(b"MOBI");
        raw[20..24].copy_from_slice(&mobi_len.to_be_bytes());
        raw[28..32].copy_from_slice(&encoding.to_be_bytes());
        raw[92..96].copy_from_slice(&locale.to_be_bytes());
        raw[108..112].copy_from_slice(&first_image_index.to_be_bytes());
        if !entries.is_empty() {
            raw[128..132].copy_from_slice(&0x40u32.to_be_bytes());
            raw.extend_from_slice(&build_exth(entries));
        }
        if !full_name.is_empty() {
            let title_pos = raw.len() as u32;
            raw.extend_from_slice(full_name);
            raw[84..88].copy_from_slice(&title_pos.to_be_bytes());
            raw[88..92].copy_from_slice(&(full_name.len() as u32).to_be_bytes());
        }
        raw
    }

    fn build_header(entries: &[(u32, &[u8])], locale: u32) -> Header {
        Header::parse(build_header_raw(
            entries,
            locale,
            65001,
            0xffff_ffff,
            b"Book",
        ))
        .unwrap()
    }

    fn build_bookmobi_pdb(pdb_name: &[u8], records: &[&[u8]]) -> Vec<u8> {
        let count = records.len() as u16;
        let mut out = vec![0u8; 78 + records.len() * 8];
        let n = pdb_name.len().min(31);
        out[..n].copy_from_slice(&pdb_name[..n]);
        out[60..68].copy_from_slice(b"BOOKMOBI");
        out[76..78].copy_from_slice(&count.to_be_bytes());
        for (i, rec) in records.iter().enumerate() {
            let off = out.len() as u32;
            out[78 + i * 8..82 + i * 8].copy_from_slice(&off.to_be_bytes());
            out[82 + i * 8..86 + i * 8].copy_from_slice(&((i as u32) + 1).to_be_bytes());
            out.extend_from_slice(rec);
        }
        out
    }

    fn tiny_jpeg(r: u8, g: u8, b: u8, w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(w, h, image::Rgb([r, g, b]));
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
        out.into_inner()
    }

    #[test]
    fn header_parse_rejects_overflowing_mobi_header_length() {
        let mut raw = vec![0u8; 160];
        raw[16..20].copy_from_slice(b"MOBI");
        raw[20..24].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(Header::parse(raw).is_err());
    }

    #[test]
    fn render_identifiers_empty_json_clears_exth_asin_while_empty_isbn_preserves_it() {
        let seed = &[
            (104, b"9780140449136".as_slice()),
            (113, b"B00MOBI123".as_slice()),
            (504, b"B00MOBI123".as_slice()),
        ];

        let defaults = MobiOutputSettings::default();
        // "isbn:" clears EXTH 104 but preserves EXTH 113 and 504.
        let keep_asin = Header::parse(
            build_header(seed, 0)
                .render(
                    &Fields::from([("identifiers".into(), "isbn:".into())]),
                    &defaults,
                )
                .unwrap(),
        )
        .unwrap();
        assert!(keep_asin.strings(104).is_empty());
        assert_eq!(keep_asin.strings(113), vec!["B00MOBI123"]);
        assert_eq!(keep_asin.strings(504), vec!["B00MOBI123"]);

        // "{}" clears EXTH 104, 113, and 504.
        let cleared = Header::parse(
            build_header(seed, 0)
                .render(
                    &Fields::from([("identifiers".into(), "{}".into())]),
                    &defaults,
                )
                .unwrap(),
        )
        .unwrap();
        assert!(cleared.strings(104).is_empty());
        assert!(cleared.strings(113).is_empty());
        assert!(cleared.strings(504).is_empty());
    }

    #[test]
    fn render_honors_personal_doc_share_not_sync_user_annotations_and_und_language_clear() {
        let defaults = MobiOutputSettings::default();

        // 1. personal_doc default "[PDOC]" tag sets EXTH 501 = PDOC.
        let pdoc_tagged = Header::parse(
            build_header(&[(501, b"EBOK")], 12)
                .render(
                    &Fields::from([("tags".into(), "Fiction, [PDOC]".into())]),
                    &defaults,
                )
                .unwrap(),
        )
        .unwrap();
        assert_eq!(pdoc_tagged.strings(501), vec!["PDOC"]);
        assert!(pdoc_tagged.strings(113).is_empty());

        // 2. personal_doc = "*" sets EXTH 501 = PDOC regardless of tags; explicit ASIN overrides to EBOK.
        let wildcard_prefs = MobiOutputSettings {
            personal_doc: Some("*".into()),
            ..Default::default()
        };
        let pdoc_star = Header::parse(
            build_header(&[(501, b"EBOK")], 9)
                .render(
                    &Fields::from([("title".into(), "Doc".into())]),
                    &wildcard_prefs,
                )
                .unwrap(),
        )
        .unwrap();
        assert_eq!(pdoc_star.strings(501), vec!["PDOC"]);

        let asin_overrides = Header::parse(
            build_header(&[(501, b"EBOK")], 9)
                .render(
                    &Fields::from([
                        ("tags".into(), "[PDOC]".into()),
                        ("identifiers".into(), "mobi-asin:B00ASIN999".into()),
                    ]),
                    &wildcard_prefs,
                )
                .unwrap(),
        )
        .unwrap();
        assert_eq!(asin_overrides.strings(501), vec!["EBOK"]);
        assert_eq!(asin_overrides.strings(113), vec!["B00ASIN999"]);

        // 3. share_not_sync = false generates a UUIDv4 sync record (EXTH 113) when EBOK lacks 113;
        //    share_not_sync = true omits EXTH 113.
        let synced = Header::parse(
            build_header(&[(501, b"EBOK")], 9)
                .render(&Fields::from([("title".into(), "Sync".into())]), &defaults)
                .unwrap(),
        )
        .unwrap();
        let sync_id = synced.strings(113);
        assert_eq!(sync_id.len(), 1);
        assert_eq!(sync_id[0].len(), 36, "expected UUIDv4: {}", sync_id[0]);

        let no_sync_prefs = MobiOutputSettings {
            share_not_sync: true,
            ..Default::default()
        };
        let unsynced = Header::parse(
            build_header(&[(501, b"EBOK")], 9)
                .render(
                    &Fields::from([("title".into(), "NoSync".into())]),
                    &no_sync_prefs,
                )
                .unwrap(),
        )
        .unwrap();
        assert!(unsynced.strings(113).is_empty());

        // 4. Clearing languages via "", "und", or unrecognized tokens zeros offset 92 & omits EXTH 524;
        //    mixed lists skip unrecognized entries; recognized languages without a MOBI locale reset offset 92 to 0.
        for clear_val in ["", "und", "xyz", "xx-garbage"] {
            let cleared_lang = Header::parse(
                build_header(&[(524, b"fr")], 12)
                    .render(
                        &Fields::from([("languages".into(), clear_val.into())]),
                        &defaults,
                    )
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(read32(&cleared_lang.raw, 92).unwrap(), 0);
            assert!(cleared_lang.strings(524).is_empty());
        }
        let mixed_lang = Header::parse(
            build_header(&[(524, b"de")], 7)
                .render(
                    &Fields::from([("languages".into(), "xx-garbage, fr".into())]),
                    &defaults,
                )
                .unwrap(),
        )
        .unwrap();
        assert_eq!(read32(&mixed_lang.raw, 92).unwrap(), 12);
        assert_eq!(mixed_lang.strings(524), vec!["fr"]);

        let unmapped_mobi_lang = Header::parse(
            build_header(&[(524, b"fr")], 12)
                .render(
                    &Fields::from([("languages".into(), "haw".into())]),
                    &defaults,
                )
                .unwrap(),
        )
        .unwrap();
        assert_eq!(read32(&unmapped_mobi_lang.raw, 92).unwrap(), 0);
        assert_eq!(unmapped_mobi_lang.strings(524), vec!["haw"]);

        // 5. Comments with only user_annotations / annotations_divider clear EXTH 103;
        //    comments preceding markers keep only the pre-marker content.
        let ann_only = Header::parse(
            build_header(&[(103, b"Old")], 9)
                .render(
                    &Fields::from([(
                        "comments".into(),
                        r#"  <hr class="annotations_divider" /><div class="user_annotations">Note</div>"#.into(),
                    )]),
                    &defaults,
                )
                .unwrap(),
        )
        .unwrap();
        assert!(ann_only.strings(103).is_empty());

        let with_summary = Header::parse(
            build_header(&[(103, b"Old")], 9)
                .render(
                    &Fields::from([(
                        "comments".into(),
                        r#"Real summary<div class="user_annotations">Note</div>"#.into(),
                    )]),
                    &defaults,
                )
                .unwrap(),
        )
        .unwrap();
        assert_eq!(with_summary.strings(103), vec!["Real summary"]);
    }

    #[test]
    fn render_normalizes_isbn_and_joins_tags_into_single_exth_105_record() {
        let defaults = MobiOutputSettings::default();

        // 1. "identifiers" isbn strips case-insensitive urn:isbn: and hyphens before writing EXTH 104.
        let via_ids = Header::parse(
            build_header(&[], 9)
                .render(
                    &Fields::from([(
                        "identifiers".into(),
                        "isbn:URN:ISBN:978-0-14-044913-6".into(),
                    )]),
                    &defaults,
                )
                .unwrap(),
        )
        .unwrap();
        assert_eq!(via_ids.strings(104), vec!["9780140449136"]);

        // 2. Direct "isbn" field also strips urn:isbn: and hyphens; invalid ISBNs are treated as null.
        let via_isbn = Header::parse(
            build_header(&[], 9)
                .render(
                    &Fields::from([("isbn".into(), "urn:isbn: 0-306-40615-2".into())]),
                    &defaults,
                )
                .unwrap(),
        )
        .unwrap();
        assert_eq!(via_isbn.strings(104), vec!["0306406152"]);

        for invalid in ["1234", "urn:isbn:978-0-14-044913-0"] {
            let via_invalid_isbn = Header::parse(
                build_header(&[(104, b"9780261102217")], 9)
                    .render(&Fields::from([("isbn".into(), invalid.into())]), &defaults)
                    .unwrap(),
            )
            .unwrap();
            assert!(via_invalid_isbn.strings(104).is_empty());

            let via_invalid_id = Header::parse(
                build_header(&[(104, b"9780261102217")], 9)
                    .render(
                        &Fields::from([("identifiers".into(), format!("isbn:{invalid}"))]),
                        &defaults,
                    )
                    .unwrap(),
            )
            .unwrap();
            assert!(via_invalid_id.strings(104).is_empty());
        }

        // 3. Tags join with "; " into a single EXTH 105 record.
        let tagged = Header::parse(
            build_header(&[], 9)
                .render(
                    &Fields::from([("tags".into(), "Sci-Fi, Space Opera, Classics".into())]),
                    &defaults,
                )
                .unwrap(),
        )
        .unwrap();
        assert_eq!(tagged.strings(105), vec!["Sci-Fi; Space Opera; Classics"]);

        let untagged = Header::parse(
            tagged
                .render(&Fields::from([("tags".into(), String::new())]), &defaults)
                .unwrap(),
        )
        .unwrap();
        assert!(untagged.strings(105).is_empty());
    }

    #[test]
    fn reads_pre_mobi6_short_headers_zero_encoding_title_fallbacks_and_exth_121_zero() {
        let dir = tempfile::tempdir().unwrap();

        // 1. MOBI 4 short header (header_length = 108 -> start = 124 < 132), text_encoding = 0 (CP1252).
        let mobi4_len: u32 = 108;
        let mut mobi4_rec0 = vec![0u8; 16 + mobi4_len as usize];
        mobi4_rec0[16..20].copy_from_slice(b"MOBI");
        mobi4_rec0[20..24].copy_from_slice(&mobi4_len.to_be_bytes());
        mobi4_rec0[28..32].copy_from_slice(&0u32.to_be_bytes());
        mobi4_rec0[92..96].copy_from_slice(&12u32.to_be_bytes()); // French
        let title_pos = mobi4_rec0.len() as u32;
        let cp1252_title = b"Caf\xe9 MOBI4";
        mobi4_rec0.extend_from_slice(cp1252_title);
        mobi4_rec0[84..88].copy_from_slice(&title_pos.to_be_bytes());
        mobi4_rec0[88..92].copy_from_slice(&(cp1252_title.len() as u32).to_be_bytes());
        let mobi4_path = dir.path().join("mobi4.mobi");
        std::fs::write(
            &mobi4_path,
            build_bookmobi_pdb(b"Fallback", &[&mobi4_rec0, b"body"]),
        )
        .unwrap();
        let m4 = read(&mobi4_path).unwrap();
        assert_eq!(m4.title, "Café MOBI4");
        assert_eq!(m4.languages, vec!["fra"]);
        assert!(m4.cover.is_none());
        assert!(
            edit(
                &mobi4_path,
                &Fields::from([("title".into(), "New".into())]),
                None,
                false,
            )
            .is_err()
        );

        // 2. Minimal 32-byte MOBI header (start = 32) falls back to CP1252 PDB directory name.
        let mut mini_rec0 = vec![0u8; 32];
        mini_rec0[16..20].copy_from_slice(b"MOBI");
        mini_rec0[20..24].copy_from_slice(&16u32.to_be_bytes());
        mini_rec0[28..32].copy_from_slice(&0u32.to_be_bytes());
        let mini_path = dir.path().join("mini.mobi");
        std::fs::write(
            &mini_path,
            build_bookmobi_pdb(b"Short_Caf\xe9", &[&mini_rec0, b"body"]),
        )
        .unwrap();
        assert_eq!(read(&mini_path).unwrap().title, "Short_Café");

        // 3. Empty EXTH 503 falls back to full_name; empty full_name falls back to PDB directory[..32];
        //    multi-record EXTH 105 continues to read back all tags.
        let empty503_rec0 = build_header_raw(
            &[(503, b"   "), (105, b"Alpha"), (105, b"Beta; Gamma")],
            9,
            65001,
            0xffff_ffff,
            b"Full Name Title",
        );
        let empty503_path = dir.path().join("empty503.mobi");
        std::fs::write(
            &empty503_path,
            build_bookmobi_pdb(b"PDB_Fallback", &[&empty503_rec0, b"body"]),
        )
        .unwrap();
        let m503 = read(&empty503_path).unwrap();
        assert_eq!(m503.title, "Full Name Title");
        assert_eq!(m503.tags, vec!["Alpha", "Beta", "Gamma"]);

        let empty_both_rec0 = build_header_raw(&[(503, b"")], 9, 1252, 0xffff_ffff, b"");
        let empty_both_path = dir.path().join("empty_both.mobi");
        std::fs::write(
            &empty_both_path,
            build_bookmobi_pdb(b"Legacy_PDB_Title", &[&empty_both_rec0, b"body"]),
        )
        .unwrap();
        assert_eq!(read(&empty_both_path).unwrap().title, "Legacy_PDB_Title");

        // 4. Standalone MOBI with text_encoding == 0 and EXTH 121 == 0 reads and edits cleanly.
        let exth121_zero_rec0 = build_header_raw(
            &[(121, &0u32.to_be_bytes()), (503, b"Standalone")],
            9,
            0,
            0xffff_ffff,
            b"Standalone",
        );
        let exth121_path = dir.path().join("exth121_zero.mobi");
        std::fs::write(
            &exth121_path,
            build_bookmobi_pdb(b"Standalone", &[&exth121_zero_rec0, b"body"]),
        )
        .unwrap();
        assert_eq!(read(&exth121_path).unwrap().title, "Standalone");
        edit(
            &exth121_path,
            &Fields::from([("title".into(), "Updated Standalone".into())]),
            None,
            false,
        )
        .unwrap();
        assert_eq!(read(&exth121_path).unwrap().title, "Updated Standalone");
    }

    #[test]
    fn dual_mobi_kf8_cover_edit_updates_implicit_kf8_cover_and_appends_when_non_image() {
        let dir = tempfile::tempdir().unwrap();
        let old_kf7_cov = tiny_jpeg(200, 20, 20, 8, 12);
        let old_kf8_cov = tiny_jpeg(20, 200, 20, 8, 12);
        let body_img = tiny_jpeg(20, 20, 200, 4, 4);
        let new_cov = tiny_jpeg(220, 220, 20, 10, 14);

        // Dual MOBI6+KF8 where KF7 has first_image_index=2, EXTH 201=0, and KF8 (at rec 5)
        // has first_image_index=6 with NO EXTH 201 (implicit cover at rec 6).
        let kf7_rec0 = build_header_raw(
            &[
                (121, &5u32.to_be_bytes()),
                (201, &0u32.to_be_bytes()),
                (503, b"Dual"),
            ],
            9,
            1252,
            2,
            b"Dual",
        );
        let kf8_rec5 = build_header_raw(&[(503, b"Dual")], 9, 65001, 6, b"Dual");
        let eof = [0xe9, 0x8e, 0x0d, 0x0a];

        let dual_path = dir.path().join("dual_implicit_kf8.mobi");
        std::fs::write(
            &dual_path,
            build_bookmobi_pdb(
                b"Dual",
                &[
                    &kf7_rec0,
                    b"kf7 body",
                    &old_kf7_cov,
                    b"kf7 extra",
                    b"BOUNDARY",
                    &kf8_rec5,
                    &old_kf8_cov,
                    &body_img,
                    &eof,
                ],
            ),
        )
        .unwrap();

        edit(&dual_path, &Fields::new(), Some(Some(&new_cov)), false).unwrap();

        let mut db = super::Database::open(&dual_path).unwrap();
        assert_eq!(db.record(2, 1 << 20).unwrap(), new_cov, "KF7 cover updated");
        assert_eq!(
            db.record(6, 1 << 20).unwrap(),
            new_cov,
            "KF8 implicit cover must not remain stale"
        );
        assert_eq!(
            db.record(7, 1 << 20).unwrap(),
            body_img,
            "KF8 body image preserved"
        );
        let kf8_after = Header::parse(db.record(5, 1 << 20).unwrap()).unwrap();
        assert_eq!(read32(&kf8_after.raw, 108).unwrap(), 6);
        assert_eq!(kf8_after.index(201), Some(0));

        // When KF8's first_image_index points at a non-image and lacks EXTH 201, append a slot
        // and set KF8 EXTH 201 without lowering KF8's first_image_index.
        let dual_nonimg_path = dir.path().join("dual_nonimg_kf8.mobi");
        std::fs::write(
            &dual_nonimg_path,
            build_bookmobi_pdb(
                b"Dual",
                &[
                    &kf7_rec0,
                    b"kf7 body",
                    &old_kf7_cov,
                    b"kf7 extra",
                    b"BOUNDARY",
                    &kf8_rec5,
                    b"not-an-image-resource",
                    &eof,
                ],
            ),
        )
        .unwrap();

        edit(
            &dual_nonimg_path,
            &Fields::new(),
            Some(Some(&new_cov)),
            false,
        )
        .unwrap();
        let mut db2 = super::Database::open(&dual_nonimg_path).unwrap();
        assert_eq!(db2.record(2, 1 << 20).unwrap(), new_cov);
        assert_eq!(
            db2.record(6, 1 << 20).unwrap(),
            b"not-an-image-resource",
            "existing non-image KF8 resource untouched"
        );
        let kf8_after2 = Header::parse(db2.record(5, 1 << 20).unwrap()).unwrap();
        assert_eq!(read32(&kf8_after2.raw, 108).unwrap(), 6);
        let off = kf8_after2.index(201).expect("KF8 EXTH 201 must be set");
        assert_eq!(db2.record(6 + off, 1 << 20).unwrap(), new_cov);
    }

    #[test]
    fn mobi_skips_und_for_header_locale_and_prioritizes_mobi_asin_over_amazon() {
        let defaults = MobiOutputSettings::default();
        let rendered = build_header(&[(501, b"EBOK")], 9)
            .render(
                &Fields::from([
                    ("languages".into(), "und, fr".into()),
                    ("identifiers".into(), "mobi-asin:B002,amazon:B001".into()),
                ]),
                &defaults,
            )
            .unwrap();
        let parsed = Header::parse(rendered).unwrap();
        assert_eq!(
            read32(&parsed.raw, 92).unwrap(),
            super::locale("fr"),
            "MOBI header offset 92 must match EXTH 524 primary language"
        );
        assert_eq!(parsed.strings(524), vec!["fr"]);
        assert_eq!(parsed.strings(113), vec!["B002"]);
        assert_eq!(parsed.strings(504), vec!["B002"]);

        // `asin` also beats `amazon`, and `mobi-asin` beats `asin`.
        let rendered2 = build_header(&[(501, b"EBOK")], 9)
            .render(
                &Fields::from([(
                    "identifiers".into(),
                    "asin:B003,amazon:B001,mobi-asin:B004".into(),
                )]),
                &defaults,
            )
            .unwrap();
        let parsed2 = Header::parse(rendered2).unwrap();
        assert_eq!(parsed2.strings(113), vec!["B004"]);
        assert_eq!(parsed2.strings(504), vec!["B004"]);
    }

    #[test]
    fn mobi_blank_exth_113_does_not_shadow_exth_504() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("blank_113.mobi");
        let rec0 = build_header(&[(113, b"   "), (504, b"B00FALLBACK")], 0).raw;
        let eof = [0xe9, 0x8e, 0x0d, 0x0a];
        std::fs::write(
            &path,
            build_bookmobi_pdb(b"Shadow", &[&rec0, b"body", &eof]),
        )
        .unwrap();

        let meta = read(&path).unwrap();
        assert_eq!(
            meta.identifiers.get("mobi-asin").map(String::as_str),
            Some("B00FALLBACK")
        );
    }

    #[test]
    fn mobi_read_ignores_invalid_exth_104_and_picks_subsequent_valid_isbn() {
        let dir = tempfile::tempdir().unwrap();
        let eof = [0xe9, 0x8e, 0x0d, 0x0a];

        for (name, entries) in [
            ("short", &[(104u32, b"1234".as_slice())][..]),
            ("bad_checksum", &[(104u32, b"9780140449130".as_slice())][..]),
        ] {
            let path = dir.path().join(format!("invalid_isbn_{name}.mobi"));
            let rec0 = build_header(entries, 9).raw;
            std::fs::write(&path, build_bookmobi_pdb(b"Book", &[&rec0, b"body", &eof])).unwrap();
            let meta = read(&path).unwrap();
            assert!(
                !meta.identifiers.contains_key("isbn"),
                "invalid EXTH 104 ({name}) must be omitted on read: {:?}",
                meta.identifiers
            );
        }

        let path = dir.path().join("invalid_then_valid_isbn.mobi");
        let rec0 = build_header(
            &[
                (104, b"1234"),
                (104, b"9780140449130"),
                (104, b"urn:isbn:978-0-14-044913-6"),
            ],
            9,
        )
        .raw;
        std::fs::write(&path, build_bookmobi_pdb(b"Book", &[&rec0, b"body", &eof])).unwrap();
        let meta = read(&path).unwrap();
        assert_eq!(
            meta.identifiers.get("isbn").map(String::as_str),
            Some("9780140449136")
        );
    }

    #[test]
    fn mobi_read_ignores_unrecognized_exth_524_and_falls_back_to_header_locale() {
        let dir = tempfile::tempdir().unwrap();
        let eof = [0xe9, 0x8e, 0x0d, 0x0a];

        // Unrecognized EXTH 524 with offset 92 = 12 (French) falls back to ["fra"].
        let path_fallback = dir.path().join("garbage_524_locale12.mobi");
        let rec0 = build_header(&[(524, b"xx-garbage")], 12).raw;
        std::fs::write(
            &path_fallback,
            build_bookmobi_pdb(b"Book", &[&rec0, b"body", &eof]),
        )
        .unwrap();
        assert_eq!(read(&path_fallback).unwrap().languages, vec!["fra"]);

        // Unrecognized EXTH 524 with offset 92 = 0 returns [].
        let path_empty = dir.path().join("garbage_524_locale0.mobi");
        let rec0 = build_header(&[(524, b"xx-garbage")], 0).raw;
        std::fs::write(
            &path_empty,
            build_bookmobi_pdb(b"Book", &[&rec0, b"body", &eof]),
        )
        .unwrap();
        assert!(read(&path_empty).unwrap().languages.is_empty());

        // Valid EXTH 524 entries are canonicalized, deduplicated, and ignore garbage/und entries.
        let path_dedup = dir.path().join("dedup_524.mobi");
        let rec0 = build_header(
            &[
                (524, b"xx-garbage"),
                (524, b"und"),
                (524, b"fr"),
                (524, b"fra"),
                (524, b"en-US"),
            ],
            7,
        )
        .raw;
        std::fs::write(
            &path_dedup,
            build_bookmobi_pdb(b"Book", &[&rec0, b"body", &eof]),
        )
        .unwrap();
        assert_eq!(read(&path_dedup).unwrap().languages, vec!["fra", "eng"]);
    }

    #[test]
    fn mobi_filters_undefined_pubdate_sentinel_on_read_and_write() {
        let dir = tempfile::tempdir().unwrap();
        let eof = [0xe9, 0x8e, 0x0d, 0x0a];

        // 1. Standalone sentinel EXTH 106 values return None on read.
        for (name, raw) in [
            ("rfc3339", b"0101-01-01T00:00:00+00:00".as_slice()),
            ("ymd", b"0101-01-01".as_slice()),
        ] {
            let path = dir.path().join(format!("undef_106_{name}.mobi"));
            let rec0 = build_header(&[(106, raw)], 9).raw;
            std::fs::write(&path, build_bookmobi_pdb(b"Book", &[&rec0, b"body", &eof])).unwrap();
            assert_eq!(
                read(&path).unwrap().pubdate,
                None,
                "sentinel EXTH 106 ({name}) must be omitted on read"
            );
        }

        // 2. Sentinel EXTH 106 followed by a valid EXTH 106 picks the valid date.
        let path_fallback = dir.path().join("undef_then_valid_106.mobi");
        let rec0 = build_header(
            &[(106, b"0101-01-01T00:00:00+00:00"), (106, b"2022-09-01")],
            9,
        )
        .raw;
        std::fs::write(
            &path_fallback,
            build_bookmobi_pdb(b"Book", &[&rec0, b"body", &eof]),
        )
        .unwrap();
        assert_eq!(
            read(&path_fallback).unwrap().pubdate.as_deref(),
            Some("2022-09-01")
        );

        // 3. Writing an undefined pubdate sentinel clears EXTH 106.
        let defaults = MobiOutputSettings::default();
        for sentinel in ["0101-01-01T00:00:00+00:00", "0101-01-01"] {
            let rendered = build_header(&[(106, b"2022-09-01")], 9)
                .render(
                    &Fields::from([("pubdate".into(), sentinel.into())]),
                    &defaults,
                )
                .unwrap();
            let parsed = Header::parse(rendered).unwrap();
            assert!(
                parsed.strings(106).is_empty(),
                "sentinel {sentinel} must clear EXTH 106: {:?}",
                parsed.strings(106)
            );
        }
    }

    #[test]
    fn mobi_filters_blank_and_unknown_publisher_and_blank_comments() {
        let dir = tempfile::tempdir().unwrap();
        let eof = [0xe9, 0x8e, 0x0d, 0x0a];

        // 1. Standalone "Unknown" / whitespace EXTH 101 and whitespace EXTH 103 read as None.
        let path_unknown = dir.path().join("unknown_pub_blank_cmt.mobi");
        let rec0 = build_header(&[(101, b"  Unknown  "), (103, b"   \t\n  ")], 9).raw;
        std::fs::write(
            &path_unknown,
            build_bookmobi_pdb(b"Book", &[&rec0, b"body", &eof]),
        )
        .unwrap();
        let meta = read(&path_unknown).unwrap();
        assert_eq!(meta.publisher, None);
        assert_eq!(meta.comments, None);

        // 2. Dual MOBI6+KF8 falls back to KF8 publisher/comments when MOBI6 has "Unknown"/blank.
        let path_dual = dir.path().join("dual_unknown_pub.mobi");
        let mobi6 = build_header(
            &[(101, b"Unknown"), (103, b"   "), (121, &3u32.to_be_bytes())],
            9,
        )
        .raw;
        let kf8 = build_header(&[(101, b"  Orbit  "), (103, b"  Real blurb.  ")], 9).raw;
        std::fs::write(
            &path_dual,
            build_bookmobi_pdb(b"Book", &[&mobi6, b"body", b"BOUNDARY", &kf8, &eof]),
        )
        .unwrap();
        let dual = read(&path_dual).unwrap();
        assert_eq!(dual.publisher.as_deref(), Some("Orbit"));
        assert_eq!(dual.comments.as_deref(), Some("Real blurb."));

        // 3. Writing whitespace-only publisher clears EXTH 101 instead of storing a blank record.
        let defaults = MobiOutputSettings::default();
        let rendered = build_header(&[(101, b"Orbit")], 9)
            .render(
                &Fields::from([("publisher".into(), "   ".into())]),
                &defaults,
            )
            .unwrap();
        let parsed = Header::parse(rendered).unwrap();
        assert!(parsed.strings(101).is_empty());
    }
}
