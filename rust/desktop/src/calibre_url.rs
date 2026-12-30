//! CLI argument parsing, `file://` URI decoding, and `calibre://` deep-link handling.
use crate::Library;
use std::path::{Path, PathBuf};

fn strip_os_prefix(arg: &std::ffi::OsStr, prefix: &str) -> Option<std::ffi::OsString> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        arg.as_bytes()
            .strip_prefix(prefix.as_bytes())
            .map(|rest| std::ffi::OsStr::from_bytes(rest).to_os_string())
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        let units: Vec<u16> = arg.encode_wide().collect();
        let pref: Vec<u16> = prefix.encode_utf16().collect();
        units
            .strip_prefix(pref.as_slice())
            .map(std::ffi::OsString::from_wide)
    }
    #[cfg(not(any(unix, windows)))]
    {
        arg.to_str()
            .and_then(|s| s.strip_prefix(prefix))
            .map(std::ffi::OsString::from)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CalibreNoteItem {
    Value(String),
    Id(i64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CalibreUrlAction {
    SwitchLibrary {
        library: String,
    },
    SwitchLibraryByPath {
        path: PathBuf,
    },
    ShowBook {
        library: Option<String>,
        book_ids: Vec<i64>,
        virtual_library: Option<String>,
    },
    BookDetails {
        library: Option<String>,
        book_id: i64,
    },
    ViewBook {
        library: Option<String>,
        book_id: i64,
        format: Option<String>,
    },
    ShowNote {
        library: Option<String>,
        category: String,
        item: CalibreNoteItem,
    },
    Search {
        library: Option<String>,
        query: String,
        virtual_library: Option<String>,
    },
}

impl CalibreUrlAction {
    pub(crate) fn take_library(&mut self) -> Option<String> {
        match self {
            Self::SwitchLibrary { .. } | Self::SwitchLibraryByPath { .. } => None,
            Self::ShowBook { library, .. }
            | Self::BookDetails { library, .. }
            | Self::ViewBook { library, .. }
            | Self::ShowNote { library, .. }
            | Self::Search { library, .. } => library.take(),
        }
    }
}

pub(crate) fn is_calibre_url(raw: &str) -> bool {
    raw.get(..10)
        .is_some_and(|s| s.eq_ignore_ascii_case("calibre://"))
}

pub(crate) fn is_file_uri(raw: &str) -> bool {
    raw.get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("file://"))
}

pub(crate) fn decode_file_uri(raw: &str) -> Option<PathBuf> {
    if !is_file_uri(raw) {
        return None;
    }
    let location = raw[7..].split(['?', '#']).next()?;
    let (host, _) = location.split_once('/')?;
    if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
        return None;
    }
    let out = percent_decode_bytes(&location[host.len()..], false);
    if out.contains(&0) {
        return None;
    }
    #[cfg(windows)]
    {
        let decoded = String::from_utf8(out).ok()?;
        let trimmed = if decoded.len() >= 3
            && decoded.starts_with('/')
            && decoded.as_bytes()[1].is_ascii_alphabetic()
            && decoded.as_bytes()[2] == b':'
            && (decoded.len() == 3
                || decoded.as_bytes()[3] == b'/'
                || decoded.as_bytes()[3] == b'\\')
        {
            &decoded[1..]
        } else {
            decoded.as_str()
        };
        if trimmed.starts_with("//") || trimmed.starts_with("\\\\") {
            return None;
        }
        Some(PathBuf::from(trimmed))
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Some(PathBuf::from(std::ffi::OsString::from_vec(out)))
    }
    #[cfg(not(any(unix, windows)))]
    {
        String::from_utf8(out).ok().map(PathBuf::from)
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_bytes(raw: &str, plus_as_space: bool) -> Vec<u8> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b'+' if plus_as_space => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    out
}

fn percent_decode(raw: &str, plus_as_space: bool) -> String {
    String::from_utf8_lossy(&percent_decode_bytes(raw, plus_as_space)).into_owned()
}

fn hex_decode_utf8(hex: &str) -> Option<String> {
    let bytes = hex.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let (pairs, _) = bytes.as_chunks::<2>();
    for &[hi_b, lo_b] in pairs {
        let hi = hex_nibble(hi_b)?;
        let lo = hex_nibble(lo_b)?;
        out.push((hi << 4) | lo);
    }
    String::from_utf8(out).ok()
}

fn decode_calibre_hex_prefixed(raw: &str) -> Option<String> {
    if let Some(hex) = raw.strip_prefix("_hex_-")
        && let Some(val) = hex_decode_utf8(hex)
    {
        return Some(val);
    }
    if let Some(hex) = raw.strip_prefix("_hex_")
        && let Some(val) = hex_decode_utf8(hex)
    {
        return Some(val);
    }
    None
}

fn decode_calibre_segment(raw: &str) -> String {
    let decoded = percent_decode(raw, false);
    decode_calibre_hex_prefixed(&decoded).unwrap_or(decoded)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ResolvedVirtualLibrary {
    Clear,
    Preserve,
    Select(String),
}

fn parse_virtual_library_param(
    params: &[(String, String)],
    action: &str,
) -> std::result::Result<Option<String>, String> {
    let mut encoded: Option<String> = None;
    let mut plain: Option<String> = None;
    for (k, v) in params {
        match k.to_ascii_lowercase().as_str() {
            "encoded_virtual_library" | "evl" => {
                if v.is_empty() {
                    encoded = Some(String::new());
                } else if let Some(decoded) = hex_decode_utf8(v) {
                    encoded = Some(decoded);
                } else {
                    return Err(format!(
                        "Invalid hex-encoded virtual library in calibre://{action} URL."
                    ));
                }
            }
            "virtual_library" | "vl" if plain.is_none() => {
                plain = Some(v.clone());
            }
            _ => {}
        }
    }
    Ok(encoded.or(plain))
}

pub(crate) fn resolve_calibre_virtual_library(
    lib: &Library,
    requested: Option<&str>,
    preserve_when_absent: bool,
) -> std::result::Result<ResolvedVirtualLibrary, String> {
    match requested.map(str::trim) {
        None => Ok(if preserve_when_absent {
            ResolvedVirtualLibrary::Preserve
        } else {
            ResolvedVirtualLibrary::Clear
        }),
        Some("") | Some("-") => Ok(ResolvedVirtualLibrary::Clear),
        Some("_") => Ok(ResolvedVirtualLibrary::Preserve),
        Some(vl) => {
            let lower = vl.to_lowercase();
            lib.virtual_libraries
                .keys()
                .find(|k| k.to_lowercase() == lower)
                .cloned()
                .map(ResolvedVirtualLibrary::Select)
                .ok_or_else(|| format!("Virtual library “{vl}” was not found in this library."))
        }
    }
}

fn normalize_calibre_lib_id(raw: &str) -> Option<String> {
    let decoded = decode_calibre_segment(raw);
    let trimmed = decoded.trim();
    if trimmed.is_empty() || trimmed == "_" {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn parse_query_params(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| match part.split_once('=') {
            Some((k, v)) => (percent_decode(k, true), percent_decode(v, true)),
            None => (percent_decode(part, true), String::new()),
        })
        .collect()
}

fn parse_book_id_list(segments: &[&str]) -> std::result::Result<Vec<i64>, String> {
    let mut ids = Vec::new();
    for seg in segments {
        let decoded = percent_decode(seg, false);
        for token in decoded.split(',') {
            let trimmed = token.trim();
            if trimmed.is_empty() {
                continue;
            }
            let id = trimmed
                .parse::<i64>()
                .map_err(|_| format!("Invalid book id “{trimmed}” in calibre:// URL."))?;
            if id <= 0 {
                return Err(format!("Invalid book id “{trimmed}” in calibre:// URL."));
            }
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    if ids.is_empty() {
        return Err("Missing book id in calibre:// URL.".into());
    }
    Ok(ids)
}

pub(crate) fn parse_calibre_url(raw: &str) -> std::result::Result<CalibreUrlAction, String> {
    let trimmed = raw.trim();
    if !is_calibre_url(trimmed) {
        return Err(format!("Not a calibre:// URL: {trimmed}"));
    }
    let after_scheme = &trimmed[10..];
    let without_frag = after_scheme
        .split_once('#')
        .map_or(after_scheme, |(head, _)| head);
    let (path_part, query_part) = without_frag
        .split_once('?')
        .map_or((without_frag, ""), |(p, q)| (p, q));
    let (action_raw, rest_raw) = path_part
        .split_once('/')
        .map_or((path_part, ""), |(a, r)| (a, r));
    let action = action_raw.trim().to_ascii_lowercase();
    let params = parse_query_params(query_part);

    match action.as_str() {
        "switch-library" => {
            let lib_seg = rest_raw
                .split('/')
                .rfind(|s| !s.is_empty())
                .map(decode_calibre_segment)
                .unwrap_or_default();
            if lib_seg.trim().is_empty() {
                return Err("Missing library name in calibre://switch-library URL.".into());
            }
            Ok(CalibreUrlAction::SwitchLibrary {
                library: lib_seg.trim().to_owned(),
            })
        }
        "switch-library-by-path" => {
            let is_win_drive = |s: &str| {
                s.as_bytes().get(1) == Some(&b':')
                    && s.as_bytes()[0].is_ascii_alphabetic()
                    && s.as_bytes()
                        .get(2)
                        .is_none_or(|b| matches!(b, b'/' | b'\\'))
            };
            let decoded_parts: Vec<String> = rest_raw
                .split('/')
                .filter(|s| !s.is_empty())
                .map(|s| percent_decode(s, false))
                .collect();
            let raw_path = if decoded_parts.is_empty() {
                params
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("path"))
                    .map(|(_, v)| decode_calibre_hex_prefixed(v).unwrap_or_else(|| v.clone()))
                    .unwrap_or_default()
            } else if let Some(last) = decoded_parts.last()
                && let Some(hex_decoded) = decode_calibre_hex_prefixed(last)
            {
                hex_decoded
            } else if decoded_parts.len() > 1
                && let Some(last) = decoded_parts.last()
                && (last.starts_with('/') || last.starts_with('\\') || is_win_drive(last))
            {
                last.clone()
            } else {
                let mut joined = decoded_parts.join("/");
                if joined.len() == 2 && is_win_drive(&joined) && rest_raw.ends_with('/') {
                    joined.push('/');
                }
                if !joined.starts_with('/') && !joined.starts_with('\\') && !is_win_drive(&joined) {
                    if rest_raw.starts_with("//") {
                        format!("//{joined}")
                    } else if rest_raw.starts_with('/') {
                        format!("/{joined}")
                    } else {
                        joined
                    }
                } else {
                    joined
                }
            };
            let cleaned = raw_path.trim();
            if cleaned.is_empty() {
                return Err("Missing path in calibre://switch-library-by-path URL.".into());
            }
            let mut path = PathBuf::from(cleaned);
            if cfg!(unix) && !path.is_absolute() && !path.join("metadata.db").is_file() {
                let rooted = PathBuf::from(format!("/{cleaned}"));
                if rooted.exists() {
                    path = rooted;
                }
            }
            Ok(CalibreUrlAction::SwitchLibraryByPath { path })
        }
        "show-book" => {
            let segments: Vec<&str> = rest_raw.split('/').filter(|s| !s.is_empty()).collect();
            if segments.is_empty() {
                return Err("Missing book id in calibre://show-book URL.".into());
            }
            let (library, id_segments) = if segments.len() == 1 {
                (None, &segments[..])
            } else {
                (normalize_calibre_lib_id(segments[0]), &segments[1..])
            };
            let book_ids = parse_book_id_list(id_segments)?;
            let virtual_library = parse_virtual_library_param(&params, "show-book")?;
            Ok(CalibreUrlAction::ShowBook {
                library,
                book_ids,
                virtual_library,
            })
        }
        "book-details" => {
            let segments: Vec<&str> = rest_raw.split('/').filter(|s| !s.is_empty()).collect();
            if segments.is_empty() {
                return Err("Missing book id in calibre://book-details URL.".into());
            }
            let (library, id_segments) = if segments.len() == 1 {
                (None, &segments[..])
            } else {
                (normalize_calibre_lib_id(segments[0]), &segments[1..])
            };
            let book_ids = parse_book_id_list(id_segments)?;
            Ok(CalibreUrlAction::BookDetails {
                library,
                book_id: book_ids[0],
            })
        }
        "view-book" => {
            let segments: Vec<&str> = rest_raw.split('/').filter(|s| !s.is_empty()).collect();
            if segments.is_empty() {
                return Err("Missing book id in calibre://view-book URL.".into());
            }
            let (library, id_seg, format) = match segments.as_slice() {
                [id] => (None, *id, None),
                [first, second]
                    if first.parse::<i64>().is_ok() && second.parse::<i64>().is_err() =>
                {
                    let fmt = decode_calibre_segment(second);
                    let fmt = (!fmt.trim().is_empty()).then(|| fmt.trim().to_owned());
                    (None, *first, fmt)
                }
                [lib, id] => (normalize_calibre_lib_id(lib), *id, None),
                [lib, id, fmt, ..] => {
                    let fmt = decode_calibre_segment(fmt);
                    let fmt = (!fmt.trim().is_empty()).then(|| fmt.trim().to_owned());
                    (normalize_calibre_lib_id(lib), *id, fmt)
                }
                _ => unreachable!(),
            };
            let book_ids = parse_book_id_list(&[id_seg])?;
            Ok(CalibreUrlAction::ViewBook {
                library,
                book_id: book_ids[0],
                format,
            })
        }
        "show-note" => {
            let segments: Vec<&str> = rest_raw.split('/').filter(|s| !s.is_empty()).collect();
            if segments.len() < 2 {
                return Err("Missing category or item in calibre://show-note URL.".into());
            }
            let (library, cat_seg, item_raw) = if segments.len() == 2 {
                (None, segments[0], segments[1].to_owned())
            } else {
                (
                    normalize_calibre_lib_id(segments[0]),
                    segments[1],
                    segments[2..].join("/"),
                )
            };
            let category = decode_calibre_segment(cat_seg).trim().to_owned();
            if category.is_empty() {
                return Err("Missing category in calibre://show-note URL.".into());
            }
            let decoded_item = percent_decode(&item_raw, false);
            let item = if let Some(hex) = decoded_item.strip_prefix("hex_") {
                let value = hex_decode_utf8(hex).ok_or_else(|| {
                    "Invalid hex-encoded item in calibre://show-note URL.".to_string()
                })?;
                let value = value.trim().to_owned();
                if value.is_empty() {
                    return Err("Missing item name in calibre://show-note URL.".into());
                }
                CalibreNoteItem::Value(value)
            } else if let Some(rest) = decoded_item.strip_prefix("val_") {
                let value = if let Some(hex) = rest
                    .strip_prefix("_hex_-")
                    .or_else(|| rest.strip_prefix("_hex_"))
                {
                    hex_decode_utf8(hex).ok_or_else(|| {
                        "Invalid hex-encoded item in calibre://show-note URL.".to_string()
                    })?
                } else {
                    rest.to_owned()
                };
                let value = value.trim().to_owned();
                if value.is_empty() {
                    return Err("Missing item name in calibre://show-note URL.".into());
                }
                CalibreNoteItem::Value(value)
            } else if let Some(digits) = decoded_item.strip_prefix("id_")
                && !digits.is_empty()
                && digits.chars().all(|c| c.is_ascii_digit())
            {
                let id = digits
                    .parse::<i64>()
                    .map_err(|_| "Invalid item id in calibre://show-note URL.".to_string())?;
                CalibreNoteItem::Id(id)
            } else {
                let value = decode_calibre_segment(&item_raw).trim().to_owned();
                if value.is_empty() {
                    return Err("Missing item name in calibre://show-note URL.".into());
                }
                CalibreNoteItem::Value(value)
            };
            Ok(CalibreUrlAction::ShowNote {
                library,
                category,
                item,
            })
        }
        "search" => {
            let segments: Vec<&str> = rest_raw.split('/').filter(|s| !s.is_empty()).collect();
            let library = segments
                .first()
                .and_then(|seg| normalize_calibre_lib_id(seg));
            let mut query = None;
            for (k, v) in &params {
                match k.to_ascii_lowercase().as_str() {
                    "eq" => {
                        if v.is_empty() {
                            query = Some(String::new());
                        } else if let Some(decoded) = hex_decode_utf8(v) {
                            query = Some(decoded);
                        } else {
                            return Err("Invalid hex-encoded query in calibre://search URL.".into());
                        }
                    }
                    "q" if query.is_none() => {
                        query = Some(v.clone());
                    }
                    _ => {}
                }
            }
            let virtual_library = parse_virtual_library_param(&params, "search")?;
            let query = query.unwrap_or_else(|| {
                if segments.len() > 1 {
                    segments[1..]
                        .iter()
                        .map(|s| decode_calibre_segment(s))
                        .collect::<Vec<_>>()
                        .join("/")
                } else {
                    String::new()
                }
            });
            Ok(CalibreUrlAction::Search {
                library,
                query,
                virtual_library,
            })
        }
        _ => Err(format!("Unsupported calibre:// action “{action}”.")),
    }
}

pub(crate) fn library_path_matches_id(path: &Path, id: &str) -> bool {
    if path == Path::new(id) {
        return true;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if name.eq_ignore_ascii_case(id) {
        return true;
    }
    name.replace(' ', "_")
        .eq_ignore_ascii_case(&id.replace(' ', "_"))
}

pub(crate) fn paths_same_library(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CliExit {
    Help,
    Version,
}

pub(crate) fn parse_cli_exit(
    args: impl IntoIterator<Item = std::ffi::OsString>,
) -> Option<CliExit> {
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if arg == "--" {
            break;
        }
        if arg == "--library" || arg == "--with-library" {
            let _ = iter.next();
            continue;
        }
        if arg == "-h" || arg == "--help" {
            return Some(CliExit::Help);
        }
        if arg == "--version" {
            return Some(CliExit::Version);
        }
    }
    None
}

pub(crate) fn parse_cli_args(
    mut args: impl Iterator<Item = std::ffi::OsString>,
) -> (Option<std::ffi::OsString>, Vec<PathBuf>) {
    let mut library = None;
    let mut files = Vec::new();
    let mut after_double_dash = false;
    while let Some(arg) = args.next() {
        if after_double_dash {
            if !arg.is_empty() {
                files.push(PathBuf::from(arg));
            }
            continue;
        }
        if arg == "--" {
            after_double_dash = true;
            continue;
        }
        if arg == "--library" || arg == "--with-library" {
            if let Some(val) = args.next()
                && !val.is_empty()
            {
                library = Some(val);
            }
            continue;
        }
        if let Some(val) =
            strip_os_prefix(&arg, "--library=").or_else(|| strip_os_prefix(&arg, "--with-library="))
        {
            if !val.is_empty() {
                library = Some(val);
            }
            continue;
        }
        if arg == "-h"
            || arg.as_encoded_bytes().starts_with(b"--")
            || arg.as_encoded_bytes().starts_with(b"-psn_")
        {
            continue;
        }
        if !arg.is_empty() {
            files.push(PathBuf::from(arg));
        }
    }
    (library, files)
}
