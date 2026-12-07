//! Read and edit public metadata entities in a Kindle CONT (KFX) file without expanding the book.
use crate::{
    BookMetadata,
    kfx_ion::{ION_BVM, IonValue, decode_stream, encode_stream},
};
use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveDateTime, TimeZone, Utc};
use regex::Regex;
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fs::{self, File},
    io::{Cursor, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::LazyLock,
};

pub const FIELDS: &[&str] = &[
    "title",
    "authors",
    "comments",
    "publisher",
    "pubdate",
    "languages",
    "identifiers",
];

const DRMION: [u8; 8] = *b"\xeaDRMION\xee";
const SYM_NULL_EID: u32 = 348;
const ENTY_PREAMBLE: [u8; 21] =
    *b"ENTY\x01\x00\x15\x00\x00\x00\xe0\x01\x00\xea\xd6\x03\x9a\x20\x03\x9b\x20";
const METADATA_LIMIT: u64 = 16 * 1024 * 1024;
const IMAGE_LIMIT: u64 = 64 * 1024 * 1024;
static AUTHOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([^,]+?)\s*,\s+([^,]+)$").unwrap());
static WIRELESS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([^-]+)-asin_[a-zA-Z\d]{10,}-type_\w{4}-v_\d+").unwrap());
static KFXGEN_SHA1: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(key\s*:\s*"kfxgen_payload_sha1"\s*,\s*value\s*:\s*")([0-9a-fA-F]{40})(")"#)
        .unwrap()
});
#[derive(Default)]
struct Record {
    values: BTreeMap<String, Vec<String>>,
    image: Option<Vec<u8>>,
}
impl Record {
    fn first(&self, key: &str) -> Option<&str> {
        self.values
            .get(key)?
            .first()
            .map(String::as_str)
            .filter(|s| !s.is_empty())
    }
}

fn config() -> Option<PathBuf> {
    if let Some(path) = env::var_os("BINDERY_CONFIG_DIRECTORY")
        .filter(|v| !v.is_empty())
        .or_else(|| env::var_os("CALIBRE_CONFIG_DIRECTORY").filter(|v| !v.is_empty()))
    {
        return Some(PathBuf::from(path));
    }
    let base = if cfg!(windows) {
        env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|p| PathBuf::from(p).join("Library/Preferences"))
    } else {
        env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .map(|p| PathBuf::from(p).join(".config"))
            })
    }?;
    let bindery = base.join("bindery");
    if bindery.is_dir() {
        return Some(bindery);
    }
    let calibre = base.join("calibre");
    if calibre.is_dir() {
        return Some(calibre);
    }
    Some(bindery)
}
fn copy_authors() -> bool {
    let Some(dir) = config() else {
        return false;
    };
    if let Ok(data) = fs::read(dir.join("tweaks.json"))
        && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&data)
    {
        return v["author_sort_copy_method"] == "copy";
    }
    if let Ok(text) = fs::read_to_string(dir.join("tweaks.py")) {
        for line in text.lines() {
            let trimmed = line.split('#').next().unwrap_or_default().trim();
            if let Some((k, v)) = trimmed.split_once('=')
                && k.trim() == "author_sort_copy_method"
            {
                let val = v.trim().trim_matches(|c| c == '\'' || c == '"');
                return val == "copy";
            }
        }
    }
    false
}
fn clean(s: &str) -> String {
    s.chars()
        .filter(|&c| {
            matches!(c, '\t' | '\n' | '\r') || c >= ' ' && c != '\u{fffe}' && c != '\u{ffff}'
        })
        .collect()
}

const YJ_MAX_SYMBOL_ID: usize = 851;
const ION_SYSTEM_MAX_SYMBOL_ID: usize = 9;

fn resolve_local_symbol(
    doc_symbols: &[String],
    local_sym_base: usize,
    sym_id: u32,
) -> Option<&str> {
    let idx = (sym_id as usize).checked_sub(local_sym_base.checked_add(1)?)?;
    doc_symbols.get(idx).map(String::as_str)
}

fn read_entity_payload(
    file: &mut File,
    begin: u64,
    size: u64,
    limit: u64,
) -> Result<Option<Vec<u8>>, String> {
    if size < 10 {
        return Err("Invalid Kindle metadata entity".into());
    }
    let at = |e: std::io::Error| e.to_string();
    file.seek(SeekFrom::Start(begin)).map_err(at)?;
    let mut en = [0; 10];
    file.read_exact(&mut en).map_err(at)?;
    let skip = u32::from_le_bytes(en[6..10].try_into().unwrap()) as u64;
    if &en[..4] != b"ENTY" || !(10..=size).contains(&skip) {
        return Err("Invalid Kindle metadata entity".into());
    }
    let n = size - skip;
    if n > limit {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(begin + skip)).map_err(at)?;
    let mut data = vec![0; n as usize];
    file.read_exact(&mut data).map_err(at)?;
    Ok(Some(data))
}

fn is_valid_image(data: &[u8]) -> bool {
    image::ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .ok()
        .and_then(|r| r.into_dimensions().ok())
        .is_some()
}

