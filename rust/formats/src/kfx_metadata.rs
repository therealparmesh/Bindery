//! Read and edit public metadata entities in a Kindle CONT (KFX) file without expanding the book.
use crate::BookMetadata;
use crate::kfx_ion::{ION_BVM, IonValue, decode_stream, encode_stream};
use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, Utc};
use regex::Regex;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Cursor, Read, Seek, SeekFrom, Write},
    path::Path,
    sync::LazyLock,
};

pub(crate) const FIELDS: &[&str] = &[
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
// Amazon KFX YJ_symbols shared table IDs.
const SYM_RESOURCE_WIDTH: u64 = 422;
const SYM_RESOURCE_HEIGHT: u64 = 423;
const SYM_COVER_IMAGE: u64 = 424;
const ENTY_PREAMBLE: [u8; 21] =
    *b"ENTY\x01\x00\x15\x00\x00\x00\xe0\x01\x00\xea\xd6\x03\x9a\x20\x03\x9b\x20";
const METADATA_LIMIT: u64 = 16 * 1024 * 1024;
const IMAGE_LIMIT: u64 = 64 * 1024 * 1024;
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

fn resolve_ion_str<'a>(
    field: &'a IonValue,
    doc_symbols: &'a [String],
    local_sym_base: usize,
) -> Option<&'a str> {
    field.as_str().or_else(|| {
        field
            .as_symbol()
            .and_then(|s| u32::try_from(s).ok())
            .and_then(|s| resolve_local_symbol(doc_symbols, local_sym_base, s))
    })
}

// The stored offsets are relative to the payload. Return validated file offsets
// so reading metadata and rebuilding the container use identical boundaries.
type DirectoryEntry = (u32, u32, u64, u64);

fn read_directory(
    file: &mut (impl Read + Seek),
    header: u64,
    len: u64,
    index: Option<(u64, u64)>,
) -> Result<Vec<DirectoryEntry>, String> {
    let (start, mut remaining) = index.unwrap_or((18, header - 18));
    if remaining > METADATA_LIMIT {
        return Err("Kindle entity directory is too large".into());
    }
    if start.checked_add(remaining).is_none_or(|end| end > len) {
        return Err("Invalid Kindle entity directory bounds".into());
    }
    if index.is_some() && !remaining.is_multiple_of(24) {
        return Err("Incomplete Kindle entity directory".into());
    }
    let at = |e: std::io::Error| e.to_string();
    file.seek(SeekFrom::Start(start)).map_err(at)?;
    let mut entries = Vec::new();
    while remaining > 0 || (index.is_none() && entries.is_empty()) {
        if remaining < 4 {
            return Err("Missing Kindle entity directory terminator".into());
        }
        let mut dir = [0; 24];
        file.read_exact(&mut dir[..4]).map_err(at)?;
        if index.is_none() && dir[..4] == ION_BVM {
            break;
        }
        if remaining < 24 {
            return Err("Incomplete Kindle entity directory".into());
        }
        file.read_exact(&mut dir[4..]).map_err(at)?;
        remaining -= 24;
        let id = u32::from_le_bytes(dir[0..4].try_into().unwrap());
        let kind = u32::from_le_bytes(dir[4..8].try_into().unwrap());
        let offset = u64::from_le_bytes(dir[8..16].try_into().unwrap());
        let size = u64::from_le_bytes(dir[16..24].try_into().unwrap());
        let begin = header
            .checked_add(offset)
            .ok_or("Invalid Kindle entity offset")?;
        if begin.checked_add(size).is_none_or(|end| end > len) {
            return Err("Invalid Kindle entity boundary".into());
        }
        entries.push((id, kind, begin, size));
    }
    Ok(entries)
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

struct ContainerHeader {
    version: u16,
    header_len: u64,
    field_a: u32,
    field_b: u32,
    info_values: Vec<IonValue>,
    index_table: Option<(u64, u64)>,
    doc_symbols_span: Option<(u64, u64)>,
    doc_symbols_raw: Option<Vec<u8>>,
    doc_symbols_val: Option<Vec<IonValue>>,
    doc_symbols: Vec<String>,
    local_sym_base: usize,
}

fn read_container_header(
    file: &mut (impl Read + Seek),
    len: u64,
    load_symbols: bool,
) -> Result<ContainerHeader, String> {
    let at = |e: std::io::Error| e.to_string();
    file.seek(SeekFrom::Start(0)).map_err(at)?;
    let mut h = [0u8; 18];
    if len < 18 {
        return Err("Expected readable Kindle CONT container".into());
    }
    file.read_exact(&mut h).map_err(at)?;
    if &h[..4] != b"CONT" {
        return Err("Expected readable Kindle CONT container".into());
    }
    let version = u16::from_le_bytes([h[4], h[5]]);
    let header_len = u32::from_le_bytes(h[6..10].try_into().unwrap()) as u64;
    if !(18..=len).contains(&header_len) {
        return Err("Invalid Kindle container header".into());
    }
    let field_a = u32::from_le_bytes(h[10..14].try_into().unwrap());
    let field_b = u32::from_le_bytes(h[14..18].try_into().unwrap());
    let info_off = u64::from(field_a);
    let info_len = u64::from(field_b);

    let mut info_values = Vec::new();
    let mut index_table = None;
    let mut doc_symbols_span = None;
    let mut doc_symbols_raw = None;
    let mut doc_symbols_val = None;
    let mut doc_symbols = Vec::new();
    let mut local_sym_base = YJ_MAX_SYMBOL_ID;

    if (4..=METADATA_LIMIT).contains(&info_len)
        && info_off.checked_add(info_len).is_some_and(|e| e <= len)
    {
        file.seek(SeekFrom::Start(info_off)).map_err(at)?;
        let mut info_bytes = vec![0u8; info_len as usize];
        file.read_exact(&mut info_bytes).map_err(at)?;
        if info_bytes.starts_with(&ION_BVM)
            && let Ok(values) = decode_stream(&info_bytes)
        {
            if let Some(info) = values.first() {
                if let (Some(idx_off), Some(idx_len)) = (
                    info.get_field(413).and_then(|v| v.as_u64()),
                    info.get_field(414).and_then(|v| v.as_u64()),
                ) {
                    index_table = Some((idx_off, idx_len));
                }
                if load_symbols
                    && let (Some(sym_off), Some(sym_len)) = (
                        info.get_field(415).and_then(|v| v.as_u64()),
                        info.get_field(416).and_then(|v| v.as_u64()),
                    )
                    && (4..=METADATA_LIMIT).contains(&sym_len)
                    && sym_off.checked_add(sym_len).is_some_and(|e| e <= len)
                {
                    file.seek(SeekFrom::Start(sym_off)).map_err(at)?;
                    let mut sym_bytes = vec![0u8; sym_len as usize];
                    file.read_exact(&mut sym_bytes).map_err(at)?;
                    doc_symbols_span = Some((sym_off, sym_len));
                    if sym_bytes.starts_with(&ION_BVM)
                        && let Ok(sym_vals) = decode_stream(&sym_bytes)
                    {
                        (doc_symbols, local_sym_base) = parse_doc_symbols_meta(&sym_vals);
                        doc_symbols_val = Some(sym_vals);
                    }
                    doc_symbols_raw = Some(sym_bytes);
                }
            }
            info_values = values;
        }
    }

    Ok(ContainerHeader {
        version,
        header_len,
        field_a,
        field_b,
        info_values,
        index_table,
        doc_symbols_span,
        doc_symbols_raw,
        doc_symbols_val,
        doc_symbols,
        local_sym_base,
    })
}

fn record(path: &Path, want_image: bool) -> Result<Record, String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    let hdr = read_container_header(&mut file, len, true)?;
    let doc_symbols = hdr.doc_symbols;
    let local_sym_base = hdr.local_sym_base;
    let entries = read_directory(&mut file, hdr.header_len, len, hdr.index_table)?;

    let mut result = Record::default();
    let mut fallback = BTreeMap::new();
    let mut metadata_bytes = 0u64;
    let mut cover_sym_id: Option<u32> = None;
    let mut fallback_cover_sym_id: Option<u32> = None;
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
                    .and_then(|f| resolve_ion_str(f, &doc_symbols, local_sym_base))
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                if let Some(loc) = loc {
                    ext_by_id.insert(entity_id, loc.clone());
                    if let Some(sym_name) =
                        resolve_local_symbol(&doc_symbols, local_sym_base, entity_id)
                    {
                        ext_by_name.insert(sym_name.to_owned(), loc.clone());
                    }
                    if let Some(res_name) = v
                        .get_field(175)
                        .and_then(|f| resolve_ion_str(f, &doc_symbols, local_sym_base))
                    {
                        ext_by_name.insert(res_name.to_owned(), loc);
                    }
                }
            } else if kind == 258 {
                for (key, name) in [
                    (10, "languages"),
                    (153, "title"),
                    (154, "description"),
                    (224, "ASIN"),
                    (232, "publisher"),
                ] {
                    if let Some(val) = v.get_field(key).and_then(|v| v.as_str()) {
                        fallback.insert(name.to_owned(), vec![clean(val)]);
                    }
                }
                if let Some(author_field) = v.get_field(222) {
                    let authors: Vec<String> = if let Some(val) = author_field.as_str() {
                        crate::edit::split_authors_with_tweak(&clean(val))
                    } else if let Some(list) = author_field.as_list() {
                        list.iter()
                            .filter_map(|item| item.as_str())
                            .map(clean)
                            .filter(|s| !s.trim().is_empty())
                            .collect()
                    } else {
                        Vec::new()
                    };
                    if !authors.is_empty() {
                        fallback.insert("author".to_owned(), authors);
                    }
                }
                if let Some(cov) = v.get_field(SYM_COVER_IMAGE) {
                    if let Some(s) = cov.as_str() {
                        fallback.insert("cover_image".to_owned(), vec![clean(s)]);
                        fallback_cover_sym_id = None;
                    } else if let Some(sym) = cov.as_symbol().and_then(|s| u32::try_from(s).ok()) {
                        fallback.remove("cover_image");
                        fallback_cover_sym_id = Some(sym);
                    }
                }
            } else {
                if let Some(cov) = v.get_field(SYM_COVER_IMAGE) {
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
        if k == "cover_image" && cover_sym_id.is_some() {
            continue;
        }
        result.values.entry(k).or_insert(v);
    }
    if result.first("cover_image").is_none() {
        cover_sym_id = cover_sym_id.or(fallback_cover_sym_id);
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
                        s.parse()
                            .ok()
                            .and_then(|year| NaiveDate::from_ymd_opt(year, Utc::now().month(), 15))
                    })?;
                d.and_hms_opt(0, 0, 0)
            })?;
        time.and_utc()
    };
    if dt.year() <= 101 {
        return None;
    }
    if dt.checked_add_days(chrono::Days::new(1))?.month() != dt.month() {
        dt = dt.with_day(dt.day() - 1)?;
    }
    if dt.day() == 1 {
        dt = dt.with_day(2)?;
    }
    Some(dt.to_rfc3339())
}

