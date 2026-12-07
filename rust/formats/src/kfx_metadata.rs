//! Read public metadata entities from a Kindle CONT file without expanding the book.
use crate::{
    BookMetadata,
    kfx_ion::{ION_BVM, decode_stream},
};
use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveDateTime, TimeZone, Utc};
use regex::Regex;
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::{Cursor, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::LazyLock,
};

const DRMION: [u8; 8] = *b"\xeaDRMION\xee";
const METADATA_LIMIT: u64 = 16 * 1024 * 1024;
const IMAGE_LIMIT: u64 = 64 * 1024 * 1024;
static AUTHOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([^,]+?)\s*,\s+([^,]+)$").unwrap());
static WIRELESS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([^-]+)-asin_[a-zA-Z\d]{10,}-type_\w{4}-v_\d+").unwrap());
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

    for (entity_id, kind, begin, size) in entries {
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
        } else {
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