fn record(path: &Path, want_image: bool) -> Result<Record, String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    let mut h = [0; 18];
    let at = |e: std::io::Error| e.to_string();
    file.read_exact(&mut h).map_err(at)?;
    if &h[..4] != b"CONT" {
        return Err("Expected readable Kindle CONT metadata".into());
    }
    let header = u32::from_le_bytes(h[6..10].try_into().unwrap()) as u64;
    if !(18..=len).contains(&header) {
        return Err("Invalid Kindle container header".into());
    }
    let info_off = u32::from_le_bytes(h[10..14].try_into().unwrap()) as u64;
    let info_len = u32::from_le_bytes(h[14..18].try_into().unwrap()) as u64;

    let mut index_table: Option<(u64, u64)> = None;
    let mut doc_symbols: Vec<String> = Vec::new();
    let mut local_sym_base: Option<usize> = None;
    if (4..=METADATA_LIMIT).contains(&info_len)
        && info_off.checked_add(info_len).is_some_and(|e| e <= len)
    {
        file.seek(SeekFrom::Start(info_off)).map_err(at)?;
        let mut info_bytes = vec![0u8; info_len as usize];
        file.read_exact(&mut info_bytes).map_err(at)?;
        if info_bytes.starts_with(&ION_BVM)
            && let Ok(values) = decode_stream(&info_bytes)
            && let Some(info) = values.first()
        {
            if let (Some(idx_off), Some(idx_len)) = (
                info.get_field(413).and_then(|v| v.as_u64()),
                info.get_field(414).and_then(|v| v.as_u64()),
            ) {
                index_table = Some((idx_off, idx_len));
            }
            if let (Some(sym_off), Some(sym_len)) = (
                info.get_field(415).and_then(|v| v.as_u64()),
                info.get_field(416).and_then(|v| v.as_u64()),
            ) && (4..=METADATA_LIMIT).contains(&sym_len)
                && sym_off.checked_add(sym_len).is_some_and(|e| e <= len)
            {
                file.seek(SeekFrom::Start(sym_off)).map_err(at)?;
                let mut sym_bytes = vec![0u8; sym_len as usize];
                file.read_exact(&mut sym_bytes).map_err(at)?;
                if sym_bytes.starts_with(&ION_BVM)
                    && let Ok(sym_vals) = decode_stream(&sym_bytes)
                {
                    let mut top_max_id: Option<usize> = None;
                    let mut imports_base: Option<usize> = None;
                    for sv in sym_vals {
                        if let Some(list) = sv.get_field(7).and_then(|f| f.as_list()) {
                            for item in list {
                                if let Some(s) = item.as_str() {
                                    doc_symbols.push(s.to_owned());
                                }
                            }
                        }
                        if let Some(mid) = sv
                            .get_field(8)
                            .and_then(|f| f.as_u64())
                            .and_then(|v| usize::try_from(v).ok())
                        {
                            top_max_id = Some(mid);
                        }
                        if let Some(imports) = sv.get_field(6).and_then(|f| f.as_list()) {
                            let mut sum = ION_SYSTEM_MAX_SYMBOL_ID;
                            let mut any_import = false;
                            for imp in imports {
                                if let Some(mid) = imp
                                    .get_field(8)
                                    .and_then(|f| f.as_u64())
                                    .and_then(|v| usize::try_from(v).ok())
                                {
                                    sum = sum.saturating_add(mid);
                                    any_import = true;
                                }
                            }
                            if any_import {
                                imports_base = Some(sum);
                            }
                        }
                    }
                    local_sym_base = top_max_id
                        .and_then(|mid| mid.checked_sub(doc_symbols.len()))
                        .or(imports_base);
                }
            }
        }
    }
    let local_sym_base = local_sym_base.unwrap_or(YJ_MAX_SYMBOL_ID);

    let mut entries: Vec<(u32, u32, u64, u64)> = Vec::new();
    if let Some((idx_off, idx_len)) = index_table {
        if idx_off.checked_add(idx_len).is_none_or(|e| e > len) {
            return Err("Invalid Kindle entity directory bounds".into());
        }
        let count = idx_len / 24;
        file.seek(SeekFrom::Start(idx_off)).map_err(at)?;
        for _ in 0..count {
            let mut directory = [0; 24];
            file.read_exact(&mut directory).map_err(at)?;
            let entity_id = u32::from_le_bytes(directory[0..4].try_into().unwrap());
            let kind = u32::from_le_bytes(directory[4..8].try_into().unwrap());
            let begin = header
                .checked_add(u64::from_le_bytes(directory[8..16].try_into().unwrap()))
                .ok_or("Invalid Kindle entity offset")?;
            let size = u64::from_le_bytes(directory[16..24].try_into().unwrap());
            if begin.checked_add(size).is_none_or(|n| n > len) {
                return Err("Invalid Kindle entity boundary".into());
            }
            entries.push((entity_id, kind, begin, size));
        }
    } else {
        let mut off = 18u64;
        loop {
            if off == header && !entries.is_empty() {
                break;
            }
            if off + 4 > header {
                return Err("Missing Kindle entity directory terminator".into());
            }
            file.seek(SeekFrom::Start(off)).map_err(at)?;
            let mut directory = [0; 24];
            file.read_exact(&mut directory[..4]).map_err(at)?;
            if directory[..4] == ION_BVM {
                break;
            }
            if off + 24 > header {
                return Err("Incomplete Kindle entity directory".into());
            }
            file.read_exact(&mut directory[4..]).map_err(at)?;
            off += 24;
            let entity_id = u32::from_le_bytes(directory[0..4].try_into().unwrap());
            let kind = u32::from_le_bytes(directory[4..8].try_into().unwrap());
            let begin = header
                .checked_add(u64::from_le_bytes(directory[8..16].try_into().unwrap()))
                .ok_or("Invalid Kindle entity offset")?;
            let size = u64::from_le_bytes(directory[16..24].try_into().unwrap());
            if begin.checked_add(size).is_none_or(|n| n > len) {
                return Err("Invalid Kindle entity boundary".into());
            }
            entries.push((entity_id, kind, begin, size));
        }
    }

    let mut result = Record::default();
    let mut fallback = BTreeMap::new();
    let mut metadata_bytes = 0u64;
    let mut cover_sym_id: Option<u32> = None;
    let mut ext_by_id: BTreeMap<u32, String> = BTreeMap::new();
    let mut ext_by_name: BTreeMap<String, String> = BTreeMap::new();
    let mut raw_media: Vec<(u32, u64, u64)> = Vec::new();
    let mut has_body_content = false;

    for (entity_id, kind, begin, size) in entries {
        if matches!(kind, 259 | 260) {
            has_body_content = true;
        }
        if kind == 417 {
            if want_image {
                raw_media.push((entity_id, begin, size));
            }
            continue;
        }
        if kind != 490 && kind != 258 && !(kind == 164 && want_image) {
            continue;
        }
        let Some(data) = read_entity_payload(&mut file, begin, size, METADATA_LIMIT)? else {
            return Err("Kindle bibliographic metadata is too large".into());
        };
        metadata_bytes = metadata_bytes
            .checked_add(data.len() as u64)
            .ok_or("Invalid Kindle metadata size")?;
        if metadata_bytes > METADATA_LIMIT {
            return Err("Kindle bibliographic metadata is too large".into());
        }
        if !data.starts_with(&ION_BVM) {
            if kind == 164 {
                continue;
            }
            return Err("Missing Ion metadata marker".into());
        }
        let fields = decode_stream(&data)?;
        for v in fields {
            if kind == 164 {
                let loc = v
                    .get_field(165)
                    .and_then(|f| {
                        f.as_str().map(str::to_owned).or_else(|| {
                            f.as_symbol()
                                .and_then(|s| u32::try_from(s).ok())
                                .and_then(|s| resolve_local_symbol(&doc_symbols, local_sym_base, s))
                                .map(str::to_owned)
                        })
                    })
                    .filter(|s| !s.is_empty());
                if let Some(loc) = loc {
                    ext_by_id.insert(entity_id, loc.clone());
                    if let Some(sym_name) =
                        resolve_local_symbol(&doc_symbols, local_sym_base, entity_id)
                    {
                        ext_by_name.insert(sym_name.to_owned(), loc.clone());
                    }
                    if let Some(res_name) = v.get_field(175).and_then(|f| {
                        f.as_str().map(str::to_owned).or_else(|| {
                            f.as_symbol()
                                .and_then(|s| u32::try_from(s).ok())
                                .and_then(|s| resolve_local_symbol(&doc_symbols, local_sym_base, s))
                                .map(str::to_owned)
                        })
                    }) {
                        ext_by_name.insert(res_name, loc);
                    }
                }
            } else if kind == 258 {
                fallback.clear();
                for (key, name) in [
                    (10, "languages"),
                    (153, "title"),
                    (154, "description"),
                    (222, "author"),
                    (232, "publisher"),
                ] {
                    if let Some(val) = v.get_field(key).and_then(|v| v.as_str()) {
                        fallback.insert(name.to_owned(), vec![clean(val)]);
                    }
                }
                if let Some(cov) = v.get_field(422) {
                    if let Some(s) = cov.as_str() {
                        fallback.insert("cover_image".to_owned(), vec![clean(s)]);
                    } else if let Some(sym) = cov.as_symbol().and_then(|s| u32::try_from(s).ok()) {
                        cover_sym_id = Some(sym);
                    }
                }
            } else {
                if let Some(cov) = v.get_field(422) {
                    if let Some(s) = cov.as_str() {
                        result
                            .values
                            .entry("cover_image".to_owned())
                            .or_default()
                            .push(clean(s));
                    } else if let Some(sym) = cov.as_symbol().and_then(|s| u32::try_from(s).ok()) {
                        cover_sym_id = Some(sym);
                    }
                }
                for group in v
                    .get_field(491)
                    .and_then(|v| v.as_list())
                    .unwrap_or_default()
                {
                    let (pairs, key_sym, val_sym) =
                        if let Some(list) = group.get_field(258).and_then(|v| v.as_list()) {
                            (list, 492, 307)
                        } else if let Some(list) = group.get_field(492).and_then(|v| v.as_list()) {
                            (list, 493, 494)
                        } else {
                            continue;
                        };
                    for pair in pairs {
                        if let Some(k) = pair.get_field(key_sym).and_then(|v| v.as_str())
                            && let Some(val_field) = pair.get_field(val_sym)
                        {
                            if let Some(val) = val_field.as_str() {
                                result
                                    .values
                                    .entry(k.to_owned())
                                    .or_default()
                                    .push(clean(val));
                            } else if k == "cover_image"
                                && let Some(sym) =
                                    val_field.as_symbol().and_then(|s| u32::try_from(s).ok())
                            {
                                cover_sym_id = Some(sym);
                            }
                        }
                    }
                }
            }
        }
    }
    for (k, v) in fallback {
        result.values.entry(k).or_insert(v);
    }

    if want_image && !raw_media.is_empty() {
        let cover_name = result.first("cover_image").map(str::to_owned);
        let has_explicit_cover = cover_name.is_some() || cover_sym_id.is_some();
        if has_explicit_cover {
            let target_location = cover_name
                .as_deref()
                .and_then(|n| ext_by_name.get(n))
                .or_else(|| {
                    cover_sym_id.and_then(|id| {
                        ext_by_id.get(&id).or_else(|| {
                            resolve_local_symbol(&doc_symbols, local_sym_base, id)
                                .and_then(|n| ext_by_name.get(n))
                        })
                    })
                })
                .map(String::as_str);
            for (ent_id, begin, size) in &raw_media {
                let sym_name = resolve_local_symbol(&doc_symbols, local_sym_base, *ent_id);
                let matched = match target_location {
                    Some(loc) => sym_name == Some(loc),
                    None => {
                        cover_name.as_deref().is_some_and(|n| sym_name == Some(n))
                            || cover_sym_id == Some(*ent_id)
                    }
                };
                if matched
                    && let Ok(Some(data)) =
                        read_entity_payload(&mut file, *begin, *size, IMAGE_LIMIT)
                    && is_valid_image(&data)
                {
                    result.image = Some(data);
                    break;
                }
            }
        } else if ext_by_id.is_empty() && ext_by_name.is_empty() && !has_body_content {
            for (_, begin, size) in &raw_media {
                if let Ok(Some(data)) = read_entity_payload(&mut file, *begin, *size, IMAGE_LIMIT)
                    && is_valid_image(&data)
                {
                    result.image = Some(data);
                    break;
                }
            }
        }
    }
    Ok(result)
}