fn read_kfx_fallback(path: &Path) -> Option<BookMetadata> {
    const FALLBACK_LIMIT: u64 = 256 * 1024 * 1024;
    let file = File::open(path).ok()?;
    if file.metadata().ok()?.len() > FALLBACK_LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(FALLBACK_LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > FALLBACK_LIMIT {
        return None;
    }
    let book = ebook_rs::KfxBook::parse(&bytes).ok()?;
    let mut m = crate::metadata::from_ebook_rs(&book, "kfx");
    if m.title == "Amazon KFX Publication" {
        m.title.clear();
    }
    m.authors.retain(|a| a != "Unknown Author");
    Some(m)
}

pub fn read(path: &Path) -> Result<BookMetadata, String> {
    let record_result = record(path, true);
    let mut m = match record_result {
        Ok(r) => {
            let mut m = BookMetadata {
                title: r.first("title").unwrap_or_default().into(),
                publisher: r
                    .first("publisher")
                    .filter(|p| *p != "Unknown")
                    .map(str::to_owned),
                comments: r.first("description").map(str::to_owned),
                pubdate: r
                    .values
                    .get("issue_date")
                    .and_then(|vals| vals.iter().find_map(|s| date(s))),
                ..Default::default()
            };
            let copy = crate::kindle_authors::copy_authors();
            let mut sorts = Vec::new();
            for raw in r.values.get("author").into_iter().flatten() {
                let author = raw.trim();
                if author.is_empty() {
                    continue;
                }
                let (name, sort) =
                    if let Some(display) = crate::kindle_authors::inverted_name(author, copy) {
                        (display, Some(author))
                    } else {
                        (author.to_owned(), None)
                    };
                if !m.authors.contains(&name) {
                    m.authors.push(name);
                    if let Some(s) = sort {
                        sorts.push(s.to_owned());
                    }
                }
            }
            m.author_sort = (!sorts.is_empty()).then(|| sorts.join(" & "));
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
                if let Some(code) = crate::metadata::canonical_language_opt(lang_val)
                    && !code.eq_ignore_ascii_case("und")
                    && !m.languages.contains(&code)
                {
                    m.languages.push(code);
                }
            }
            m.cover = r.image;
            m
        }
        Err(err) => {
            let mut m = read_kfx_fallback(path).ok_or(err)?;
            if m.authors.is_empty() {
                m.authors.push("Unknown".into());
            }
            return Ok(m);
        }
    };
    if m.title.is_empty()
        && let Some(fallback) = read_kfx_fallback(path)
    {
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
            let root = root.canonicalize().ok()?;
            let sidecar = path
                .with_extension("sdr")
                .join("assets/metadata.kfx")
                .canonicalize()
                .ok()?;
            if !sidecar.starts_with(&root) {
                return None;
            }
            read(&sidecar).ok()
        } else {
            read(path).ok()
        }
    })();
    apply_filename(path, result)
}

/// Read public companion metadata without extracting paths from the archive.
pub(crate) fn archive_metadata(path: &Path) -> Result<BookMetadata, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let mut names = archive
        .file_names()
        .filter_map(Result::ok)
        .filter(|n| n.to_ascii_lowercase().ends_with(".kfx"))
        .map(|n| n.into_owned())
        .collect::<Vec<_>>();
    names.sort_by_key(|name| {
        !name
            .rsplit('/')
            .next()
            .is_some_and(|n| n.eq_ignore_ascii_case("metadata.kfx"))
    });
    let mut budget = METADATA_LIMIT + IMAGE_LIMIT;
    for name in names {
        let entry = archive.by_name(&name).map_err(|e| e.to_string())?;
        if entry.size() > budget {
            continue;
        }
        let mut tmp = tempfile::NamedTempFile::new().map_err(|e| e.to_string())?;
        let size =
            std::io::copy(&mut entry.take(budget + 1), &mut tmp).map_err(|e| e.to_string())?;
        budget = budget
            .checked_sub(size)
            .ok_or("KFX metadata exceeds the import limit")?;
        if let Ok(meta) = read(tmp.path())
            && !matches!(meta.title.trim(), "" | "metadata" | "Unknown")
        {
            return Ok(meta);
        }
    }
    Ok(apply_filename(path, None))
}

