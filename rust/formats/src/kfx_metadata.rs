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
    if !(22..=len).contains(&header) {
        return Err("Invalid Kindle container header".into());
    }
    let mut off = 18;
    let mut result = Record::default();
    let mut fallback = BTreeMap::new();
    let mut metadata_bytes = 0u64;
    let mut image_seen = false;
    loop {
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
        let kind = u32::from_le_bytes(directory[4..8].try_into().unwrap());
        let begin = header
            .checked_add(u64::from_le_bytes(directory[8..16].try_into().unwrap()))
            .ok_or("Invalid Kindle entity offset")?;
        let size = u64::from_le_bytes(directory[16..24].try_into().unwrap());
        if size < 10 || begin.checked_add(size).is_none_or(|n| n > len) {
            return Err("Invalid Kindle entity boundary".into());
        }
        if kind != 490 && kind != 258 && !(kind == 417 && want_image && !image_seen) {
            continue;
        }
        file.seek(SeekFrom::Start(begin)).map_err(at)?;
        let mut en = [0; 10];
        file.read_exact(&mut en).map_err(at)?;
        let skip = u32::from_le_bytes(en[6..10].try_into().unwrap()) as u64;
        if &en[..4] != b"ENTY" || !(10..=size).contains(&skip) {
            return Err("Invalid Kindle metadata entity".into());
        }
        let n = size - skip;
        if kind == 417 {
            if n > IMAGE_LIMIT {
                continue;
            }
        } else {
            metadata_bytes = metadata_bytes
                .checked_add(n)
                .ok_or("Invalid Kindle metadata size")?;
            if metadata_bytes > METADATA_LIMIT {
                return Err("Kindle bibliographic metadata is too large".into());
            }
        }
        file.seek(SeekFrom::Start(begin + skip)).map_err(at)?;
        let mut data = vec![0; n as usize];
        file.read_exact(&mut data).map_err(at)?;
        if kind == 417 {
            if image::ImageReader::new(Cursor::new(&data))
                .with_guessed_format()
                .ok()
                .and_then(|r| r.into_dimensions().ok())
                .is_some()
            {
                result.image = Some(data);
                image_seen = true;
            }
            continue;
        }
        if !data.starts_with(&ION_BVM) {
            return Err("Missing Ion metadata marker".into());
        }
        let fields = decode_stream(&data)?;
        for v in fields {
            if kind == 258 {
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
            } else {
                for group in v
                    .get_field(491)
                    .and_then(|v| v.as_list())
                    .unwrap_or_default()
                {
                    for pair in group
                        .get_field(258)
                        .and_then(|v| v.as_list())
                        .unwrap_or_default()
                    {
                        if let (Some(k), Some(val)) = (
                            pair.get_field(492).and_then(|v| v.as_str()),
                            pair.get_field(307).and_then(|v| v.as_str()),
                        ) {
                            result
                                .values
                                .entry(k.to_owned())
                                .or_default()
                                .push(clean(val));
                        }
                    }
                }
            }
        }
    }
    for (k, v) in fallback {
        result.values.entry(k).or_insert(v);
    }
    Ok(result)
}

fn language(raw: &str) -> Option<String> {
    let raw = raw
        .trim()
        .split(['-', '_', '@'])
        .next()?
        .to_ascii_lowercase();
    isolang::Language::from_639_1(&raw)
        .or_else(|| isolang::Language::from_639_3(&raw))
        .or_else(|| isolang::Language::from_name_lowercase(&raw))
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