fn language(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(canonical) = crate::languages::canonical(trimmed) {
        return Some(canonical.to_owned());
    }
    let primary = trimmed
        .split(['-', '_', '@'])
        .next()?
        .trim()
        .to_ascii_lowercase();
    isolang::Language::from_639_1(&primary)
        .or_else(|| isolang::Language::from_639_3(&primary))
        .or_else(|| isolang::Language::from_name_lowercase(&primary))
        .map(|v| v.to_639_3().into())
}
fn date(s: &str) -> Option<String> {
    let s = s.trim();
    let mut dt = if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        t.to_utc()
    } else {
        let time = ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M:%S"]
            .iter()
            .find_map(|fmt| NaiveDateTime::parse_from_str(s, fmt).ok())
            .or_else(|| {
                let d = ["%Y-%m-%d", "%B %d, %Y", "%b %d, %Y"]
                    .iter()
                    .find_map(|fmt| NaiveDate::parse_from_str(s, fmt).ok())
                    .or_else(|| NaiveDate::parse_from_str(&format!("{s}-15"), "%Y-%m-%d").ok())
                    .or_else(|| {
                        s.parse().ok().and_then(|year| {
                            NaiveDate::from_ymd_opt(year, Local::now().month(), 15)
                        })
                    })?;
                d.and_hms_opt(0, 0, 0)
            })?;
        Local
            .from_local_datetime(&time)
            .earliest()?
            .with_timezone(&Utc)
    };
    if dt.checked_add_days(chrono::Days::new(1))?.month() != dt.month() {
        dt = dt.with_day(dt.day() - 1)?;
    }
    if dt.day() == 1 {
        dt = dt.with_day(2)?;
    }
    Some(dt.to_rfc3339())
}

pub fn read(path: &Path) -> Result<BookMetadata, String> {
    let record_result = record(path, true);
    let mut m = match record_result {
        Ok(r) => {
            let mut m = BookMetadata {
                title: r.first("title").unwrap_or_default().into(),
                author_sort: None,
                publisher: r
                    .first("publisher")
                    .filter(|p| *p != "Unknown")
                    .map(str::to_owned),
                comments: r.first("description").map(str::to_owned),
                pubdate: r.first("issue_date").and_then(date),
                ..Default::default()
            };
            let copy = copy_authors();
            for author in r.values.get("author").into_iter().flatten() {
                let name = if !copy && let Some(c) = AUTHOR.captures(author.trim()) {
                    format!("{} {}", &c[2], &c[1])
                } else {
                    author.clone()
                };
                if !m.authors.contains(&name) {
                    m.authors.push(name);
                }
            }
            if let Some(asin) = r.first("ASIN").or_else(|| r.first("content_id")) {
                m.identifiers.insert("mobi-asin".into(), asin.into());
            }
            for lang_val in r
                .values
                .get("languages")
                .into_iter()
                .flatten()
                .chain(r.values.get("language").into_iter().flatten())
            {
                if let Some(code) = language(lang_val)
                    && !m.languages.contains(&code)
                {
                    m.languages.push(code);
                }
            }
            m.cover = r.image;
            m
        }
        Err(err) => {
            let bytes = fs::read(path).map_err(|_| err.clone())?;
            let book = ebook_rs::KfxBook::parse(&bytes).map_err(|_| err)?;
            let mut m = crate::metadata::from_ebook_rs(&book, "kfx");
            if m.authors.is_empty() {
                m.authors.push("Unknown".into());
            }
            return Ok(m);
        }
    };
    if m.title.is_empty()
        && let Ok(bytes) = fs::read(path)
        && let Ok(book) = ebook_rs::KfxBook::parse(&bytes)
    {
        let fallback = crate::metadata::from_ebook_rs(&book, "kfx");
        if !fallback.title.is_empty() {
            m.title = fallback.title;
        }
        if m.authors.is_empty() {
            m.authors = fallback.authors;
        }
        if m.publisher.is_none() {
            m.publisher = fallback.publisher;
        }
        if m.comments.is_none() {
            m.comments = fallback.comments;
        }
        if m.languages.is_empty() {
            m.languages = fallback.languages;
        }
        if m.cover.is_none() {
            m.cover = fallback.cover;
        }
    }
    if m.authors.is_empty() {
        m.authors.push("Unknown".into());
    }
    Ok(m)
}

/// Cover-cache identity intentionally prefers content_id while bibliographic ASIN prefers ASIN.
pub fn cover_key(path: &Path) -> Option<(String, String)> {
    let r = record(path, false).ok()?;
    Some((
        r.first("content_id").or_else(|| r.first("ASIN"))?.into(),
        r.first("cde_content_type")?.into(),
    ))
}

pub fn on_reader(path: &Path, root: &Path) -> BookMetadata {
    let result = (|| {
        let mut magic = [0; 8];
        File::open(path).ok()?.read_exact(&mut magic).ok()?;
        if magic == DRMION {
            let sidecar = path
                .with_extension("sdr")
                .join("assets/metadata.kfx")
                .canonicalize()
                .ok()?;
            if !sidecar.starts_with(root) {
                return None;
            }
            read(&sidecar).ok()
        } else {
            read(path).ok()
        }
    })();
    apply_filename(path, result)
}

/// The general library reader only opens the selected file. Companion assets
/// belong to the mounted Kindle driver's layout.
pub fn library_metadata(path: &Path) -> Result<BookMetadata, String> {
    let mut magic = [0; 8];
    File::open(path)
        .and_then(|mut f| f.read_exact(&mut magic))
        .map_err(|e| e.to_string())?;
    if magic == DRMION {
        Ok(apply_filename(path, None))
    } else {
        read(path)
    }
}

fn apply_filename(path: &Path, result: Option<BookMetadata>) -> BookMetadata {
    let filename = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Unknown");
    let mut m = result.unwrap_or_else(|| {
        let (title, authors) = filename.rsplit_once(" - ").map_or_else(
            || (filename.replace('_', " "), vec!["Unknown".to_owned()]),
            |(title, a)| (title.replace('_', " "), crate::split_authors(a)),
        );
        BookMetadata {
            title,
            authors,
            ..Default::default()
        }
    });
    if (m.title == "Unknown" || m.title.contains("-asin") && m.title.contains("-type"))
        && let Some(c) = WIRELESS.captures(filename)
    {
        m.title = c[1].into();
    }
    m
}

fn check_no_drm_header(bytes: &[u8]) -> Result<(), String> {
    if bytes.starts_with(&DRMION) {
        return Err("Cannot edit metadata in a DRM-protected KFX container".into());
    }
    Ok(())
}

fn ion_has_drm_scheme(val: &IonValue) -> bool {
    // KFX YJ_symbols symbol 411 is `bcDRMScheme` (0 = unencrypted).
    val.get_field(411)
        .and_then(|v| v.as_u64())
        .is_some_and(|scheme| scheme != 0)
}

fn check_container_no_drm(
    info_val: Option<&IonValue>,
    entities: &[EditableEntity],
) -> Result<(), String> {
    if info_val.is_some_and(ion_has_drm_scheme) {
        return Err("Cannot edit metadata in a DRM-protected KFX container".into());
    }
    for ent in entities {
        if ent.raw.starts_with(&DRMION) {
            return Err("Cannot edit metadata in a DRM-protected KFX container".into());
        }
        if let Ok((hdr, body)) = split_enty(&ent.raw) {
            if body.starts_with(&DRMION) {
                return Err("Cannot edit metadata in a DRM-protected KFX container".into());
            }
            if hdr.len() > 10
                && hdr[10..].starts_with(&ION_BVM)
                && let Ok(vals) = decode_stream(&hdr[10..])
                && vals.iter().any(ion_has_drm_scheme)
            {
                return Err("Cannot edit metadata in a DRM-protected KFX container".into());
            }
        }
    }
    Ok(())
}