/// The general library reader only opens the selected file. Companion assets
/// belong to the mounted Kindle driver's layout.
pub(crate) fn library_metadata(path: &Path) -> Result<BookMetadata, String> {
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

/// Kindle wireless downloads can have a transport suffix in place of a title.
/// Keep real embedded titles, including those supplied by companion metadata.
pub fn kindle_title<'a>(stem: &'a str, title: &'a str) -> &'a str {
    if (title.is_empty()
        || title == "Unknown"
        || title.contains("-asin") && title.contains("-type"))
        && let Some(name) = WIRELESS.captures(stem).and_then(|c| c.get(1))
    {
        return name.as_str();
    }
    title
}

fn apply_filename(path: &Path, result: Option<BookMetadata>) -> BookMetadata {
    let filename = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Unknown");
    let mut m = result.unwrap_or_else(|| {
        let (title, authors) = filename.rsplit_once(" - ").map_or_else(
            || (filename.replace('_', " "), vec!["Unknown".to_owned()]),
            |(title, a)| {
                (
                    title.replace('_', " "),
                    crate::edit::split_authors_with_tweak(a),
                )
            },
        );
        BookMetadata {
            title,
            authors,
            ..Default::default()
        }
    });
    let title = kindle_title(filename, &m.title);
    if title != m.title {
        m.title = title.to_owned();
    }
    m
}

/// Reject DRM-protected KFX files (`DRMION` or `bcDRMScheme != 0`) before conversion or FTS.
pub(crate) fn check_kfx_content(path: &Path) -> Result<(), String> {
    const ERR: &str = "This KFX book is encrypted and cannot be converted.";
    let mut file =
        File::open(path).map_err(|e| format!("Could not open {}: {e}", path.display()))?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    let mut magic = [0u8; 8];
    let n = file.read(&mut magic).map_err(|e| e.to_string())?;
    if n >= 8 && magic == DRMION {
        return Err(ERR.into());
    }
    let Ok(hdr) = read_container_header(&mut file, len, false) else {
        return Ok(());
    };
    if hdr.info_values.iter().any(ion_has_drm_scheme) {
        return Err(ERR.into());
    }
    let Ok(entries) = read_directory(&mut file, hdr.header_len, len, hdr.index_table) else {
        return Ok(());
    };
    for (_, _, begin, size) in entries {
        if size < 8 || begin.checked_add(size).is_none_or(|e| e > len) {
            continue;
        }
        file.seek(SeekFrom::Start(begin))
            .map_err(|e| e.to_string())?;
        let mut en = [0u8; 10];
        let to_read = size.min(10) as usize;
        if file.read_exact(&mut en[..to_read]).is_err() {
            continue;
        }
        if en[..8] == DRMION {
            return Err(ERR.into());
        }
        if to_read == 10 && &en[..4] == b"ENTY" {
            let skip = u32::from_le_bytes(en[6..10].try_into().unwrap()) as u64;
            if (10..=size).contains(&skip) {
                let hdr_ion_len = skip - 10;
                if (4..=METADATA_LIMIT).contains(&hdr_ion_len) {
                    let mut hdr_ion = vec![0u8; hdr_ion_len as usize];
                    if file.read_exact(&mut hdr_ion).is_ok()
                        && hdr_ion.starts_with(&ION_BVM)
                        && let Ok(vals) = decode_stream(&hdr_ion)
                        && vals.iter().any(ion_has_drm_scheme)
                    {
                        return Err(ERR.into());
                    }
                }
                if size - skip >= 8 {
                    let mut magic = [0u8; 8];
                    if file.seek(SeekFrom::Start(begin + skip)).is_ok()
                        && file.read_exact(&mut magic).is_ok()
                        && magic == DRMION
                    {
                        return Err(ERR.into());
                    }
                }
            }
        }
    }
    Ok(())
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

fn sha1_hex(data: &[u8]) -> String {
    use sha1::{Digest, Sha1};
    format!("{:x}", Sha1::digest(data))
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
        has_index_fields: bool,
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
        let mut cursor = Cursor::new(bytes);
        let mut hdr = read_container_header(&mut cursor, bytes.len() as u64, true)?;
        let header_len = hdr.header_len as usize;
        let ion_info = hdr
            .info_values
            .drain(..)
            .next()
            .filter(|v| v.as_struct().is_some());

        let (layout, raw_entries) = if let Some(info_val) = ion_info {
            let mut max_end = (hdr.field_a as usize).saturating_add(hdr.field_b as usize);
            if let Some((sym_off, sym_len)) = hdr.doc_symbols_span {
                max_end = max_end.max((sym_off + sym_len) as usize);
            }
            let mut fcap_raw = None;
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

            let has_index_fields = hdr.index_table.is_some();
            let entries = read_directory(
                &mut cursor,
                hdr.header_len,
                bytes.len() as u64,
                hdr.index_table,
            )?;
            if let Some((idx_off, idx_len)) = hdr.index_table {
                max_end = max_end.max((idx_off + idx_len) as usize);
            } else {
                max_end = max_end.max(18 + entries.len() * 24);
            }

            let trailer = if max_end < header_len {
                bytes[max_end..header_len].to_vec()
            } else {
                Vec::new()
            };

            (
                ContainerLayout::Ion {
                    info_val,
                    has_index_fields,
                    doc_symbols_raw: hdr.doc_symbols_raw,
                    doc_symbols_val: hdr.doc_symbols_val,
                    fcap_raw,
                    trailer,
                },
                entries,
            )
        } else {
            let entries = read_directory(&mut cursor, hdr.header_len, bytes.len() as u64, None)?;
            let off = 18 + entries.len() * 24;
            let extra_header = bytes[off..header_len].to_vec();
            let old_entry_count = entries.len();
            (
                ContainerLayout::Legacy {
                    field_a: hdr.field_a,
                    field_b: hdr.field_b,
                    old_entry_count,
                    extra_header,
                },
                entries,
            )
        };

        let mut entities = Vec::with_capacity(raw_entries.len());
        for (entity_id, type_id, offset, length) in raw_entries {
            let begin = offset as usize;
            let end = begin + length as usize;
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
            version: hdr.version,
            doc_symbols: hdr.doc_symbols,
            local_sym_base: hdr.local_sym_base,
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
                has_index_fields,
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
                let dir_end = index_table_offset
                    .checked_add(index_table_length)
                    .ok_or("KFX header overflow")?;
                let (info_offset, info_bytes, header_after_dir) = if has_index_fields {
                    let mut cursor = dir_end;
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
                    let mut section = Vec::new();
                    if let Some(sym_bytes) = doc_sym_bytes {
                        section.extend_from_slice(&sym_bytes);
                    }
                    if let Some(fcap_bytes) = fcap_raw {
                        section.extend_from_slice(&fcap_bytes);
                    }
                    section.extend_from_slice(&info_bytes);
                    (info_offset, info_bytes, section)
                } else {
                    // KFX v1 lacks 413/414: place Ion container_info right after the directory so
                    // its leading ION_BVM acts as the directory terminator, then doc_symbols/fcap.
                    let info_offset = dir_end;
                    let mut info_len_guess = encode_stream(std::slice::from_ref(&info_val)).len();
                    let info_bytes = loop {
                        let mut cursor = info_offset
                            .checked_add(info_len_guess)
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
                        let info_fields = as_struct_mut(&mut info_val)
                            .ok_or("Invalid KFX container_info Ion structure")?;
                        remove_struct_field(info_fields, 413);
                        remove_struct_field(info_fields, 414);
                        if let Some((sym_off, sym_len)) = sym_region {
                            set_struct_field(info_fields, 415, IonValue::Int(sym_off as i64));
                            set_struct_field(info_fields, 416, IonValue::Int(sym_len as i64));
                        }
                        if let Some((fcap_off, fcap_len)) = fcap_region {
                            set_struct_field(info_fields, 594, IonValue::Int(fcap_off as i64));
                            set_struct_field(info_fields, 595, IonValue::Int(fcap_len as i64));
                        }
                        let encoded = encode_stream(std::slice::from_ref(&info_val));
                        if encoded.len() == info_len_guess {
                            break encoded;
                        }
                        info_len_guess = encoded.len();
                    };
                    let mut section = Vec::with_capacity(
                        info_bytes.len()
                            + doc_sym_bytes.as_ref().map_or(0, Vec::len)
                            + fcap_raw.as_ref().map_or(0, Vec::len),
                    );
                    section.extend_from_slice(&info_bytes);
                    if let Some(sym_bytes) = doc_sym_bytes {
                        section.extend_from_slice(&sym_bytes);
                    }
                    if let Some(fcap_bytes) = fcap_raw {
                        section.extend_from_slice(&fcap_bytes);
                    }
                    (info_offset, info_bytes, section)
                };

                if !trailer.is_empty()
                    && let Ok(trailer_str) = std::str::from_utf8(&trailer)
                    && trailer_str.contains("kfxgen_payload_sha1")
                {
                    let digest = sha1_hex(&payload);
                    let updated =
                        KFXGEN_SHA1.replace_all(trailer_str, format!("${{1}}{digest}${{3}}"));
                    trailer = updated.into_owned().into_bytes();
                }

                let header_len = dir_end
                    .checked_add(header_after_dir.len())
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
                out.extend_from_slice(&header_after_dir);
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
    if s.is_empty() || s.eq_ignore_ascii_case("none") || crate::metadata::is_undefined_pubdate(s) {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return (dt.with_timezone(&Utc).year() > 101).then(|| dt.format("%Y-%m-%d").to_string());
    }
    if s.len() > 10 && s.as_bytes()[10] == b' ' {
        let iso = format!("{}T{}", &s[..10], &s[11..]);
        if let Ok(dt) = DateTime::parse_from_rfc3339(&iso) {
            return (dt.with_timezone(&Utc).year() > 101)
                .then(|| dt.format("%Y-%m-%d").to_string());
        }
    }
    for fmt in [
        "%Y-%m-%d %H:%M:%S%.f%:z",
        "%Y-%m-%d %H:%M:%S%:z",
        "%Y-%m-%d %H:%M:%S%.f%z",
        "%Y-%m-%d %H:%M:%S%z",
        "%Y-%m-%dT%H:%M:%S%.f%z",
        "%Y-%m-%dT%H:%M:%S%z",
    ] {
        if let Ok(dt) = DateTime::parse_from_str(s, fmt) {
            return (dt.with_timezone(&Utc).year() > 101)
                .then(|| dt.format("%Y-%m-%d").to_string());
        }
    }
    for fmt in [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(s, fmt) {
            return (dt.year() > 101).then(|| dt.format("%Y-%m-%d").to_string());
        }
    }
    for fmt in ["%Y-%m-%d", "%B %d, %Y", "%b %d, %Y"] {
        if let Ok(d) = NaiveDate::parse_from_str(s, fmt) {
            return (d.year() > 101).then(|| d.format("%Y-%m-%d").to_string());
        }
    }
    if s.len() == 7
        && let Ok(d) = NaiveDate::parse_from_str(&format!("{s}-01"), "%Y-%m-%d")
    {
        return (d.year() > 101).then(|| s.to_owned());
    }
    if s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()) {
        return s
            .parse::<i32>()
            .ok()
            .is_some_and(|y| y > 101)
            .then(|| s.to_owned());
    }
    Some(clean(s))
}

fn normalize_cover_image(bytes: &[u8]) -> Result<(Vec<u8>, &'static str, u32, u32, u32), String> {
    let fmt = image::guess_format(bytes)
        .map_err(|e| format!("Unrecognized KFX cover image format: {e}"))?;
    let img = crate::cover::decode_oriented(bytes)
        .map_err(|e| format!("Invalid KFX cover image: {e}"))?;
    let (w, h) = (img.width(), img.height());
    match fmt {
        image::ImageFormat::Jpeg => Ok((bytes.to_vec(), "image/jpeg", 285, w, h)),
        image::ImageFormat::Png => Ok((bytes.to_vec(), "image/png", 284, w, h)),
        _ => {
            let jpeg = crate::cover::encode_jpeg(&img, 90)
                .map_err(|e| format!("Failed to encode KFX cover JPEG: {e}"))?;
            Ok((jpeg, "image/jpeg", 285, w, h))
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
                if let Some(cov) = v.get_field(SYM_COVER_IMAGE) {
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
                && let Some(cov) = v.get_field(SYM_COVER_IMAGE)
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
        let res_name = v
            .get_field(175)
            .and_then(|f| resolve_ion_str(f, &container.doc_symbols, container.local_sym_base));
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
                .and_then(|f| resolve_ion_str(f, &container.doc_symbols, container.local_sym_base))
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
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
            set_struct_field(fields, SYM_RESOURCE_WIDTH, IonValue::Int(i64::from(width)));
            set_struct_field(
                fields,
                SYM_RESOURCE_HEIGHT,
                IonValue::Int(i64::from(height)),
            );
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

fn strip_keys_from_other_groups(groups: &mut [IonValue], keep_idx: usize, keys: &[&str]) {
    if keys.is_empty() {
        return;
    }
    for (idx, group) in groups.iter_mut().enumerate() {
        if idx == keep_idx {
            continue;
        }
        let Some(group_fields) = as_struct_mut(group) else {
            continue;
        };
        let (list_field, key_sym) = if group_fields.iter().any(|(k, _)| *k == 258) {
            (258u64, 492u64)
        } else if group_fields.iter().any(|(k, _)| *k == 492) {
            (492u64, 493u64)
        } else {
            continue;
        };
        if let Some((_, pairs_val)) = group_fields.iter_mut().find(|(k, _)| *k == list_field)
            && let Some(pairs) = as_list_mut(pairs_val)
        {
            pairs.retain(|p| {
                p.get_field(key_sym)
                    .and_then(|v| v.as_str())
                    .is_none_or(|k| !keys.contains(&k))
            });
        }
    }
}

fn apply_fields_to_490(
    book_meta_val: &mut IonValue,
    fields: &BTreeMap<String, String>,
    asin_update: Option<Option<&str>>,
    cover_action: &CoverAction,
) -> Result<(), String> {
    let root_fields = as_struct_mut(book_meta_val).ok_or("Invalid KFX 490 metadata struct")?;
    if matches!(cover_action, CoverAction::Remove | CoverAction::Set(_)) {
        remove_struct_field(root_fields, SYM_COVER_IMAGE);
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

    let mut strip_keys: Vec<&str> = Vec::new();
    if fields.contains_key("title") {
        strip_keys.push("title");
    }
    if fields.contains_key("authors") {
        strip_keys.push("author");
    }
    if fields.contains_key("comments") {
        strip_keys.push("description");
    }
    if fields.contains_key("publisher") {
        strip_keys.push("publisher");
    }
    if fields.contains_key("pubdate") {
        strip_keys.push("issue_date");
    }
    if fields.contains_key("languages") {
        strip_keys.push("languages");
        strip_keys.push("language");
    }
    if asin_update.is_some() {
        strip_keys.push("ASIN");
        strip_keys.push("content_id");
    }
    if matches!(cover_action, CoverAction::Set(_) | CoverAction::Remove) {
        strip_keys.push("cover_image");
    }
    strip_keys_from_other_groups(groups, group_idx, &strip_keys);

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
        let first_lang = first_kfx_language(languages);
        set_single_kv(pairs, key_sym, val_sym, "languages", None);
        set_single_kv(
            pairs,
            key_sym,
            val_sym,
            "language",
            first_lang.map(IonValue::String),
        );
    }
    if let Some(asin_opt) = asin_update {
        let val = asin_opt.map(|asin| IonValue::String(asin.to_owned()));
        set_single_kv(pairs, key_sym, val_sym, "ASIN", val.clone());
        set_single_kv(pairs, key_sym, val_sym, "content_id", val);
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
    asin_update: Option<Option<&str>>,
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
    const LEGACY_KEYS: &[u64] = &[10, 153, 154, 222, 224, 232, SYM_COVER_IMAGE];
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
        if let Some(code) = first_kfx_language(languages) {
            set_struct_field(sf, 10, IonValue::String(code));
        } else {
            remove_struct_field(sf, 10);
        }
    }
    if let Some(asin_opt) = asin_update {
        if let Some(asin) = asin_opt {
            set_struct_field(sf, 224, IonValue::String(asin.to_owned()));
        } else {
            remove_struct_field(sf, 224);
        }
    }
    match cover_action {
        CoverAction::Keep => {}
        CoverAction::Set(CoverRef::Name(name)) => {
            set_struct_field(sf, SYM_COVER_IMAGE, IonValue::String(name.clone()));
        }
        CoverAction::Set(CoverRef::Symbol(sym)) => {
            set_struct_field(sf, SYM_COVER_IMAGE, IonValue::Symbol(u64::from(*sym)));
        }
        CoverAction::Remove => {
            remove_struct_field(sf, SYM_COVER_IMAGE);
        }
    }
    let new_body = encode_stream(&vals);
    ent.raw = wrap_enty(hdr, &new_body);
    Ok(())
}

fn first_kfx_language(languages: &str) -> Option<String> {
    crate::metadata::split_comma_tags(languages).find_map(|raw| {
        let code = crate::languages::bcp47(raw)?;
        let primary = code.split('-').next().unwrap_or(&code);
        (!primary.eq_ignore_ascii_case("und")).then_some(code)
    })
}

/// Losslessly edit bibliographic metadata and cover image inside a DRM-free KFX container.
pub(crate) fn edit(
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

    let asin_update: Option<Option<String>> = if let Some(ids) = fields.get("identifiers") {
        let pairs = crate::edit::split_identifier_pairs(ids)?;
        if pairs.is_empty() {
            Some(None)
        } else {
            let mut found: Option<String> = None;
            let mut saw_asin_key = false;
            for (kind, val) in pairs {
                if !matches!(kind.as_str(), "mobi-asin" | "asin" | "amazon") {
                    continue;
                }
                saw_asin_key = true;
                let trimmed = val.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if kind == "mobi-asin" || found.is_none() {
                    found = Some(trimmed.to_owned());
                }
            }
            saw_asin_key.then_some(found)
        }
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
                    ext_fields.push((SYM_RESOURCE_WIDTH, IonValue::Int(i64::from(w))));
                    ext_fields.push((SYM_RESOURCE_HEIGHT, IonValue::Int(i64::from(h))));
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
        apply_fields_to_490(
            payload_val,
            fields,
            asin_update.as_ref().map(|o| o.as_deref()),
            &cover_action,
        )?;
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
        apply_fields_to_490(
            &mut val,
            fields,
            asin_update.as_ref().map(|o| o.as_deref()),
            &cover_action,
        )?;
        let body = encode_stream(&[val]);
        container.entities.push(EditableEntity {
            entity_id: SYM_NULL_EID,
            type_id: 490,
            raw: wrap_enty(&ENTY_PREAMBLE, &body),
        });
    }

    for ent in &mut container.entities {
        if ent.type_id == 258 {
            sync_legacy_258(
                ent,
                fields,
                asin_update.as_ref().map(|o| o.as_deref()),
                &cover_action,
            )?;
        }
    }

    let out = container.serialize()?;
    crate::metadata::save_edited(path, |file| file.write_all(&out).map_err(|e| e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::{Cursor, ION_BVM, METADATA_LIMIT, date, normalize_issue_date, read_directory};

    #[test]
    fn directory_requires_complete_records_and_respects_legacy_terminators() {
        let mut bytes = [0; 46];
        bytes[42..].copy_from_slice(&ION_BVM);
        let mut file = Cursor::new(bytes);
        let legacy = read_directory(&mut file, 46, 46, None).unwrap();
        assert_eq!(legacy, [(0, 0, 46, 0)]);
        assert_eq!(
            read_directory(&mut file, 46, 46, Some((18, 24))).unwrap(),
            legacy
        );
        for size in [1, 23, 25, 28] {
            assert!(read_directory(&mut file, 46, 46, Some((18, size))).is_err());
        }
        assert!(
            read_directory(
                &mut file,
                18 + METADATA_LIMIT + 24,
                18 + METADATA_LIMIT + 24,
                None,
            )
            .is_err()
        );
        assert!(
            read_directory(
                &mut file,
                46,
                18 + METADATA_LIMIT + 24,
                Some((18, METADATA_LIMIT + 24)),
            )
            .is_err()
        );
    }

    #[test]
    fn date_parses_naive_timestamps_directly_in_utc() {
        assert_eq!(
            date("2024-06-15").as_deref(),
            Some("2024-06-15T00:00:00+00:00")
        );
        assert_eq!(
            date("2024-06-15T12:30:00").as_deref(),
            Some("2024-06-15T12:30:00+00:00")
        );
        assert_eq!(
            date("2024-06-01").as_deref(),
            Some("2024-06-02T00:00:00+00:00")
        );
        assert_eq!(
            date("2024-06-30").as_deref(),
            Some("2024-06-29T00:00:00+00:00")
        );
        assert_eq!(
            date("2024-06").as_deref(),
            Some("2024-06-15T00:00:00+00:00")
        );
        let year_only = date("2024").unwrap();
        assert!(
            year_only.starts_with("2024-") && year_only.ends_with("-15T00:00:00+00:00"),
            "unexpected year-only date: {year_only}"
        );
    }

    #[test]
    fn normalize_issue_date_filters_undefined_sentinels_and_preserves_real_dates() {
        for sentinel in [
            "",
            "None",
            "none",
            "0100-12-31T18:00:00-06:00",
            "0100-12-31 18:00:00-06:00",
            "0100-12-31 18:00:00-0600",
            "0100-12-31 18:00",
            "0100-12-31T18:00",
            "0100-12-31",
            "0101-01-01",
            "0101-01-01T00:00:00Z",
            "0101-01-01 00:00:00+00:00",
            "0100-12",
            "0100",
            "0101",
        ] {
            assert_eq!(normalize_issue_date(sentinel), None, "input={sentinel:?}");
        }
        assert_eq!(
            normalize_issue_date("1965-08-01T00:00:00Z"),
            Some("1965-08-01".into())
        );
        assert_eq!(
            normalize_issue_date("2024-05-01"),
            Some("2024-05-01".into())
        );
        assert_eq!(
            normalize_issue_date("2024-05-01 14:30:00+00:00"),
            Some("2024-05-01".into())
        );
        assert_eq!(
            normalize_issue_date("2024-05-01 14:30"),
            Some("2024-05-01".into())
        );
        assert_eq!(normalize_issue_date("2024-05"), Some("2024-05".into()));
        assert_eq!(normalize_issue_date("2024"), Some("2024".into()));
    }

    fn tiny_jpeg(r: u8, g: u8, b: u8, w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(w, h, image::Rgb([r, g, b]));
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
        out.into_inner()
    }

    #[test]
    fn legacy_258_cover_uses_yj_symbol_424_not_422() {
        use super::{
            BTreeMap, ContainerLayout, ENTY_PREAMBLE, EditableContainer, EditableEntity, IonValue,
            SYM_COVER_IMAGE, SYM_NULL_EID, SYM_RESOURCE_HEIGHT, SYM_RESOURCE_WIDTH,
            YJ_MAX_SYMBOL_ID, decode_stream, edit, encode_stream, read, split_enty, wrap_enty,
        };

        let cover_a = tiny_jpeg(220, 20, 20, 4, 6);
        let body_img = tiny_jpeg(20, 220, 20, 2, 2);
        let cover_b = tiny_jpeg(20, 20, 220, 8, 10);

        let sym_base = YJ_MAX_SYMBOL_ID as u32;
        let sym_body_rsrc = sym_base + 1;
        let sym_cover_ext = sym_base + 2;
        let sym_cover_rsrc = sym_base + 3;
        let doc_symbols = vec![
            "rsrc_body".to_owned(),
            "e_cover".to_owned(),
            "rsrc_cover".to_owned(),
        ];

        // Build an Ion KFX container with legacy $258 metadata (using $424 cover_image)
        // plus an earlier body raw media entity so cover lookup must follow $424 -> $164 -> $417.
        let meta_258 = encode_stream(&[IonValue::Struct(vec![
            (153, IonValue::String("Legacy Cover Book".into())),
            (222, IonValue::String("Ada Lovelace".into())),
            (SYM_COVER_IMAGE, IonValue::String("e_cover".into())),
        ])]);
        let ext_164 = encode_stream(&[IonValue::Struct(vec![
            (161, IonValue::Symbol(285)),
            (162, IonValue::String("image/jpeg".into())),
            (165, IonValue::String("rsrc_cover".into())),
            (175, IonValue::Symbol(u64::from(sym_cover_ext))),
            (SYM_RESOURCE_WIDTH, IonValue::Int(4)),
            (SYM_RESOURCE_HEIGHT, IonValue::Int(6)),
        ])]);
        let container_info = IonValue::Struct(vec![
            (409, IonValue::String("LEGACY258TEST".into())),
            (412, IonValue::Int(4096)),
            (411, IonValue::Int(0)),
        ]);
        let c = EditableContainer {
            version: 2,
            doc_symbols,
            local_sym_base: YJ_MAX_SYMBOL_ID,
            doc_symbols_modified: true,
            layout: ContainerLayout::Ion {
                info_val: container_info,
                has_index_fields: true,
                doc_symbols_raw: None,
                doc_symbols_val: None,
                fcap_raw: None,
                trailer: Vec::new(),
            },
            entities: vec![
                EditableEntity {
                    entity_id: SYM_NULL_EID,
                    type_id: 258,
                    raw: wrap_enty(&ENTY_PREAMBLE, &meta_258),
                },
                EditableEntity {
                    entity_id: sym_body_rsrc,
                    type_id: 417,
                    raw: wrap_enty(&ENTY_PREAMBLE, &body_img),
                },
                EditableEntity {
                    entity_id: sym_cover_ext,
                    type_id: 164,
                    raw: wrap_enty(&ENTY_PREAMBLE, &ext_164),
                },
                EditableEntity {
                    entity_id: sym_cover_rsrc,
                    type_id: 417,
                    raw: wrap_enty(&ENTY_PREAMBLE, &cover_a),
                },
            ],
        };
        let bytes = c.serialize().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy258.kfx");
        std::fs::write(&path, &bytes).unwrap();

        // 1. Read: resolves $258 field $424 ("e_cover") -> cover_a (not body_img).
        let before = read(&path).unwrap();
        assert_eq!(before.title, "Legacy Cover Book");
        assert_eq!(before.cover.as_deref(), Some(cover_a.as_slice()));

        // 2. Edit: replace cover image; updates $417 in place and updates $164 $422/$423 dimensions.
        edit(&path, &BTreeMap::new(), Some(Some(&cover_b))).unwrap();
        let after_replace = read(&path).unwrap();
        assert_eq!(after_replace.cover.as_deref(), Some(cover_b.as_slice()));
        let parsed = EditableContainer::parse(&std::fs::read(&path).unwrap()).unwrap();
        let ent_164 = parsed.entities.iter().find(|e| e.type_id == 164).unwrap();
        let (_, body_164) = split_enty(&ent_164.raw).unwrap();
        let vals_164 = decode_stream(body_164).unwrap();
        assert_eq!(
            vals_164[0].get_field(SYM_RESOURCE_WIDTH),
            Some(&IonValue::Int(8))
        );
        assert_eq!(
            vals_164[0].get_field(SYM_RESOURCE_HEIGHT),
            Some(&IonValue::Int(10))
        );
        let ent_258 = parsed.entities.iter().find(|e| e.type_id == 258).unwrap();
        let (_, body_258) = split_enty(&ent_258.raw).unwrap();
        let vals_258 = decode_stream(body_258).unwrap();
        assert!(vals_258[0].get_field(SYM_RESOURCE_WIDTH).is_none());
        assert_eq!(
            vals_258[0].get_field(SYM_COVER_IMAGE),
            Some(&IonValue::String("e_cover".into()))
        );

        // 3. Remove: clears $424 from $258 (and $490) so read() sees no cover, then re-add works.
        edit(&path, &BTreeMap::new(), Some(None)).unwrap();
        let after_remove = read(&path).unwrap();
        assert!(after_remove.cover.is_none());
        let parsed_rm = EditableContainer::parse(&std::fs::read(&path).unwrap()).unwrap();
        let ent_258_rm = parsed_rm
            .entities
            .iter()
            .find(|e| e.type_id == 258)
            .unwrap();
        let (_, body_258_rm) = split_enty(&ent_258_rm.raw).unwrap();
        let vals_258_rm = decode_stream(body_258_rm).unwrap();
        assert!(vals_258_rm[0].get_field(SYM_COVER_IMAGE).is_none());
        assert!(vals_258_rm[0].get_field(SYM_RESOURCE_WIDTH).is_none());

        // 4. Re-set cover after removal writes $424 on $258 (never $422).
        edit(&path, &BTreeMap::new(), Some(Some(&cover_a))).unwrap();
        let after_readd = read(&path).unwrap();
        assert_eq!(after_readd.cover.as_deref(), Some(cover_a.as_slice()));
        let parsed_re = EditableContainer::parse(&std::fs::read(&path).unwrap()).unwrap();
        let ent_258_re = parsed_re
            .entities
            .iter()
            .find(|e| e.type_id == 258)
            .unwrap();
        let (_, body_258_re) = split_enty(&ent_258_re.raw).unwrap();
        let vals_258_re = decode_stream(body_258_re).unwrap();
        assert!(vals_258_re[0].get_field(SYM_COVER_IMAGE).is_some());
        assert!(vals_258_re[0].get_field(SYM_RESOURCE_WIDTH).is_none());
    }

    #[test]
    fn legacy_258_fallback_author_filtering_and_on_reader_canonical_root() {
        use super::{
            ContainerLayout, DRMION, ENTY_PREAMBLE, EditableContainer, EditableEntity, IonValue,
            SYM_COVER_IMAGE, SYM_NULL_EID, YJ_MAX_SYMBOL_ID, encode_stream, on_reader, read,
            wrap_enty,
        };

        let cover_490 = tiny_jpeg(210, 30, 30, 4, 6);
        let cover_258 = tiny_jpeg(30, 30, 210, 6, 4);
        let sym_base = YJ_MAX_SYMBOL_ID as u32;
        let sym_490 = sym_base + 1;
        let sym_258 = sym_base + 2;

        let build_container = |entities: Vec<EditableEntity>| -> Vec<u8> {
            EditableContainer {
                version: 2,
                doc_symbols: vec!["rsrc_490".into(), "rsrc_258".into()],
                local_sym_base: YJ_MAX_SYMBOL_ID,
                doc_symbols_modified: true,
                layout: ContainerLayout::Ion {
                    info_val: IonValue::Struct(vec![
                        (409, IonValue::String("FALLBACK258".into())),
                        (412, IonValue::Int(4096)),
                        (411, IonValue::Int(0)),
                    ]),
                    has_index_fields: true,
                    doc_symbols_raw: None,
                    doc_symbols_val: None,
                    fcap_raw: None,
                    trailer: Vec::new(),
                },
                entities,
            }
            .serialize()
            .unwrap()
        };

        let dir = tempfile::tempdir().unwrap();

        // 1. 490 cover_sym_id wins over 258's symbol cover; 258 publisher survives both a
        //    trailing non-bib Ion value in the same entity and a later reading_orders-only 258;
        //    empty/whitespace author entries are skipped and inverted authors populate author_sort.
        let ent_490 = encode_stream(&[IonValue::Struct(vec![
            (SYM_COVER_IMAGE, IonValue::Symbol(u64::from(sym_490))),
            (
                491,
                IonValue::List(vec![IonValue::Struct(vec![
                    (495, IonValue::String("kindle_title_metadata".into())),
                    (
                        258,
                        IonValue::List(vec![
                            IonValue::Struct(vec![
                                (492, IonValue::String("title".into())),
                                (307, IonValue::String("490 Wins".into())),
                            ]),
                            IonValue::Struct(vec![
                                (492, IonValue::String("author".into())),
                                (307, IonValue::String("   ".into())),
                            ]),
                            IonValue::Struct(vec![
                                (492, IonValue::String("author".into())),
                                (307, IonValue::String("  Doe, Jane  ".into())),
                            ]),
                            IonValue::Struct(vec![
                                (492, IonValue::String("author".into())),
                                (307, IonValue::String("Doe, Jane".into())),
                            ]),
                            IonValue::Struct(vec![
                                (492, IonValue::String("author".into())),
                                (307, IonValue::String("Smith, John".into())),
                            ]),
                        ]),
                    ),
                ])]),
            ),
        ])]);
        let ent_258_legacy = encode_stream(&[
            IonValue::Struct(vec![
                (153, IonValue::String("Legacy Title".into())),
                (232, IonValue::String("Legacy Press".into())),
                (SYM_COVER_IMAGE, IonValue::Symbol(u64::from(sym_258))),
            ]),
            IonValue::Struct(vec![(169, IonValue::List(Vec::new()))]),
        ]);
        let ent_258_modern =
            encode_stream(&[IonValue::Struct(vec![(169, IonValue::List(Vec::new()))])]);
        let p1 = dir.path().join("precedence.kfx");
        std::fs::write(
            &p1,
            build_container(vec![
                EditableEntity {
                    entity_id: SYM_NULL_EID,
                    type_id: 490,
                    raw: wrap_enty(&ENTY_PREAMBLE, &ent_490),
                },
                EditableEntity {
                    entity_id: SYM_NULL_EID,
                    type_id: 258,
                    raw: wrap_enty(&ENTY_PREAMBLE, &ent_258_legacy),
                },
                EditableEntity {
                    entity_id: SYM_NULL_EID,
                    type_id: 258,
                    raw: wrap_enty(&ENTY_PREAMBLE, &ent_258_modern),
                },
                EditableEntity {
                    entity_id: sym_490,
                    type_id: 417,
                    raw: wrap_enty(&ENTY_PREAMBLE, &cover_490),
                },
                EditableEntity {
                    entity_id: sym_258,
                    type_id: 417,
                    raw: wrap_enty(&ENTY_PREAMBLE, &cover_258),
                },
            ]),
        )
        .unwrap();
        let m1 = read(&p1).unwrap();
        assert_eq!(m1.title, "490 Wins");
        assert_eq!(m1.publisher.as_deref(), Some("Legacy Press"));
        assert_eq!(m1.authors.len(), 2);
        assert_eq!(m1.author_sort.as_deref(), Some("Doe, Jane & Smith, John"));
        assert_eq!(m1.cover.as_deref(), Some(cover_490.as_slice()));

        // 2. Without 490 cover, 258's symbol cover is merged via fallback_cover_sym_id.
        let p2 = dir.path().join("fallback_sym.kfx");
        std::fs::write(
            &p2,
            build_container(vec![
                EditableEntity {
                    entity_id: SYM_NULL_EID,
                    type_id: 258,
                    raw: wrap_enty(&ENTY_PREAMBLE, &ent_258_legacy),
                },
                EditableEntity {
                    entity_id: SYM_NULL_EID,
                    type_id: 258,
                    raw: wrap_enty(&ENTY_PREAMBLE, &ent_258_modern),
                },
                EditableEntity {
                    entity_id: sym_258,
                    type_id: 417,
                    raw: wrap_enty(&ENTY_PREAMBLE, &cover_258),
                },
            ]),
        )
        .unwrap();
        let m2 = read(&p2).unwrap();
        assert_eq!(m2.title, "Legacy Title");
        assert_eq!(m2.cover.as_deref(), Some(cover_258.as_slice()));

        // 3. When 490 sets cover_image by string, 258's fallback_cover_sym_id is NOT merged.
        let ent_490_str_cov = encode_stream(&[IonValue::Struct(vec![(
            SYM_COVER_IMAGE,
            IonValue::String("missing_cover".into()),
        )])]);
        let p3 = dir.path().join("str_cover_blocks_fallback.kfx");
        std::fs::write(
            &p3,
            build_container(vec![
                EditableEntity {
                    entity_id: SYM_NULL_EID,
                    type_id: 490,
                    raw: wrap_enty(&ENTY_PREAMBLE, &ent_490_str_cov),
                },
                EditableEntity {
                    entity_id: SYM_NULL_EID,
                    type_id: 258,
                    raw: wrap_enty(&ENTY_PREAMBLE, &ent_258_legacy),
                },
                EditableEntity {
                    entity_id: sym_258,
                    type_id: 417,
                    raw: wrap_enty(&ENTY_PREAMBLE, &cover_258),
                },
            ]),
        )
        .unwrap();
        assert!(read(&p3).unwrap().cover.is_none());

        // 4. on_reader canonicalizes root before checking sidecar containment.
        let reader_root = dir.path().join("reader");
        let sub = reader_root.join("sub");
        let assets = reader_root.join("book.sdr/assets");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&assets).unwrap();
        let drm_book = reader_root.join("book.kfx");
        let mut drm_bytes = DRMION.to_vec();
        drm_bytes.extend_from_slice(b"encrypted");
        std::fs::write(&drm_book, drm_bytes).unwrap();
        std::fs::copy(&p2, assets.join("metadata.kfx")).unwrap();
        let non_canonical_root = sub.join("..");
        let sidecar_meta = on_reader(&drm_book, &non_canonical_root);
        assert_eq!(sidecar_meta.title, "Legacy Title");
    }

    #[test]
    fn edit_identifiers_empty_json_clears_asin_while_empty_isbn_preserves_it() {
        use super::{
            ContainerLayout, ENTY_PREAMBLE, EditableContainer, EditableEntity, IonValue,
            SYM_NULL_EID, YJ_MAX_SYMBOL_ID, decode_stream, edit, encode_stream, read, split_enty,
            wrap_enty,
        };
        use std::collections::BTreeMap;

        let ent_490 = encode_stream(&[IonValue::Struct(vec![(
            491,
            IonValue::List(vec![IonValue::Struct(vec![
                (495, IonValue::String("kindle_title_metadata".into())),
                (
                    258,
                    IonValue::List(vec![
                        IonValue::Struct(vec![
                            (492, IonValue::String("title".into())),
                            (307, IonValue::String("KFX IDs".into())),
                        ]),
                        IonValue::Struct(vec![
                            (492, IonValue::String("ASIN".into())),
                            (307, IonValue::String("B00KFX1234".into())),
                        ]),
                        IonValue::Struct(vec![
                            (492, IonValue::String("content_id".into())),
                            (307, IonValue::String("B00KFX1234".into())),
                        ]),
                    ]),
                ),
            ])]),
        )])]);
        let bytes = EditableContainer {
            version: 2,
            doc_symbols: Vec::new(),
            local_sym_base: YJ_MAX_SYMBOL_ID,
            doc_symbols_modified: false,
            layout: ContainerLayout::Ion {
                info_val: IonValue::Struct(vec![
                    (409, IonValue::String("KFXIDTEST".into())),
                    (412, IonValue::Int(4096)),
                    (411, IonValue::Int(0)),
                ]),
                has_index_fields: true,
                doc_symbols_raw: None,
                doc_symbols_val: None,
                fcap_raw: None,
                trailer: Vec::new(),
            },
            entities: vec![EditableEntity {
                entity_id: SYM_NULL_EID,
                type_id: 490,
                raw: wrap_enty(&ENTY_PREAMBLE, &ent_490),
            }],
        }
        .serialize()
        .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ids.kfx");
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(
            read(&path)
                .unwrap()
                .identifiers
                .get("mobi-asin")
                .map(String::as_str),
            Some("B00KFX1234")
        );

        // "isbn:" parses to 1 pair and preserves existing ASIN / content_id.
        edit(
            &path,
            &BTreeMap::from([("identifiers".into(), "isbn:".into())]),
            None,
        )
        .unwrap();
        assert_eq!(
            read(&path)
                .unwrap()
                .identifiers
                .get("mobi-asin")
                .map(String::as_str),
            Some("B00KFX1234")
        );

        // "{}" parses to 0 pairs and clears both ASIN and content_id.
        edit(
            &path,
            &BTreeMap::from([("identifiers".into(), "{}".into())]),
            None,
        )
        .unwrap();
        assert!(!read(&path).unwrap().identifiers.contains_key("mobi-asin"));
        let parsed = EditableContainer::parse(&std::fs::read(&path).unwrap()).unwrap();
        let ent = parsed.entities.iter().find(|e| e.type_id == 490).unwrap();
        let (_, body) = split_enty(&ent.raw).unwrap();
        let vals = decode_stream(body).unwrap();
        let kvs = match vals[0].get_field(491) {
            Some(IonValue::List(cats)) => match cats[0].get_field(258) {
                Some(IonValue::List(kvs)) => kvs,
                _ => panic!("missing kvs"),
            },
            _ => panic!("missing categories"),
        };
        assert!(!kvs.iter().any(|kv| matches!(
            kv.get_field(492),
            Some(IonValue::String(k)) if k == "ASIN" || k == "content_id"
        )));
    }

    #[test]
    fn ion_preserves_float_timestamp_clob_sexp_i64_min_and_skips_nop_pads() {
        use crate::kfx_ion::{ION_BVM, IonValue, decode_stream, encode_stream};
        // Construct a valid Ion 1.0 stream containing:
        // - 1-byte NOP pad 0x00 (must be skipped, NOT emitted as 0x0F null)
        // - Struct with Float (0x48), Timestamp (0x63), Clob (0x92), SExp (0xC2),
        //   typed null (0x4F = null.float), and i64::MIN (0x38 0x8000000000000000)
        let mut raw = Vec::new();
        raw.extend_from_slice(&ION_BVM);
        raw.push(0x00); // 1-byte NOP pad
        let mut body = Vec::new();
        // Field 10: Float64 1.0 (0x48 + IEEE-754 1.0)
        body.push(0x8A);
        body.push(0x48);
        body.extend_from_slice(&1.0f64.to_be_bytes());
        // Field 11: Timestamp 2024T (0x63 + offset 0x80 + year 2024 = 0x0F 0xE8)
        body.push(0x8B);
        body.extend_from_slice(&[0x63, 0x80, 0x0F, 0xE8]);
        // Field 12: Clob "hi" (0x92 + "hi")
        body.push(0x8C);
        body.extend_from_slice(&[0x92, b'h', b'i']);
        // Field 13: SExp (1) (0xC2 + 0x21 0x01)
        body.push(0x8D);
        body.extend_from_slice(&[0xC2, 0x21, 0x01]);
        // Field 14: null.float (0x4F)
        body.push(0x8E);
        body.push(0x4F);
        // Field 15: i64::MIN (0x38 + 0x8000000000000000)
        body.push(0x8F);
        body.push(0x38);
        body.extend_from_slice(&(i64::MIN.unsigned_abs()).to_be_bytes());

        raw.push(0xDE);
        raw.push((body.len() as u8) | 0x80);
        raw.extend_from_slice(&body);

        let vals = decode_stream(&raw).unwrap();
        assert_eq!(vals.len(), 1, "1-byte NOP pad must be skipped");
        let reencoded = encode_stream(&vals);
        let roundtripped = decode_stream(&reencoded).unwrap();
        assert_eq!(vals, roundtripped);
        let fields = vals[0].as_struct().unwrap();
        assert!(matches!(&fields[0].1, IonValue::Raw(b) if b[0] == 0x48));
        assert!(matches!(&fields[1].1, IonValue::Raw(b) if b[0] == 0x63));
        assert!(matches!(&fields[2].1, IonValue::Raw(b) if b[0] == 0x92));
        assert!(matches!(&fields[3].1, IonValue::Raw(b) if b == &[0xC2, 0x21, 0x01]));
        assert!(matches!(&fields[4].1, IonValue::Raw(b) if b == &[0x4F]));
        assert_eq!(fields[5].1, IonValue::Int(i64::MIN));
    }

    #[test]
    fn normalize_cover_image_applies_exif_orientation_to_jpeg_and_webp() {
        let mut raw_img = image::RgbImage::new(12, 6);
        for y in 0..6 {
            for x in 0..12 {
                raw_img.put_pixel(
                    x,
                    y,
                    if x < 6 {
                        image::Rgb([220, 20, 20])
                    } else {
                        image::Rgb([20, 20, 220])
                    },
                );
            }
        }
        // Minimal little-endian TIFF EXIF chunk with Orientation = 6 (90° CW).
        let tiff_exif: Vec<u8> = vec![
            b'I', b'I', 0x2a, 0x00, 0x08, 0x00, 0x00, 0x00, 0x01, 0x00, 0x12, 0x01, 0x03, 0x00,
            0x01, 0x00, 0x00, 0x00, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];

        // 1. Rotated 12x6 JPEG keeps original bytes and reports oriented (6, 12) dims.
        let plain_jpg =
            crate::cover::encode_jpeg(&image::DynamicImage::ImageRgb8(raw_img.clone()), 95)
                .unwrap();
        let mut app1_payload = b"Exif\0\0".to_vec();
        app1_payload.extend_from_slice(&tiff_exif);
        let seg_len = (app1_payload.len() + 2) as u16;
        let mut rotated_jpg = Vec::new();
        rotated_jpg.extend_from_slice(&plain_jpg[..2]);
        rotated_jpg.extend_from_slice(&[0xFF, 0xE1]);
        rotated_jpg.extend_from_slice(&seg_len.to_be_bytes());
        rotated_jpg.extend_from_slice(&app1_payload);
        rotated_jpg.extend_from_slice(&plain_jpg[2..]);

        let (jpg_out, jpg_mime, jpg_sym, jpg_w, jpg_h) =
            super::normalize_cover_image(&rotated_jpg).unwrap();
        assert_eq!(jpg_out, rotated_jpg);
        assert_eq!(jpg_mime, "image/jpeg");
        assert_eq!(jpg_sym, 285);
        assert_eq!((jpg_w, jpg_h), (6, 12));

        // 2. Rotated 12x6 WebP with EXIF Orientation=6 transcodes to upright (6, 12) JPEG.
        let mut plain_webp = Vec::new();
        image::DynamicImage::ImageRgb8(raw_img)
            .write_to(
                &mut std::io::Cursor::new(&mut plain_webp),
                image::ImageFormat::WebP,
            )
            .unwrap();
        // Wrap the VP8L/VP8 chunk from `plain_webp[12..]` in an extended WebP (`VP8X` + `EXIF`).
        let mut body = Vec::new();
        body.extend_from_slice(b"VP8X");
        body.extend_from_slice(&10u32.to_le_bytes());
        body.extend_from_slice(&[0x08, 0x00, 0x00, 0x00]); // EXIF flag (bit 3)
        // Canvas width - 1 = 11 (24-bit LE), height - 1 = 5 (24-bit LE)
        body.extend_from_slice(&[11, 0, 0, 5, 0, 0]);
        body.extend_from_slice(&plain_webp[12..]);
        if !body.len().is_multiple_of(2) {
            body.push(0);
        }
        body.extend_from_slice(b"EXIF");
        body.extend_from_slice(&(tiff_exif.len() as u32).to_le_bytes());
        body.extend_from_slice(&tiff_exif);
        let mut rotated_webp = Vec::new();
        rotated_webp.extend_from_slice(b"RIFF");
        rotated_webp.extend_from_slice(&((4 + body.len()) as u32).to_le_bytes());
        rotated_webp.extend_from_slice(b"WEBP");
        rotated_webp.extend_from_slice(&body);

        let (webp_jpg, webp_mime, webp_sym, webp_w, webp_h) =
            super::normalize_cover_image(&rotated_webp).unwrap();
        assert_eq!(webp_mime, "image/jpeg");
        assert_eq!(webp_sym, 285);
        assert_eq!((webp_w, webp_h), (6, 12));
        let decoded = image::load_from_memory(&webp_jpg).unwrap().to_rgb8();
        assert_eq!(decoded.dimensions(), (6, 12));
        // Left half (red) rotated 90° CW becomes the top half; right half (blue) becomes bottom.
        let top = decoded.get_pixel(3, 1).0;
        let bottom = decoded.get_pixel(3, 10).0;
        assert!(top[0] > 180 && top[2] < 60, "expected red top, got {top:?}");
        assert!(
            bottom[2] > 180 && bottom[0] < 60,
            "expected blue bottom, got {bottom:?}"
        );
    }

    #[test]
    fn kfx_v1_container_without_413_414_and_legacy_258_asin_and_authors_roundtrip() {
        use super::{
            ContainerLayout, DRMION, ENTY_PREAMBLE, EditableContainer, EditableEntity, IonValue,
            SYM_NULL_EID, YJ_MAX_SYMBOL_ID, edit, encode_stream, on_reader, read, wrap_enty,
        };
        use std::collections::BTreeMap;

        // Build a raw KFX v1 container: version=1, 24-byte directory at 18 terminated by
        // Ion container_info {409, 411, 412} WITHOUT fields 413/414.
        let ent_258_body = encode_stream(&[IonValue::Struct(vec![
            (153, IonValue::String("KFX V1 Book".into())),
            (222, IonValue::String("Alice & Bob".into())),
            (224, IonValue::String("B00LEGACY1".into())),
        ])]);
        let ent_258_raw = wrap_enty(&ENTY_PREAMBLE, &ent_258_body);
        let info_bytes = encode_stream(&[IonValue::Struct(vec![
            (409, IonValue::String("KFXV1TEST".into())),
            (411, IonValue::Int(0)),
            (412, IonValue::Int(4096)),
        ])]);
        let info_off = 18u32 + 24u32;
        let header_len = info_off + info_bytes.len() as u32;
        let mut raw_v1 = Vec::new();
        raw_v1.extend_from_slice(b"CONT");
        raw_v1.extend_from_slice(&1u16.to_le_bytes());
        raw_v1.extend_from_slice(&header_len.to_le_bytes());
        raw_v1.extend_from_slice(&info_off.to_le_bytes());
        raw_v1.extend_from_slice(&(info_bytes.len() as u32).to_le_bytes());
        raw_v1.extend_from_slice(&SYM_NULL_EID.to_le_bytes());
        raw_v1.extend_from_slice(&258u32.to_le_bytes());
        raw_v1.extend_from_slice(&0u64.to_le_bytes());
        raw_v1.extend_from_slice(&(ent_258_raw.len() as u64).to_le_bytes());
        raw_v1.extend_from_slice(&info_bytes);
        raw_v1.extend_from_slice(&ent_258_raw);

        let dir = tempfile::tempdir().unwrap();
        let v1_path = dir.path().join("v1.kfx");
        std::fs::write(&v1_path, &raw_v1).unwrap();

        // 1. Read extracts legacy 258 split authors and ASIN (field 224).
        let before = read(&v1_path).unwrap();
        assert_eq!(before.title, "KFX V1 Book");
        assert_eq!(before.authors, vec!["Alice", "Bob"]);
        assert_eq!(
            before.identifiers.get("mobi-asin").map(String::as_str),
            Some("B00LEGACY1")
        );

        // 2. Edit metadata + add cover on KFX v1 preserves v1 layout (no 413/414) and roundtrips.
        let cov = tiny_jpeg(180, 40, 40, 6, 8);
        edit(
            &v1_path,
            &BTreeMap::from([
                ("title".into(), "Edited V1".into()),
                ("authors".into(), "Carol & Dave".into()),
                ("identifiers".into(), "{}".into()),
            ]),
            Some(Some(&cov)),
        )
        .unwrap();
        let after_bytes = std::fs::read(&v1_path).unwrap();
        let parsed = EditableContainer::parse(&after_bytes).unwrap();
        assert_eq!(parsed.version, 1);
        match &parsed.layout {
            ContainerLayout::Ion {
                info_val,
                has_index_fields,
                ..
            } => {
                assert!(!has_index_fields);
                assert!(info_val.get_field(413).is_none());
                assert!(info_val.get_field(414).is_none());
            }
            ContainerLayout::Legacy { .. } => panic!("expected Ion v1 layout"),
        }
        let after = read(&v1_path).unwrap();
        assert_eq!(after.title, "Edited V1");
        assert_eq!(after.authors, vec!["Carol", "Dave"]);
        assert!(
            !after.identifiers.contains_key("mobi-asin"),
            "clearing identifiers must also clear legacy 258 field 224"
        );
        assert_eq!(after.cover.as_deref(), Some(cov.as_slice()));

        // Second edit on the already-edited v1 file also succeeds cleanly.
        edit(
            &v1_path,
            &BTreeMap::from([("title".into(), "Edited V1 Again".into())]),
            None,
        )
        .unwrap();
        assert_eq!(read(&v1_path).unwrap().title, "Edited V1 Again");

        // 3. Legacy 258 accepts IonValue::List for field 222 and splits "and" strings.
        let list_258 = encode_stream(&[IonValue::Struct(vec![
            (153, IonValue::String("List Authors".into())),
            (
                222,
                IonValue::List(vec![
                    IonValue::String("Doe, Jane".into()),
                    IonValue::String("Smith, John".into()),
                ]),
            ),
        ])]);
        let list_bytes = EditableContainer {
            version: 1,
            doc_symbols: Vec::new(),
            local_sym_base: YJ_MAX_SYMBOL_ID,
            doc_symbols_modified: false,
            layout: ContainerLayout::Ion {
                info_val: IonValue::Struct(vec![
                    (409, IonValue::String("LIST258".into())),
                    (411, IonValue::Int(0)),
                ]),
                has_index_fields: false,
                doc_symbols_raw: None,
                doc_symbols_val: None,
                fcap_raw: None,
                trailer: Vec::new(),
            },
            entities: vec![EditableEntity {
                entity_id: SYM_NULL_EID,
                type_id: 258,
                raw: wrap_enty(&ENTY_PREAMBLE, &list_258),
            }],
        }
        .serialize()
        .unwrap();
        let list_path = dir.path().join("list258.kfx");
        std::fs::write(&list_path, list_bytes).unwrap();
        let list_meta = read(&list_path).unwrap();
        assert_eq!(list_meta.authors, vec!["Jane Doe", "John Smith"]);

        // 4. Filename fallback splits "and" via split_authors_with_tweak.
        let drm_named = dir
            .path()
            .join("Dune - Frank Herbert and Brian Herbert.kfx");
        std::fs::write(&drm_named, DRMION).unwrap();
        let fn_meta = on_reader(&drm_named, dir.path());
        assert_eq!(fn_meta.title, "Dune");
        assert_eq!(fn_meta.authors, vec!["Frank Herbert", "Brian Herbert"]);
    }

    #[test]
    fn kfx_filters_und_language_on_read_and_write() {
        use super::{
            ContainerLayout, ENTY_PREAMBLE, EditableContainer, EditableEntity, IonValue,
            SYM_NULL_EID, YJ_MAX_SYMBOL_ID, edit, encode_stream, read, wrap_enty,
        };
        use std::collections::BTreeMap;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("und_lang.kfx");
        let ent_258 = encode_stream(&[IonValue::Struct(vec![
            (153, IonValue::String("Und Book".into())),
            (10, IonValue::String("UND".into())),
        ])]);
        let ent_490 = encode_stream(&[IonValue::Struct(vec![(
            491,
            IonValue::List(vec![IonValue::Struct(vec![
                (495, IonValue::String("kindle_title_metadata".into())),
                (
                    258,
                    IonValue::List(vec![
                        IonValue::Struct(vec![
                            (492, IonValue::String("title".into())),
                            (307, IonValue::String("Und Book".into())),
                        ]),
                        IonValue::Struct(vec![
                            (492, IonValue::String("language".into())),
                            (307, IonValue::String("und".into())),
                        ]),
                    ]),
                ),
            ])]),
        )])]);
        let bytes = EditableContainer {
            version: 1,
            doc_symbols: Vec::new(),
            local_sym_base: YJ_MAX_SYMBOL_ID,
            doc_symbols_modified: false,
            layout: ContainerLayout::Ion {
                info_val: IonValue::Struct(vec![
                    (409, IonValue::String("UNDTEST".into())),
                    (411, IonValue::Int(0)),
                ]),
                has_index_fields: false,
                doc_symbols_raw: None,
                doc_symbols_val: None,
                fcap_raw: None,
                trailer: Vec::new(),
            },
            entities: vec![
                EditableEntity {
                    entity_id: SYM_NULL_EID,
                    type_id: 258,
                    raw: wrap_enty(&ENTY_PREAMBLE, &ent_258),
                },
                EditableEntity {
                    entity_id: SYM_NULL_EID,
                    type_id: 490,
                    raw: wrap_enty(&ENTY_PREAMBLE, &ent_490),
                },
            ],
        }
        .serialize()
        .unwrap();
        std::fs::write(&path, bytes).unwrap();

        assert!(read(&path).unwrap().languages.is_empty());

        edit(
            &path,
            &BTreeMap::from([("languages".into(), "UND, fr".into())]),
            None,
        )
        .unwrap();
        assert_eq!(read(&path).unwrap().languages, vec!["fra"]);

        edit(
            &path,
            &BTreeMap::from([("languages".into(), "und".into())]),
            None,
        )
        .unwrap();
        assert!(read(&path).unwrap().languages.is_empty());
    }

    #[test]
    fn kfx_read_filters_undefined_pubdate_sentinels() {
        use super::{
            ContainerLayout, ENTY_PREAMBLE, EditableContainer, EditableEntity, IonValue,
            SYM_NULL_EID, YJ_MAX_SYMBOL_ID, encode_stream, read, wrap_enty,
        };

        for sentinel in [
            "0101-01-01T00:00:00+00:00",
            "0101-01-01",
            "0101",
            "0100-12-31T18:00:00-06:00",
        ] {
            assert_eq!(date(sentinel), None, "date({sentinel:?}) must return None");
        }
        assert_eq!(
            date("0102-01-01").as_deref(),
            Some("0102-01-02T00:00:00+00:00")
        );

        let dir = tempfile::tempdir().unwrap();
        for (name, issue_date) in [
            ("rfc3339", "0101-01-01T00:00:00+00:00"),
            ("ymd", "0101-01-01"),
        ] {
            let path = dir.path().join(format!("undef_date_{name}.kfx"));
            let ent_490 = encode_stream(&[IonValue::Struct(vec![(
                491,
                IonValue::List(vec![IonValue::Struct(vec![
                    (495, IonValue::String("kindle_title_metadata".into())),
                    (
                        258,
                        IonValue::List(vec![
                            IonValue::Struct(vec![
                                (492, IonValue::String("title".into())),
                                (307, IonValue::String("Sentinel Book".into())),
                            ]),
                            IonValue::Struct(vec![
                                (492, IonValue::String("issue_date".into())),
                                (307, IonValue::String(issue_date.into())),
                            ]),
                        ]),
                    ),
                ])]),
            )])]);
            let bytes = EditableContainer {
                version: 1,
                doc_symbols: Vec::new(),
                local_sym_base: YJ_MAX_SYMBOL_ID,
                doc_symbols_modified: false,
                layout: ContainerLayout::Ion {
                    info_val: IonValue::Struct(vec![
                        (409, IonValue::String("UNDEFDATE".into())),
                        (411, IonValue::Int(0)),
                    ]),
                    has_index_fields: false,
                    doc_symbols_raw: None,
                    doc_symbols_val: None,
                    fcap_raw: None,
                    trailer: Vec::new(),
                },
                entities: vec![EditableEntity {
                    entity_id: SYM_NULL_EID,
                    type_id: 490,
                    raw: wrap_enty(&ENTY_PREAMBLE, &ent_490),
                }],
            }
            .serialize()
            .unwrap();
            std::fs::write(&path, bytes).unwrap();
            assert_eq!(
                read(&path).unwrap().pubdate,
                None,
                "KFX read must ignore undefined issue_date {issue_date:?}"
            );
        }
        for sentinel in ["101-01-01T00:00:00Z", "101-01", "0101 00:00:00"] {
            assert_eq!(
                normalize_issue_date(sentinel),
                None,
                "KFX normalize_issue_date must reject undefined sentinel {sentinel:?}"
            );
        }
    }
}