/// Pure-Rust FIPS 180-4 SHA-1 returning lowercase 40-char hex, used to update
/// `kfxgen_payload_sha1` in KFX container trailers without extra crate deps.
fn sha1_hex(data: &[u8]) -> String {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = data.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (i, &word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(word);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC_u32),
                _ => (b ^ c ^ d, 0xCA62_C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    format!("{h0:08x}{h1:08x}{h2:08x}{h3:08x}{h4:08x}")
}

fn split_enty(raw: &[u8]) -> Result<(&[u8], &[u8]), String> {
    if raw.len() < 10 || &raw[..4] != b"ENTY" {
        return Err("Invalid Kindle metadata entity".into());
    }
    let skip = u32::from_le_bytes(raw[6..10].try_into().unwrap()) as usize;
    if !(10..=raw.len()).contains(&skip) {
        return Err("Invalid Kindle metadata entity".into());
    }
    Ok((&raw[..skip], &raw[skip..]))
}

fn wrap_enty(header: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(header.len() + body.len());
    out.extend_from_slice(header);
    out.extend_from_slice(body);
    out
}

fn as_struct_mut(val: &mut IonValue) -> Option<&mut Vec<(u64, IonValue)>> {
    match val {
        IonValue::Struct(fields) => Some(fields),
        IonValue::Annotated(_, inner) => as_struct_mut(inner),
        _ => None,
    }
}

fn as_list_mut(val: &mut IonValue) -> Option<&mut Vec<IonValue>> {
    match val {
        IonValue::List(items) => Some(items),
        IonValue::Annotated(_, inner) => as_list_mut(inner),
        _ => None,
    }
}

fn set_struct_field(fields: &mut Vec<(u64, IonValue)>, key: u64, value: IonValue) {
    if let Some((_, existing)) = fields.iter_mut().find(|(k, _)| *k == key) {
        *existing = value;
    } else {
        fields.push((key, value));
    }
}

fn remove_struct_field(fields: &mut Vec<(u64, IonValue)>, key: u64) {
    fields.retain(|(k, _)| *k != key);
}

fn find_entity_payload_value_mut(values: &mut [IonValue]) -> Option<&mut IonValue> {
    values
        .iter_mut()
        .find(|v| !matches!(v, IonValue::Annotated(annots, _) if annots.contains(&3)))
}

fn parse_doc_symbols_meta(sym_vals: &[IonValue]) -> (Vec<String>, usize) {
    let mut doc_symbols = Vec::new();
    let mut top_max_id: Option<usize> = None;
    let mut imports_base: Option<usize> = None;
    for sv in sym_vals {
        if let Some(list) = sv.get_field(7).and_then(|f| f.as_list()) {
            for item in list {
                if let Some(s) = item.as_str() {
                    doc_symbols.push(s.to_owned());
                }
            }
        }
        if let Some(mid) = sv
            .get_field(8)
            .and_then(|f| f.as_u64())
            .and_then(|v| usize::try_from(v).ok())
        {
            top_max_id = Some(mid);
        }
        if let Some(imports) = sv.get_field(6).and_then(|f| f.as_list()) {
            let mut sum = ION_SYSTEM_MAX_SYMBOL_ID;
            let mut any_import = false;
            for imp in imports {
                if let Some(mid) = imp
                    .get_field(8)
                    .and_then(|f| f.as_u64())
                    .and_then(|v| usize::try_from(v).ok())
                {
                    sum = sum.saturating_add(mid);
                    any_import = true;
                }
            }
            if any_import {
                imports_base = Some(sum);
            }
        }
    }
    let local_sym_base = top_max_id
        .and_then(|mid| mid.checked_sub(doc_symbols.len()))
        .or(imports_base)
        .unwrap_or(YJ_MAX_SYMBOL_ID);
    (doc_symbols, local_sym_base)
}

struct EditableEntity {
    entity_id: u32,
    type_id: u32,
    raw: Vec<u8>,
}

enum ContainerLayout {
    Ion {
        info_val: IonValue,
        doc_symbols_raw: Option<Vec<u8>>,
        doc_symbols_val: Option<Vec<IonValue>>,
        fcap_raw: Option<Vec<u8>>,
        trailer: Vec<u8>,
    },
    Legacy {
        field_a: u32,
        field_b: u32,
        old_entry_count: usize,
        extra_header: Vec<u8>,
    },
}

struct EditableContainer {
    version: u16,
    doc_symbols: Vec<String>,
    local_sym_base: usize,
    doc_symbols_modified: bool,
    layout: ContainerLayout,
    entities: Vec<EditableEntity>,
}

impl EditableContainer {
    fn parse(bytes: &[u8]) -> Result<Self, String> {
        check_no_drm_header(bytes)?;
        if bytes.len() < 18 || &bytes[..4] != b"CONT" {
            return Err("Expected readable Kindle CONT container".into());
        }
        let version = u16::from_le_bytes([bytes[4], bytes[5]]);
        let header_len = u32::from_le_bytes(bytes[6..10].try_into().unwrap()) as usize;
        if !(18..=bytes.len()).contains(&header_len) {
            return Err("Invalid Kindle container header".into());
        }
        let field_a_u32 = u32::from_le_bytes(bytes[10..14].try_into().unwrap());
        let field_b_u32 = u32::from_le_bytes(bytes[14..18].try_into().unwrap());
        let field_a = field_a_u32 as usize;
        let field_b = field_b_u32 as usize;

        let mut doc_symbols = Vec::new();
        let mut local_sym_base = YJ_MAX_SYMBOL_ID;

        let ion_info = if (4..=METADATA_LIMIT as usize).contains(&field_b)
            && field_a
                .checked_add(field_b)
                .is_some_and(|e| e <= bytes.len())
            && bytes[field_a..field_a + 4] == ION_BVM
        {
            decode_stream(&bytes[field_a..field_a + field_b])
                .ok()
                .and_then(|mut vals| {
                    let first = vals.drain(..).next()?;
                    first.as_struct().is_some().then_some(first)
                })
        } else {
            None
        };

        let (layout, raw_entries) = if let Some(info_val) = ion_info {
            let mut max_end = field_a + field_b;
            let mut doc_symbols_raw = None;
            let mut doc_symbols_val = None;
            let mut fcap_raw = None;

            if let (Some(sym_off), Some(sym_len)) = (
                info_val
                    .get_field(415)
                    .and_then(|v| v.as_u64())
                    .and_then(|v| usize::try_from(v).ok()),
                info_val
                    .get_field(416)
                    .and_then(|v| v.as_u64())
                    .and_then(|v| usize::try_from(v).ok()),
            ) && (4..=METADATA_LIMIT as usize).contains(&sym_len)
                && sym_off
                    .checked_add(sym_len)
                    .is_some_and(|e| e <= bytes.len())
            {
                let slice = &bytes[sym_off..sym_off + sym_len];
                max_end = max_end.max(sym_off + sym_len);
                doc_symbols_raw = Some(slice.to_vec());
                if slice.starts_with(&ION_BVM)
                    && let Ok(sym_vals) = decode_stream(slice)
                {
                    let (syms, base) = parse_doc_symbols_meta(&sym_vals);
                    doc_symbols = syms;
                    local_sym_base = base;
                    doc_symbols_val = Some(sym_vals);
                }
            }

            if let (Some(fcap_off), Some(fcap_len)) = (
                info_val
                    .get_field(594)
                    .and_then(|v| v.as_u64())
                    .and_then(|v| usize::try_from(v).ok()),
                info_val
                    .get_field(595)
                    .and_then(|v| v.as_u64())
                    .and_then(|v| usize::try_from(v).ok()),
            ) && fcap_len <= METADATA_LIMIT as usize
                && fcap_off
                    .checked_add(fcap_len)
                    .is_some_and(|e| e <= bytes.len())
            {
                max_end = max_end.max(fcap_off + fcap_len);
                fcap_raw = Some(bytes[fcap_off..fcap_off + fcap_len].to_vec());
            }

            let mut entries = Vec::new();
            if let (Some(idx_off), Some(idx_len)) = (
                info_val
                    .get_field(413)
                    .and_then(|v| v.as_u64())
                    .and_then(|v| usize::try_from(v).ok()),
                info_val
                    .get_field(414)
                    .and_then(|v| v.as_u64())
                    .and_then(|v| usize::try_from(v).ok()),
            ) {
                if idx_off.checked_add(idx_len).is_none_or(|e| e > bytes.len()) {
                    return Err("Invalid Kindle entity directory bounds".into());
                }
                max_end = max_end.max(idx_off + idx_len);
                let count = idx_len / 24;
                for i in 0..count {
                    let pos = idx_off + i * 24;
                    let dir = &bytes[pos..pos + 24];
                    let entity_id = u32::from_le_bytes(dir[0..4].try_into().unwrap());
                    let type_id = u32::from_le_bytes(dir[4..8].try_into().unwrap());
                    let offset = u64::from_le_bytes(dir[8..16].try_into().unwrap());
                    let length = u64::from_le_bytes(dir[16..24].try_into().unwrap());
                    entries.push((entity_id, type_id, offset, length));
                }
            }

            let trailer = if max_end < header_len {
                bytes[max_end..header_len].to_vec()
            } else {
                Vec::new()
            };

            (
                ContainerLayout::Ion {
                    info_val,
                    doc_symbols_raw,
                    doc_symbols_val,
                    fcap_raw,
                    trailer,
                },
                entries,
            )
        } else {
            let mut entries = Vec::new();
            let mut off = 18usize;
            loop {
                if off == header_len && !entries.is_empty() {
                    break;
                }
                if off + 4 > header_len {
                    return Err("Missing Kindle entity directory terminator".into());
                }
                if bytes[off..off + 4] == ION_BVM {
                    break;
                }
                if off + 24 > header_len {
                    return Err("Incomplete Kindle entity directory".into());
                }
                let dir = &bytes[off..off + 24];
                off += 24;
                let entity_id = u32::from_le_bytes(dir[0..4].try_into().unwrap());
                let type_id = u32::from_le_bytes(dir[4..8].try_into().unwrap());
                let offset = u64::from_le_bytes(dir[8..16].try_into().unwrap());
                let length = u64::from_le_bytes(dir[16..24].try_into().unwrap());
                entries.push((entity_id, type_id, offset, length));
            }
            let extra_header = bytes[off..header_len].to_vec();
            let old_entry_count = entries.len();
            (
                ContainerLayout::Legacy {
                    field_a: field_a_u32,
                    field_b: field_b_u32,
                    old_entry_count,
                    extra_header,
                },
                entries,
            )
        };

        let mut entities = Vec::with_capacity(raw_entries.len());
        for (entity_id, type_id, offset, length) in raw_entries {
            let off_usize = usize::try_from(offset).map_err(|_| "Invalid Kindle entity offset")?;
            let len_usize = usize::try_from(length).map_err(|_| "Invalid Kindle entity size")?;
            let begin = header_len
                .checked_add(off_usize)
                .ok_or("Invalid Kindle entity offset")?;
            let end = begin
                .checked_add(len_usize)
                .ok_or("Invalid Kindle entity boundary")?;
            if end > bytes.len() {
                return Err("Invalid Kindle entity boundary".into());
            }
            entities.push(EditableEntity {
                entity_id,
                type_id,
                raw: bytes[begin..end].to_vec(),
            });
        }

        let info_ref = match &layout {
            ContainerLayout::Ion { info_val, .. } => Some(info_val),
            ContainerLayout::Legacy { .. } => None,
        };
        check_container_no_drm(info_ref, &entities)?;

        Ok(Self {
            version,
            doc_symbols,
            local_sym_base,
            doc_symbols_modified: false,
            layout,
            entities,
        })
    }

    fn is_ion(&self) -> bool {
        matches!(self.layout, ContainerLayout::Ion { .. })
    }

    fn resolve_sym(&self, sym_id: u32) -> Option<&str> {
        resolve_local_symbol(&self.doc_symbols, self.local_sym_base, sym_id)
    }

    fn alloc_unique_symbol(&mut self, prefix: &str) -> Result<(u32, String), String> {
        let name = if !self.doc_symbols.iter().any(|s| s == prefix) {
            prefix.to_owned()
        } else {
            (1u32..)
                .map(|i| format!("{prefix}_{i}"))
                .find(|cand| !self.doc_symbols.iter().any(|s| s == cand))
                .ok_or("Exhausted KFX local symbol names")?
        };
        let idx = self.doc_symbols.len();
        let sym_id_usize = self
            .local_sym_base
            .checked_add(1)
            .and_then(|v| v.checked_add(idx))
            .ok_or("KFX symbol table overflow")?;
        let sym_id = u32::try_from(sym_id_usize).map_err(|_| "KFX symbol ID overflow")?;
        self.doc_symbols.push(name.clone());
        self.doc_symbols_modified = true;
        Ok((sym_id, name))
    }

    fn alloc_free_legacy_entity_id(&self) -> Result<u32, String> {
        let used: BTreeSet<u32> = self.entities.iter().map(|e| e.entity_id).collect();
        let start = u32::try_from(self.local_sym_base + 1).unwrap_or(852);
        (start..u32::MAX)
            .find(|id| !used.contains(id))
            .ok_or_else(|| "No free KFX entity identifiers available".to_owned())
    }

    fn register_new_entities_in_book_maps(&mut self, new_entity_ids: &[u32]) {
        if new_entity_ids.is_empty() {
            return;
        }
        let max_sym_id = (self.local_sym_base + self.doc_symbols.len()) as i64;
        for ent in &mut self.entities {
            if ent.type_id == 538 {
                if let Ok((hdr, body)) = split_enty(&ent.raw)
                    && body.starts_with(&ION_BVM)
                    && let Ok(mut vals) = decode_stream(body)
                    && let Some(payload_val) = find_entity_payload_value_mut(&mut vals)
                    && let Some(fields) = as_struct_mut(payload_val)
                    && fields.iter().any(|(k, _)| *k == 8)
                {
                    set_struct_field(fields, 8, IonValue::Int(max_sym_id));
                    let new_body = encode_stream(&vals);
                    ent.raw = wrap_enty(hdr, &new_body);
                }
            } else if ent.type_id == 419
                && let Ok((hdr, body)) = split_enty(&ent.raw)
                && body.starts_with(&ION_BVM)
                && let Ok(mut vals) = decode_stream(body)
                && let Some(payload_val) = find_entity_payload_value_mut(&mut vals)
                && let Some(fields) = as_struct_mut(payload_val)
                && let Some((_, map_list_val)) = fields.iter_mut().find(|(k, _)| *k == 252)
                && let Some(map_list) = as_list_mut(map_list_val)
                && let Some(first_map) = map_list.first_mut()
                && let Some(map_fields) = as_struct_mut(first_map)
                && let Some((_, id_list_val)) = map_fields.iter_mut().find(|(k, _)| *k == 181)
                && let Some(id_list) = as_list_mut(id_list_val)
            {
                for &eid in new_entity_ids {
                    id_list.push(IonValue::Symbol(u64::from(eid)));
                }
                let new_body = encode_stream(&vals);
                ent.raw = wrap_enty(hdr, &new_body);
            }
        }
    }

    fn serialize(self) -> Result<Vec<u8>, String> {
        let mut payload = Vec::new();
        let mut index_entries: Vec<(u32, u32, u64, u64)> = Vec::with_capacity(self.entities.len());
        for ent in &self.entities {
            let off = payload.len() as u64;
            let len = ent.raw.len() as u64;
            payload.extend_from_slice(&ent.raw);
            index_entries.push((ent.entity_id, ent.type_id, off, len));
        }

        let index_table_length = index_entries
            .len()
            .checked_mul(24)
            .ok_or("KFX index table size overflow")?;

        match self.layout {
            ContainerLayout::Ion {
                mut info_val,
                doc_symbols_raw,
                doc_symbols_val,
                fcap_raw,
                mut trailer,
            } => {
                let doc_sym_bytes = if self.doc_symbols_modified {
                    let max_sym_id = (self.local_sym_base + self.doc_symbols.len()) as i64;
                    let sym_list = IonValue::List(
                        self.doc_symbols.into_iter().map(IonValue::String).collect(),
                    );
                    let make_sym_table = |sym_list: IonValue| {
                        let import_max =
                            self.local_sym_base.saturating_sub(ION_SYSTEM_MAX_SYMBOL_ID) as i64;
                        IonValue::Annotated(
                            vec![3],
                            Box::new(IonValue::Struct(vec![
                                (8, IonValue::Int(max_sym_id)),
                                (
                                    6,
                                    IonValue::List(vec![IonValue::Struct(vec![
                                        (4, IonValue::String("YJ_symbols".to_owned())),
                                        (5, IonValue::Int(10)),
                                        (8, IonValue::Int(import_max)),
                                    ])]),
                                ),
                                (7, sym_list),
                            ])),
                        )
                    };
                    if let Some(mut vals) = doc_symbols_val {
                        let target_idx = vals
                            .iter()
                            .position(|v| v.get_field(7).is_some())
                            .or_else(|| vals.iter().position(|v| v.as_struct().is_some()));
                        if let Some(idx) = target_idx
                            && let Some(fields) = as_struct_mut(&mut vals[idx])
                        {
                            set_struct_field(fields, 7, sym_list);
                            if fields.iter().any(|(k, _)| *k == 8) {
                                set_struct_field(fields, 8, IonValue::Int(max_sym_id));
                            }
                        } else {
                            vals.push(make_sym_table(sym_list));
                        }
                        Some(encode_stream(&vals))
                    } else {
                        Some(encode_stream(&[make_sym_table(sym_list)]))
                    }
                } else {
                    doc_symbols_raw
                };

                let index_table_offset = 18usize;
                let mut cursor = index_table_offset
                    .checked_add(index_table_length)
                    .ok_or("KFX header overflow")?;
                let sym_region = doc_sym_bytes.as_ref().map(|b| {
                    let off = cursor;
                    cursor = cursor.saturating_add(b.len());
                    (off, b.len())
                });
                let fcap_region = fcap_raw.as_ref().map(|b| {
                    let off = cursor;
                    cursor = cursor.saturating_add(b.len());
                    (off, b.len())
                });
                let info_offset = cursor;

                let info_fields = as_struct_mut(&mut info_val)
                    .ok_or("Invalid KFX container_info Ion structure")?;
                set_struct_field(info_fields, 413, IonValue::Int(index_table_offset as i64));
                set_struct_field(info_fields, 414, IonValue::Int(index_table_length as i64));
                if let Some((sym_off, sym_len)) = sym_region {
                    set_struct_field(info_fields, 415, IonValue::Int(sym_off as i64));
                    set_struct_field(info_fields, 416, IonValue::Int(sym_len as i64));
                }
                if let Some((fcap_off, fcap_len)) = fcap_region {
                    set_struct_field(info_fields, 594, IonValue::Int(fcap_off as i64));
                    set_struct_field(info_fields, 595, IonValue::Int(fcap_len as i64));
                }
                let info_bytes = encode_stream(&[info_val]);

                if !trailer.is_empty()
                    && let Ok(trailer_str) = std::str::from_utf8(&trailer)
                    && trailer_str.contains("kfxgen_payload_sha1")
                {
                    let digest = sha1_hex(&payload);
                    let updated =
                        KFXGEN_SHA1.replace_all(trailer_str, format!("${{1}}{digest}${{3}}"));
                    trailer = updated.into_owned().into_bytes();
                }

                let header_len = info_offset
                    .checked_add(info_bytes.len())
                    .and_then(|v| v.checked_add(trailer.len()))
                    .ok_or("KFX header length overflow")?;
                let header_len_u32 =
                    u32::try_from(header_len).map_err(|_| "KFX header exceeds 4 GiB")?;
                let info_off_u32 =
                    u32::try_from(info_offset).map_err(|_| "KFX info offset exceeds 4 GiB")?;
                let info_len_u32 =
                    u32::try_from(info_bytes.len()).map_err(|_| "KFX info length exceeds 4 GiB")?;

                let mut out = Vec::with_capacity(header_len + payload.len());
                out.extend_from_slice(b"CONT");
                out.extend_from_slice(&self.version.to_le_bytes());
                out.extend_from_slice(&header_len_u32.to_le_bytes());
                out.extend_from_slice(&info_off_u32.to_le_bytes());
                out.extend_from_slice(&info_len_u32.to_le_bytes());
                for (eid, tid, off, len) in index_entries {
                    out.extend_from_slice(&eid.to_le_bytes());
                    out.extend_from_slice(&tid.to_le_bytes());
                    out.extend_from_slice(&off.to_le_bytes());
                    out.extend_from_slice(&len.to_le_bytes());
                }
                if let Some(sym_bytes) = doc_sym_bytes {
                    out.extend_from_slice(&sym_bytes);
                }
                if let Some(fcap_bytes) = fcap_raw {
                    out.extend_from_slice(&fcap_bytes);
                }
                out.extend_from_slice(&info_bytes);
                out.extend_from_slice(&trailer);
                debug_assert_eq!(out.len(), header_len);
                out.extend_from_slice(&payload);
                Ok(out)
            }
            ContainerLayout::Legacy {
                field_a,
                field_b,
                old_entry_count,
                extra_header,
            } => {
                let header_len = 18usize
                    .checked_add(index_table_length)
                    .and_then(|v| v.checked_add(extra_header.len()))
                    .ok_or("KFX header length overflow")?;
                let header_len_u32 =
                    u32::try_from(header_len).map_err(|_| "KFX header exceeds 4 GiB")?;
                let new_field_b = if field_a == 18 && field_b as usize == old_entry_count {
                    u32::try_from(index_entries.len()).map_err(|_| "KFX index count exceeds u32")?
                } else {
                    field_b
                };

                let mut out = Vec::with_capacity(header_len + payload.len());
                out.extend_from_slice(b"CONT");
                out.extend_from_slice(&self.version.to_le_bytes());
                out.extend_from_slice(&header_len_u32.to_le_bytes());
                out.extend_from_slice(&field_a.to_le_bytes());
                out.extend_from_slice(&new_field_b.to_le_bytes());
                for (eid, tid, off, len) in index_entries {
                    out.extend_from_slice(&eid.to_le_bytes());
                    out.extend_from_slice(&tid.to_le_bytes());
                    out.extend_from_slice(&off.to_le_bytes());
                    out.extend_from_slice(&len.to_le_bytes());
                }
                out.extend_from_slice(&extra_header);
                debug_assert_eq!(out.len(), header_len);
                out.extend_from_slice(&payload);
                Ok(out)
            }
        }
    }
}

fn normalize_issue_date(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("none") || s.starts_with("0101-") || s == "0101" {
        return None;
    }
    if s.len() >= 10
        && let Some(prefix) = s.get(..10)
        && NaiveDate::parse_from_str(prefix, "%Y-%m-%d").is_ok()
    {
        return (!prefix.starts_with("0101-")).then(|| prefix.to_owned());
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return (dt.year() != 101).then(|| dt.format("%Y-%m-%d").to_string());
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M:%S"] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(s, fmt) {
            return (dt.year() != 101).then(|| dt.format("%Y-%m-%d").to_string());
        }
    }
    for fmt in ["%Y-%m-%d", "%B %d, %Y", "%b %d, %Y"] {
        if let Ok(d) = NaiveDate::parse_from_str(s, fmt) {
            return (d.year() != 101).then(|| d.format("%Y-%m-%d").to_string());
        }
    }
    if s.len() == 7 && NaiveDate::parse_from_str(&format!("{s}-01"), "%Y-%m-%d").is_ok() {
        return (!s.starts_with("0101-")).then(|| s.to_owned());
    }
    if s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()) {
        return Some(s.to_owned());
    }
    Some(clean(s))
}

fn normalize_cover_image(bytes: &[u8]) -> Result<(Vec<u8>, &'static str, u32, u32, u32), String> {
    let reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| format!("Invalid KFX cover image: {e}"))?;
    let fmt = reader
        .format()
        .ok_or_else(|| "Unrecognized KFX cover image format".to_owned())?;
    let img = reader
        .decode()
        .map_err(|e| format!("Invalid KFX cover image: {e}"))?;
    let (w, h) = (img.width(), img.height());
    match fmt {
        image::ImageFormat::Jpeg => Ok((bytes.to_vec(), "image/jpeg", 285, w, h)),
        image::ImageFormat::Png => Ok((bytes.to_vec(), "image/png", 284, w, h)),
        _ => {
            let mut out = Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(img.to_rgb8())
                .write_to(&mut out, image::ImageFormat::Jpeg)
                .map_err(|e| format!("Failed to encode KFX cover JPEG: {e}"))?;
            Ok((out.into_inner(), "image/jpeg", 285, w, h))
        }
    }
}

fn kv_pair(key_sym: u64, val_sym: u64, key: &str, value: IonValue) -> IonValue {
    IonValue::Struct(vec![
        (key_sym, IonValue::String(key.to_owned())),
        (val_sym, value),
    ])
}

fn set_single_kv(
    pairs: &mut Vec<IonValue>,
    key_sym: u64,
    val_sym: u64,
    key: &str,
    value: Option<IonValue>,
) {
    let pos = pairs
        .iter()
        .position(|p| p.get_field(key_sym).and_then(|v| v.as_str()) == Some(key));
    pairs.retain(|p| p.get_field(key_sym).and_then(|v| v.as_str()) != Some(key));
    if let Some(val) = value {
        let entry = kv_pair(key_sym, val_sym, key, val);
        if let Some(idx) = pos {
            pairs.insert(idx.min(pairs.len()), entry);
        } else {
            pairs.push(entry);
        }
    }
}

fn set_multi_kv(
    pairs: &mut Vec<IonValue>,
    key_sym: u64,
    val_sym: u64,
    key: &str,
    values: Vec<String>,
) {
    let pos = pairs
        .iter()
        .position(|p| p.get_field(key_sym).and_then(|v| v.as_str()) == Some(key));
    pairs.retain(|p| p.get_field(key_sym).and_then(|v| v.as_str()) != Some(key));
    if !values.is_empty() {
        let idx = pos.unwrap_or(pairs.len()).min(pairs.len());
        let new_entries = values
            .into_iter()
            .map(|v| kv_pair(key_sym, val_sym, key, IonValue::String(v)));
        pairs.splice(idx..idx, new_entries);
    }
}

#[derive(Clone)]
enum CoverRef {
    Name(String),
    Symbol(u32),
}

fn extract_existing_cover_ref(container: &EditableContainer) -> Option<CoverRef> {
    let mut from_258: Option<CoverRef> = None;
    for ent in &container.entities {
        if ent.type_id != 490 && ent.type_id != 258 {
            continue;
        }
        let Ok((_, body)) = split_enty(&ent.raw) else {
            continue;
        };
        if !body.starts_with(&ION_BVM) {
            continue;
        }
        let Ok(vals) = decode_stream(body) else {
            continue;
        };
        for v in &vals {
            if ent.type_id == 490 {
                if let Some(cov) = v.get_field(422) {
                    if let Some(s) = cov.as_str().filter(|s| !s.is_empty()) {
                        return Some(CoverRef::Name(s.to_owned()));
                    }
                    if let Some(sym) = cov.as_symbol().and_then(|s| u32::try_from(s).ok()) {
                        return Some(CoverRef::Symbol(sym));
                    }
                }
                for group in v
                    .get_field(491)
                    .and_then(|g| g.as_list())
                    .unwrap_or_default()
                {
                    let (pairs, key_sym, val_sym) =
                        if let Some(list) = group.get_field(258).and_then(|l| l.as_list()) {
                            (list, 492u64, 307u64)
                        } else if let Some(list) = group.get_field(492).and_then(|l| l.as_list()) {
                            (list, 493u64, 494u64)
                        } else {
                            continue;
                        };
                    for pair in pairs {
                        if pair.get_field(key_sym).and_then(|k| k.as_str()) == Some("cover_image")
                            && let Some(vf) = pair.get_field(val_sym)
                        {
                            if let Some(s) = vf.as_str().filter(|s| !s.is_empty()) {
                                return Some(CoverRef::Name(s.to_owned()));
                            }
                            if let Some(sym) = vf.as_symbol().and_then(|s| u32::try_from(s).ok()) {
                                return Some(CoverRef::Symbol(sym));
                            }
                        }
                    }
                }
            } else if ent.type_id == 258
                && from_258.is_none()
                && let Some(cov) = v.get_field(422)
            {
                if let Some(s) = cov.as_str().filter(|s| !s.is_empty()) {
                    from_258 = Some(CoverRef::Name(s.to_owned()));
                } else if let Some(sym) = cov.as_symbol().and_then(|s| u32::try_from(s).ok()) {
                    from_258 = Some(CoverRef::Symbol(sym));
                }
            }
        }
    }
    from_258
}

fn find_cover_entities(
    container: &EditableContainer,
    cover_ref: &CoverRef,
) -> (Option<usize>, Option<usize>) {
    let mut ext_idx: Option<usize> = None;
    let mut target_location: Option<String> = None;

    for (idx, ent) in container.entities.iter().enumerate() {
        if ent.type_id != 164 {
            continue;
        }
        let Ok((_, body)) = split_enty(&ent.raw) else {
            continue;
        };
        if !body.starts_with(&ION_BVM) {
            continue;
        }
        let Ok(vals) = decode_stream(body) else {
            continue;
        };
        let Some(v) = vals
            .iter()
            .find(|v| !matches!(v, IonValue::Annotated(annots, _) if annots.contains(&3)))
        else {
            continue;
        };
        let ent_name = container.resolve_sym(ent.entity_id);
        let res_name = v.get_field(175).and_then(|f| {
            f.as_str().or_else(|| {
                f.as_symbol()
                    .and_then(|s| u32::try_from(s).ok())
                    .and_then(|s| container.resolve_sym(s))
            })
        });
        let matched = match cover_ref {
            CoverRef::Name(n) => ent_name == Some(n.as_str()) || res_name == Some(n.as_str()),
            CoverRef::Symbol(sym) => {
                ent.entity_id == *sym
                    || container
                        .resolve_sym(*sym)
                        .is_some_and(|n| ent_name == Some(n) || res_name == Some(n))
            }
        };
        if matched {
            ext_idx = Some(idx);
            target_location = v
                .get_field(165)
                .and_then(|f| {
                    f.as_str().map(str::to_owned).or_else(|| {
                        f.as_symbol()
                            .and_then(|s| u32::try_from(s).ok())
                            .and_then(|s| container.resolve_sym(s))
                            .map(str::to_owned)
                    })
                })
                .filter(|s| !s.is_empty());
            break;
        }
    }

    let mut raw_idx: Option<usize> = None;
    for (idx, ent) in container.entities.iter().enumerate() {
        if ent.type_id != 417 {
            continue;
        }
        let sym_name = container.resolve_sym(ent.entity_id);
        let matched = if let Some(loc) = target_location.as_deref() {
            sym_name == Some(loc)
        } else {
            match cover_ref {
                CoverRef::Name(n) => sym_name == Some(n.as_str()),
                CoverRef::Symbol(sym) => ent.entity_id == *sym,
            }
        };
        if matched {
            raw_idx = Some(idx);
            break;
        }
    }
    (ext_idx, raw_idx)
}

fn update_ext_resource_164(
    ent: &mut EditableEntity,
    mime: &str,
    fmt_sym: u32,
    width: u32,
    height: u32,
) -> Result<(), String> {
    let (hdr, body) = split_enty(&ent.raw)?;
    if !body.starts_with(&ION_BVM) {
        return Ok(());
    }
    let mut vals = decode_stream(body)?;
    if let Some(payload_val) = find_entity_payload_value_mut(&mut vals)
        && let Some(fields) = as_struct_mut(payload_val)
    {
        set_struct_field(fields, 161, IonValue::Symbol(u64::from(fmt_sym)));
        set_struct_field(fields, 162, IonValue::String(mime.to_owned()));
        if width > 0 && height > 0 {
            set_struct_field(fields, 422, IonValue::Int(i64::from(width)));
            set_struct_field(fields, 423, IonValue::Int(i64::from(height)));
        }
        let new_body = encode_stream(&vals);
        ent.raw = wrap_enty(hdr, &new_body);
    }
    Ok(())
}

enum CoverAction {
    Keep,
    Set(CoverRef),
    Remove,
}

fn apply_fields_to_490(
    book_meta_val: &mut IonValue,
    fields: &BTreeMap<String, String>,
    asin_update: Option<&str>,
    cover_action: &CoverAction,
) -> Result<(), String> {
    let root_fields = as_struct_mut(book_meta_val).ok_or("Invalid KFX 490 metadata struct")?;
    if matches!(cover_action, CoverAction::Remove | CoverAction::Set(_)) {
        remove_struct_field(root_fields, 422);
    }
    if !root_fields.iter().any(|(k, _)| *k == 491) {
        root_fields.push((491, IonValue::List(Vec::new())));
    }
    let groups_val = &mut root_fields.iter_mut().find(|(k, _)| *k == 491).unwrap().1;
    let groups = as_list_mut(groups_val).ok_or("Invalid KFX 491 categorised_metadata list")?;

    let target_idx = groups
        .iter()
        .position(|g| g.get_field(495).and_then(|v| v.as_str()) == Some("kindle_title_metadata"))
        .or_else(|| groups.iter().position(|g| g.get_field(495).is_none()));

    let group_idx = if let Some(idx) = target_idx {
        idx
    } else {
        groups.push(IonValue::Struct(vec![
            (495, IonValue::String("kindle_title_metadata".to_owned())),
            (258, IonValue::List(Vec::new())),
        ]));
        groups.len() - 1
    };

    let group_fields =
        as_struct_mut(&mut groups[group_idx]).ok_or("Invalid KFX metadata group struct")?;
    let (list_field, key_sym, val_sym) = if group_fields.iter().any(|(k, _)| *k == 258) {
        (258u64, 492u64, 307u64)
    } else if group_fields.iter().any(|(k, _)| *k == 492) {
        (492u64, 493u64, 494u64)
    } else {
        group_fields.push((258, IonValue::List(Vec::new())));
        (258u64, 492u64, 307u64)
    };

    let pairs_val = &mut group_fields
        .iter_mut()
        .find(|(k, _)| *k == list_field)
        .unwrap()
        .1;
    let pairs = as_list_mut(pairs_val).ok_or("Invalid KFX metadata pairs list")?;

    if let Some(title) = fields.get("title") {
        let cleaned = clean(title.trim());
        set_single_kv(
            pairs,
            key_sym,
            val_sym,
            "title",
            (!cleaned.is_empty()).then_some(IonValue::String(cleaned)),
        );
    }
    if let Some(authors_raw) = fields.get("authors") {
        let authors: Vec<String> = crate::edit::split_authors(authors_raw)
            .into_iter()
            .map(|a| clean(a.trim()))
            .filter(|a| !a.is_empty())
            .collect();
        set_multi_kv(pairs, key_sym, val_sym, "author", authors);
    }
    if let Some(comments) = fields.get("comments") {
        let cleaned = clean(comments.trim());
        set_single_kv(
            pairs,
            key_sym,
            val_sym,
            "description",
            (!cleaned.is_empty()).then_some(IonValue::String(cleaned)),
        );
    }
    if let Some(publisher) = fields.get("publisher") {
        let cleaned = clean(publisher.trim());
        set_single_kv(
            pairs,
            key_sym,
            val_sym,
            "publisher",
            (!cleaned.is_empty()).then_some(IonValue::String(cleaned)),
        );
    }
    if let Some(pubdate) = fields.get("pubdate") {
        let normalized = normalize_issue_date(pubdate);
        set_single_kv(
            pairs,
            key_sym,
            val_sym,
            "issue_date",
            normalized.map(IonValue::String),
        );
    }
    if let Some(languages) = fields.get("languages") {
        let first_lang = languages
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .find_map(crate::languages::bcp47);
        set_single_kv(pairs, key_sym, val_sym, "languages", None);
        set_single_kv(
            pairs,
            key_sym,
            val_sym,
            "language",
            first_lang.map(IonValue::String),
        );
    }
    if let Some(asin) = asin_update {
        set_single_kv(
            pairs,
            key_sym,
            val_sym,
            "ASIN",
            Some(IonValue::String(asin.to_owned())),
        );
        set_single_kv(
            pairs,
            key_sym,
            val_sym,
            "content_id",
            Some(IonValue::String(asin.to_owned())),
        );
    }
    match cover_action {
        CoverAction::Keep => {}
        CoverAction::Set(CoverRef::Name(name)) => {
            set_single_kv(
                pairs,
                key_sym,
                val_sym,
                "cover_image",
                Some(IonValue::String(name.clone())),
            );
        }
        CoverAction::Set(CoverRef::Symbol(sym)) => {
            set_single_kv(
                pairs,
                key_sym,
                val_sym,
                "cover_image",
                Some(IonValue::Symbol(u64::from(*sym))),
            );
        }
        CoverAction::Remove => {
            set_single_kv(pairs, key_sym, val_sym, "cover_image", None);
        }
    }
    Ok(())
}

fn sync_legacy_258(
    ent: &mut EditableEntity,
    fields: &BTreeMap<String, String>,
    cover_action: &CoverAction,
) -> Result<(), String> {
    let (hdr, body) = split_enty(&ent.raw)?;
    if !body.starts_with(&ION_BVM) {
        return Ok(());
    }
    let mut vals = decode_stream(body)?;
    let Some(payload_val) = find_entity_payload_value_mut(&mut vals) else {
        return Ok(());
    };
    let Some(sf) = as_struct_mut(payload_val) else {
        return Ok(());
    };
    // Only sync legacy bibliographic 258 entities (modern KFX v2 entity 258 only holds
    // field 169 `reading_orders`; adding 222/232 there would duplicate authors/publishers).
    const LEGACY_KEYS: &[u64] = &[10, 153, 154, 222, 232, 422];
    if !sf.iter().any(|(k, _)| LEGACY_KEYS.contains(k)) {
        return Ok(());
    }
    if let Some(title) = fields.get("title") {
        let cleaned = clean(title.trim());
        if cleaned.is_empty() {
            remove_struct_field(sf, 153);
        } else {
            set_struct_field(sf, 153, IonValue::String(cleaned));
        }
    }
    if let Some(authors_raw) = fields.get("authors") {
        let authors: Vec<String> = crate::edit::split_authors(authors_raw)
            .into_iter()
            .map(|a| clean(a.trim()))
            .filter(|a| !a.is_empty())
            .collect();
        if authors.is_empty() {
            remove_struct_field(sf, 222);
        } else {
            set_struct_field(
                sf,
                222,
                IonValue::String(crate::edit::join_authors(&authors)),
            );
        }
    }
    if let Some(comments) = fields.get("comments") {
        let cleaned = clean(comments.trim());
        if cleaned.is_empty() {
            remove_struct_field(sf, 154);
        } else {
            set_struct_field(sf, 154, IonValue::String(cleaned));
        }
    }
    if let Some(publisher) = fields.get("publisher") {
        let cleaned = clean(publisher.trim());
        if cleaned.is_empty() {
            remove_struct_field(sf, 232);
        } else {
            set_struct_field(sf, 232, IonValue::String(cleaned));
        }
    }
    if let Some(languages) = fields.get("languages") {
        let first_lang = languages
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .find_map(crate::languages::bcp47);
        if let Some(code) = first_lang {
            set_struct_field(sf, 10, IonValue::String(code));
        } else {
            remove_struct_field(sf, 10);
        }
    }
    match cover_action {
        CoverAction::Keep => {}
        CoverAction::Set(CoverRef::Name(name)) => {
            set_struct_field(sf, 422, IonValue::String(name.clone()));
        }
        CoverAction::Set(CoverRef::Symbol(sym)) => {
            set_struct_field(sf, 422, IonValue::Symbol(u64::from(*sym)));
        }
        CoverAction::Remove => {
            remove_struct_field(sf, 422);
        }
    }
    let new_body = encode_stream(&vals);
    ent.raw = wrap_enty(hdr, &new_body);
    Ok(())
}

/// Losslessly edit bibliographic metadata and cover image inside a DRM-free KFX container.
pub fn edit(
    path: &Path,
    fields: &BTreeMap<String, String>,
    cover: Option<Option<&[u8]>>,
) -> Result<(), String> {
    if let Some(k) = fields.keys().find(|k| !FIELDS.contains(&k.as_str())) {
        return Err(format!("KFX cannot write {k}"));
    }
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    check_no_drm_header(&bytes)?;
    if fields.is_empty() && cover.is_none() {
        return Ok(());
    }

    let asin_update = if let Some(ids) = fields.get("identifiers") {
        let mut found: Option<String> = None;
        for (kind, val) in crate::edit::split_identifier_pairs(ids)? {
            let trimmed = val.trim();
            if trimmed.is_empty() {
                continue;
            }
            if kind == "mobi-asin" || (kind == "asin" && found.is_none()) {
                found = Some(trimmed.to_owned());
            }
        }
        found
    } else {
        None
    };

    let mut container = EditableContainer::parse(&bytes)?;

    let mut cover_action = CoverAction::Keep;
    let mut newly_added_eids: Vec<u32> = Vec::new();
    match cover {
        None => {}
        Some(None) => {
            cover_action = CoverAction::Remove;
            // Bare metadata.kfx sidecar without external_resource (164) or book content
            // entities: also strip standalone raw cover 417 entities so read_metadata sees None.
            let has_ext_or_body = container
                .entities
                .iter()
                .any(|e| matches!(e.type_id, 164 | 259 | 260));
            if !has_ext_or_body {
                container.entities.retain(|e| e.type_id != 417);
            }
        }
        Some(Some(img_bytes)) => {
            let (norm_bytes, mime, fmt_sym, w, h) = normalize_cover_image(img_bytes)?;
            let existing_ref = extract_existing_cover_ref(&container);
            let existing_targets = existing_ref
                .as_ref()
                .map(|r| find_cover_entities(&container, r));
            if let Some((ext_idx, Some(raw_idx))) = existing_targets {
                let (hdr, _) = split_enty(&container.entities[raw_idx].raw)?;
                container.entities[raw_idx].raw = wrap_enty(hdr, &norm_bytes);
                if let Some(ei) = ext_idx {
                    update_ext_resource_164(&mut container.entities[ei], mime, fmt_sym, w, h)?;
                }
            } else if container.is_ion() {
                let (ext_sym_id, ext_name) = container.alloc_unique_symbol("e_bindery_cover")?;
                let (rsrc_sym_id, rsrc_name) =
                    container.alloc_unique_symbol("rsrc_bindery_cover")?;
                let mut ext_fields = vec![
                    (161, IonValue::Symbol(u64::from(fmt_sym))),
                    (162, IonValue::String(mime.to_owned())),
                    (165, IonValue::String(rsrc_name)),
                    (175, IonValue::Symbol(u64::from(ext_sym_id))),
                ];
                if w > 0 && h > 0 {
                    ext_fields.push((422, IonValue::Int(i64::from(w))));
                    ext_fields.push((423, IonValue::Int(i64::from(h))));
                }
                let ext_body = encode_stream(&[IonValue::Struct(ext_fields)]);
                container.entities.push(EditableEntity {
                    entity_id: ext_sym_id,
                    type_id: 164,
                    raw: wrap_enty(&ENTY_PREAMBLE, &ext_body),
                });
                container.entities.push(EditableEntity {
                    entity_id: rsrc_sym_id,
                    type_id: 417,
                    raw: wrap_enty(&ENTY_PREAMBLE, &norm_bytes),
                });
                newly_added_eids.push(ext_sym_id);
                newly_added_eids.push(rsrc_sym_id);
                cover_action = CoverAction::Set(CoverRef::Name(ext_name));
            } else {
                let cov_eid = container.alloc_free_legacy_entity_id()?;
                container.entities.push(EditableEntity {
                    entity_id: cov_eid,
                    type_id: 417,
                    raw: wrap_enty(&ENTY_PREAMBLE, &norm_bytes),
                });
                cover_action = CoverAction::Set(CoverRef::Symbol(cov_eid));
            }
        }
    }

    if !newly_added_eids.is_empty() {
        container.register_new_entities_in_book_maps(&newly_added_eids);
    }

    if let Some(ent_490) = container.entities.iter_mut().find(|e| e.type_id == 490) {
        let (hdr, body) = split_enty(&ent_490.raw)?;
        if !body.starts_with(&ION_BVM) {
            return Err("Missing Ion metadata marker".into());
        }
        let mut vals = decode_stream(body)?;
        let payload_val =
            find_entity_payload_value_mut(&mut vals).ok_or("Empty KFX 490 metadata entity")?;
        apply_fields_to_490(payload_val, fields, asin_update.as_deref(), &cover_action)?;
        let new_body = encode_stream(&vals);
        ent_490.raw = wrap_enty(hdr, &new_body);
    } else {
        let mut val = IonValue::Struct(vec![(
            491,
            IonValue::List(vec![IonValue::Struct(vec![
                (495, IonValue::String("kindle_title_metadata".to_owned())),
                (258, IonValue::List(Vec::new())),
            ])]),
        )]);
        apply_fields_to_490(&mut val, fields, asin_update.as_deref(), &cover_action)?;
        let body = encode_stream(&[val]);
        container.entities.push(EditableEntity {
            entity_id: SYM_NULL_EID,
            type_id: 490,
            raw: wrap_enty(&ENTY_PREAMBLE, &body),
        });
    }

    for ent in &mut container.entities {
        if ent.type_id == 258 {
            sync_legacy_258(ent, fields, &cover_action)?;
        }
    }

    let out = container.serialize()?;
    crate::metadata::save_edited(path, |file| file.write_all(&out).map_err(|e| e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::sha1_hex;

    #[test]
    fn sha1_matches_nist_vectors() {
        assert_eq!(sha1_hex(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            sha1_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
    }
}
