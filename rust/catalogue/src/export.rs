//! calibre's Save to disk filenames and companion files.
mod transaction;

use crate::{Result, conversion, data_files::BookData, library::Book};
use chrono::Datelike;
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

const DEFAULT_TEMPLATE: &str = "{author_sort}/{title}/{title} - {authors}";

#[derive(Clone)]
pub struct Options {
    pub template: String,
    pub formats: String,
    pub timefmt: String,
    pub single_dir: bool,
    pub asciiize: bool,
    pub lowercase: bool,
    pub underscores: bool,
    pub update: bool,
    pub cover: bool,
    pub opf: bool,
    pub extra_files: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            template: DEFAULT_TEMPLATE.into(),
            formats: "all".into(),
            timefmt: "%b, %Y".into(),
            single_dir: false,
            asciiize: false,
            lowercase: false,
            underscores: false,
            update: true,
            cover: true,
            opf: true,
            extra_files: true,
        }
    }
}

fn strictly_alphabetic_sorting() -> bool {
    crate::preferences::read_tweaks()
        .get("save_template_title_series_sorting")
        .and_then(Value::as_str)
        == Some("strictly_alphabetic")
}

pub fn filename_field(m: &Value, key: &str, id: i64, timefmt: &str) -> Result<String> {
    filename_field_inner(m, key, id, timefmt, strictly_alphabetic_sorting)
}

fn filename_field_inner(
    m: &Value,
    key: &str,
    id: i64,
    timefmt: &str,
    is_strictly_alphabetic: impl FnOnce() -> bool,
) -> Result<String> {
    let key = match key {
        "author" => "authors",
        "tag" => "tags",
        "date" => "timestamp",
        other => other,
    };
    let custom_series_base = if key.starts_with('#') {
        key.strip_suffix("_index").filter(|base| {
            m["user_metadata"]
                .get(*base)
                .is_some_and(|meta| meta["datatype"] == "series")
        })
    } else {
        None
    };
    let custom_def = if key.starts_with('#') {
        Some(&m["user_metadata"][key])
    } else {
        None
    };
    let v = m
        .get(key)
        .or_else(|| {
            let base = custom_series_base?;
            Some(&m["user_metadata"][base]["#extra#"])
        })
        .unwrap_or(&m["user_metadata"][key]["#value#"]);
    let fmt_sidx = |val: &Value| -> String {
        val.as_f64()
            .or_else(|| val.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
            .filter(|n| n.is_finite())
            .map(|n| {
                format!("{n:.2}")
                    .trim_end_matches('0')
                    .trim_end_matches('.')
                    .to_string()
            })
            .unwrap_or_default()
    };
    let text = v.as_str().unwrap_or_default();
    let format_dt =
        |raw: &str, is_utc_field: bool, preserve_utc_midnight: bool| -> Result<String> {
            if chrono::format::StrftimeItems::new(timefmt)
                .any(|item| matches!(item, chrono::format::Item::Error))
            {
                return Err(format!("Invalid date format: {timefmt}").into());
            }
            if crate::metadata::is_undefined_datetime(raw) {
                return Ok(String::new());
            }
            let parsed = crate::metadata::parse_utc_preserving_midnight(raw);
            Ok(parsed
                .filter(|(d, _)| d.year() > 101)
                .map(|(d, utc_midnight)| {
                    if is_utc_field || (preserve_utc_midnight && utc_midnight) {
                        d.format(timefmt).to_string()
                    } else {
                        d.with_timezone(&chrono::Local).format(timefmt).to_string()
                    }
                })
                .unwrap_or_default())
        };
    let first_lang = m["languages"]
        .as_array()
        .and_then(|a| a.first())
        .and_then(Value::as_str);
    let value = match key {
        "title" | "series" => {
            if is_strictly_alphabetic() {
                text.to_owned()
            } else {
                let sort_key = if key == "title" {
                    "title_sort"
                } else {
                    "series_sort"
                };
                m[sort_key]
                    .as_str()
                    .filter(|v| !v.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| crate::title_sort_for_language(text, first_lang))
            }
        }
        "id" => id.to_string(),
        "authors" => bindery_formats::join_authors(
            v.as_array().into_iter().flatten().filter_map(Value::as_str),
        ),
        "tags" => {
            let mut tags: Vec<_> = v
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            tags.sort_by_cached_key(|s| deunicode::deunicode(s).to_lowercase());
            tags.join(", ").trim_start_matches('/').to_owned()
        }
        "rating" => v
            .as_f64()
            .filter(|n| *n != 0.)
            .map(|n| {
                if n.fract() == 0. {
                    format!("{n:.1}")
                } else {
                    n.to_string()
                }
            })
            .unwrap_or_default(),
        "series_index" if m["series"].as_str().unwrap_or_default().is_empty() => String::new(),
        "series_index" => fmt_sidx(v),
        _ if custom_series_base.is_some() => {
            let base = custom_series_base.unwrap();
            let parent_empty = m
                .get(base)
                .or_else(|| m["user_metadata"].get(base).and_then(|d| d.get("#value#")))
                .and_then(Value::as_str)
                .is_none_or(|s| s.trim().is_empty());
            if parent_empty {
                String::new()
            } else {
                fmt_sidx(v)
            }
        }
        _ if custom_def.is_some_and(|d| d["datatype"] == "series") => {
            if is_strictly_alphabetic() {
                text.to_owned()
            } else {
                crate::title_sort_for_language(text, first_lang)
            }
        }
        "identifiers" => v
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| Some(format!("{k}:{}", v.as_str()?)))
            .collect::<Vec<_>>()
            .join(", "),
        "isbn" => m["identifiers"]["isbn"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        "timestamp" | "pubdate" | "last_modified" => {
            format_dt(text, key == "last_modified", key == "pubdate")?
        }
        _ if custom_def.is_some_and(|d| d["datatype"] == "datetime") => {
            let raw = v
                .as_str()
                .or_else(|| v.get("__value__").and_then(Value::as_str))
                .unwrap_or_default();
            format_dt(raw, false, true)?
        }
        _ if custom_def.is_some_and(|d| d["datatype"] == "rating") => v
            .as_f64()
            .filter(|n| *n > 0.)
            .map(|n| {
                let stars = n / 2.0;
                if stars.fract() == 0. {
                    format!("{stars:.1}")
                } else {
                    stars.to_string()
                }
            })
            .unwrap_or_default(),
        _ => match v {
            Value::Array(items) => {
                let sep = custom_def
                    .and_then(|d| {
                        d.get("is_multiple")
                            .and_then(|m| m.get("list_to_ui"))
                            .and_then(Value::as_str)
                            .or_else(|| {
                                d.get("is_multiple2")
                                    .and_then(|m| m.get("list_to_ui"))
                                    .and_then(Value::as_str)
                            })
                    })
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| {
                        if custom_def.is_some_and(|d| d["display"]["is_names"] == true) {
                            " & "
                        } else if key.starts_with('#') {
                            ", "
                        } else {
                            ","
                        }
                    });
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(sep)
            }
            Value::Number(n) => n.as_f64().map(|v| v.to_string()).unwrap_or_default(),
            Value::Bool(b) => if *b { "yes" } else { "no" }.to_owned(),
            _ => text.to_owned(),
        },
    };
    Ok(value.replace(['/', '\\'], "_"))
}

/// Apply the Python-style display specifier after a field or program returns its value.
pub(crate) fn display(fmt: &str, value: &str) -> Result<String> {
    display_value(fmt, value, false)
}

pub(crate) fn display_value(fmt: &str, value: &str, numeric: bool) -> Result<String> {
    if value.is_empty() || fmt.is_empty() {
        return Ok(value.to_owned());
    }
    let width = |s: &str| -> Result<usize> {
        let n = if s.is_empty() { 0 } else { s.parse()? };
        if n > 1024 {
            return Err("Template width exceeds 1024".into());
        }
        Ok(n)
    };
    let mut chars = fmt.chars();
    let first = chars.next().unwrap();
    let second = chars.next();
    let align = |c: char| matches!(c, '<' | '>' | '^');
    let (fill, dir, rest) = if let Some(d) = second.filter(|c| align(*c)) {
        (first, Some(d), chars.as_str())
    } else if align(first) {
        (' ', Some(first), &fmt[first.len_utf8()..])
    } else {
        (' ', None, fmt)
    };
    let explicit_ty = rest
        .chars()
        .next_back()
        .filter(|c| c.is_ascii_alphabetic() || *c == '%');
    let ty = explicit_ty.unwrap_or('s');
    let rest = explicit_ty.map_or(rest, |c| rest.strip_suffix(c).unwrap_or(rest));
    let sign = rest.chars().next().filter(|c| matches!(c, '+' | '-' | ' '));
    let rest = sign.map_or(rest, |_| &rest[1..]);
    let (digits_raw, prec) = rest
        .split_once('.')
        .map_or((rest, None), |(w, p)| (w, Some(p)));
    let (digits, grouping) = match digits_raw.strip_suffix(',') {
        Some(d) => (d, true),
        None => (digits_raw, false),
    };
    let w = width(digits)?;
    let p = prec.map(width).transpose()?;
    let group_int = |s: &str| -> String {
        if !grouping {
            return s.to_owned();
        }
        let (sign, rest) = match s.strip_prefix('-') {
            Some(r) => ("-", r),
            None => ("", s),
        };
        let (int_part, frac_part) = rest.split_once('.').map_or((rest, ""), |(i, f)| (i, f));
        let mut out = String::with_capacity(s.len() + int_part.len() / 3);
        out.push_str(sign);
        let len = int_part.len();
        for (idx, ch) in int_part.chars().enumerate() {
            if idx > 0 && (len - idx).is_multiple_of(3) {
                out.push(',');
            }
            out.push(ch);
        }
        if !frac_part.is_empty() {
            out.push('.');
            out.push_str(frac_part);
        }
        out
    };
    let format_sci = |v: f64, decimals: usize, upper: bool, trim_trailing: bool| -> String {
        let raw = format!("{v:.decimals$e}");
        let Some((mantissa_raw, exp_str)) = raw.split_once('e') else {
            return raw;
        };
        let mantissa = if trim_trailing && mantissa_raw.contains('.') {
            mantissa_raw.trim_end_matches('0').trim_end_matches('.')
        } else {
            mantissa_raw
        };
        let exp: i32 = exp_str.parse().unwrap_or(0);
        let sign = if exp >= 0 { '+' } else { '-' };
        let letter = if upper { 'E' } else { 'e' };
        format!("{mantissa}{letter}{sign}{:02}", exp.unsigned_abs())
    };
    let format_gen = |v: f64, prec: usize, upper: bool| -> String {
        if !v.is_finite() {
            return v.to_string();
        }
        let sig = prec.max(1);
        let sci = format!("{:.w$e}", v.abs(), w = sig - 1);
        let exp: i32 = sci
            .split_once('e')
            .and_then(|(_, e)| e.parse().ok())
            .unwrap_or(0);
        if (-4..sig as i32).contains(&exp) {
            let decimals = (sig as i32 - 1 - exp).max(0) as usize;
            let raw = format!("{v:.decimals$}");
            let trimmed = if raw.contains('.') {
                raw.trim_end_matches('0').trim_end_matches('.')
            } else {
                raw.as_str()
            };
            group_int(trimmed)
        } else {
            format_sci(v, sig - 1, upper, true)
        }
    };
    let is_numeric_default = explicit_ty.is_none() && (numeric || grouping);
    let mut string = match ty {
        's' if is_numeric_default => {
            if p.is_none()
                && let Ok(n) = value.parse::<i128>()
            {
                group_int(&n.to_string())
            } else {
                let v: f64 = value.parse()?;
                let raw = serde_json::Number::from_f64(v)
                    .map_or_else(|| v.to_string(), |n| n.to_string());
                group_int(&raw)
            }
        }
        's' if numeric || sign.is_some() => return Err("Invalid numeric format".into()),
        's' => value.chars().take(p.unwrap_or(usize::MAX)).collect(),
        'd' | 'x' | 'X' | 'o' | 'b' => {
            let n: i128 = value.parse::<i128>().or_else(|e| {
                value
                    .parse::<f64>()
                    .ok()
                    .filter(|f| f.is_finite() && (!numeric || f.fract() == 0.0))
                    .map(|f| f.trunc() as i128)
                    .ok_or(e)
            })?;
            let magnitude = n.unsigned_abs();
            let magnitude = match ty {
                'x' => format!("{magnitude:x}"),
                'X' => format!("{magnitude:X}"),
                'o' => format!("{magnitude:o}"),
                'b' => format!("{magnitude:b}"),
                _ => magnitude.to_string(),
            };
            let formatted = if n < 0 {
                format!("-{magnitude}")
            } else {
                magnitude
            };
            if ty == 'd' {
                group_int(&formatted)
            } else {
                formatted
            }
        }
        'f' | 'F' | '%' => {
            let v: f64 = value.parse()?;
            let p = p.unwrap_or(6);
            if ty == '%' {
                format!("{}%", group_int(&format!("{:.p$}", 100. * v)))
            } else {
                group_int(&format!("{v:.p$}"))
            }
        }
        'e' | 'E' => {
            let v: f64 = value.parse()?;
            format_sci(v, p.unwrap_or(6), ty == 'E', false)
        }
        'g' | 'G' | 'n' => {
            let v: f64 = value.parse()?;
            format_gen(v, p.unwrap_or(6), ty == 'G')
        }
        _ => return Err(format!("Unsupported save template format: {fmt}").into()),
    };
    let is_numeric = is_numeric_default || ty != 's';
    if let Some(prefix @ ('+' | ' ')) = sign
        && !string.starts_with('-')
    {
        string.insert(0, prefix);
    }
    let gap = w.saturating_sub(string.chars().count());
    if dir.is_none() && digits.starts_with('0') && is_numeric {
        let start = usize::from(string.starts_with(['-', '+', ' ']));
        string.insert_str(start, &"0".repeat(gap));
        return Ok(string);
    }
    let left = match dir.unwrap_or(if is_numeric { '>' } else { '<' }) {
        '<' => 0,
        '^' => gap / 2,
        _ => gap,
    };
    Ok(format!(
        "{}{}{}",
        fill.to_string().repeat(left),
        string,
        fill.to_string().repeat(gap - left)
    ))
}

fn render(
    m: &Value,
    id: i64,
    opts: &Options,
    stored: Option<&crate::template::Stored>,
) -> Result<String> {
    let strictly_alphabetic = std::cell::OnceCell::new();
    let lookup = |key: &str| {
        filename_field_inner(m, &key.to_lowercase(), id, &opts.timefmt, || {
            *strictly_alphabetic.get_or_init(strictly_alphabetic_sorting)
        })
    };
    crate::template::Context {
        metadata: m,
        stored,
        field: &lookup,
    }
    .render(&opts.template)
}

/// Calibre's filename sanitization for a single component before applying
/// export preferences or reader-specific reserved-name handling.
pub fn sanitize_filename(raw: &str) -> String {
    let mut s = raw
        .chars()
        .map(|c| {
            if c < ' ' || "\\|?*<\":>+/".contains(c) {
                '_'
            } else if c.is_whitespace() {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .trim()
        .to_owned();
    if s.chars().all(|c| c == '.') && !s.is_empty() {
        s = "_".into()
    }
    let ext_start = s
        .rfind('.')
        .filter(|i| s[..*i].chars().any(|c| c != '.'))
        .unwrap_or(s.len());
    s = s[..ext_start].replace("..", "_") + &s[ext_start..];
    if s.ends_with('.') {
        s.pop();
        s.push('_')
    }
    if s.starts_with('.') {
        s.replace_range(..1, "_")
    }
    s
}

fn sanitize(raw: &str, opts: &Options) -> String {
    let mut s = if opts.asciiize {
        deunicode::deunicode(raw)
    } else {
        raw.into()
    };
    s = sanitize_filename(&s);
    if opts.lowercase {
        s = s.to_lowercase()
    }
    if opts.underscores {
        s = s.replace(' ', "_")
    }
    let dot = s.find('.').unwrap_or(s.len());
    let stem = s[..dot].trim_end();
    if crate::metadata::is_windows_reserved(stem) {
        let insert_at = stem.len();
        s.insert(insert_at, '_');
    }
    s
}

fn shortened(s: &str, by: usize) -> String {
    let chars: Vec<_> = s.chars().collect();
    let keep = chars.len().saturating_sub(by) / 2;
    if keep == 0 {
        return chars.first().copied().unwrap_or('x').to_string();
    }
    chars[..keep]
        .iter()
        .chain(&chars[chars.len() - keep..])
        .collect()
}
fn components(
    m: &Value,
    id: i64,
    opts: &Options,
    limit: usize,
    stored: Option<&crate::template::Stored>,
) -> Result<Vec<String>> {
    let mut parts: Vec<String> = render(m, id, opts, stored)?
        .split('/')
        .map(|s| sanitize(s.trim(), opts))
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        parts.push(id.to_string())
    }
    if opts.single_dir {
        parts = vec![parts.pop().unwrap()]
    }
    if parts.len() * 2 - 1 > limit {
        return Err("Save template contains too many directories".into());
    }
    for p in &mut parts {
        let max_len = if cfg!(any(windows, target_os = "macos")) {
            254
        } else {
            220
        };
        let len = |s: &str| {
            if cfg!(any(windows, target_os = "macos")) {
                (2 + 2 * s.encode_utf16().count()).max(s.len() + 35)
            } else {
                s.len()
            }
        };
        while len(p) > max_len {
            let char_count = p.chars().count();
            if char_count <= 1 {
                break;
            }
            let cur_len = len(p);
            let excess = cur_len - max_len;
            let char_delta = ((excess * char_count) / cur_len.max(1)).max(1);
            *p = shortened(p, char_delta);
        }
    }
    let full = parts.iter().map(|p| p.chars().count()).sum::<usize>() + parts.len() - 1;
    if full > limit {
        let originals = parts.clone();
        let mut excess = full - limit;
        loop {
            for (p, original) in parts.iter_mut().zip(&originals) {
                let delta = (original.chars().count() * excess).div_ceil(full);
                *p = shortened(original, delta)
                    .trim_matches(|c: char| c.is_whitespace() || c == '.')
                    .to_owned();
                if p.is_empty() {
                    *p = "x".into()
                }
            }
            if parts.iter().map(|p| p.chars().count()).sum::<usize>() + parts.len() - 1 <= limit {
                break;
            }
            excess += 2;
        }
    }
    Ok(parts)
}

/// Resolve the chosen parent once. Reject links at the filename itself and
/// keep user-selected downloads and single-file exports out of the open library.
pub fn file_destination(library: Option<&Path>, dest: &Path) -> Result<PathBuf> {
    let parent = crate::destination_parent(dest).canonicalize()?;
    if let Some(root) = library
        && parent.starts_with(root.canonicalize()?)
    {
        return Err("Choose a destination outside the managed library.".into());
    }
    let name = dest.file_name().ok_or("Missing output file name")?;
    let target = crate::journal::path_inside(&parent, Path::new(name))?;
    if target.try_exists()? && !target.is_file() {
        return Err(format!("Choose a file for the export: {}", target.display()).into());
    }
    Ok(target)
}

// A template can point back into a library when the selected directory is
// one of its ancestors. Check each resolved component, including data folders.
fn export_directory(path: &Path, library: Option<&Path>) -> Result<PathBuf> {
    if !path.try_exists()? {
        if let Some(root) = library
            && let Some(parent) = path
                .ancestors()
                .map(|p| {
                    if p.as_os_str().is_empty() {
                        Path::new(".")
                    } else {
                        p
                    }
                })
                .find(|p| p.exists())
            && parent.canonicalize()?.starts_with(root)
        {
            return Err("Choose an export directory outside the library".into());
        }
        fs::create_dir_all(path)?;
    }
    let dir = path.canonicalize()?;
    if library.is_some_and(|root| dir.starts_with(root)) {
        return Err("Choose an export directory outside the library".into());
    }
    Ok(dir)
}

#[derive(Default)]
pub struct SaveReport {
    pub saved: usize,
    pub errors: Vec<String>,
}

// Validate the whole output set before replacing any existing files. Staging
// also keeps a failed metadata writer from publishing half a book.
fn collect_outputs(
    staged: &Path,
    dest: &Path,
    library: &Path,
    saved: &BTreeSet<PathBuf>,
    files: &mut Vec<(PathBuf, PathBuf)>,
) -> Result<()> {
    for entry in fs::read_dir(staged)? {
        let entry = entry?;
        let target = crate::journal::path_inside(dest, Path::new(&entry.file_name()))?;
        if entry.file_type()?.is_dir() {
            let dir = export_directory(&target, Some(library))?;
            collect_outputs(&entry.path(), &dir, library, saved, files)?;
        } else {
            if target.try_exists()? && !target.is_file() {
                return Err(format!("Cannot replace {}", target.display()).into());
            }
            if saved.contains(&target)
                || (target.try_exists()? && saved.contains(&target.canonicalize()?))
            {
                return Err(format!("Another selected book already wrote {}. Use {{id}} in the export template to separate editions.", target.display()).into());
            }
            files.push((entry.path(), target));
        }
    }
    Ok(())
}

pub struct Destination {
    pub directory: PathBuf,
    stem: String,
}
impl Destination {
    pub fn new(out: &Path, m: &Value, id: i64, opts: &Options) -> Result<Self> {
        Self::with_stored(out, m, id, opts, None, None)
    }
    fn with_stored(
        out: &Path,
        m: &Value,
        id: i64,
        opts: &Options,
        stored: Option<&crate::template::Stored>,
        library: Option<&Path>,
    ) -> Result<Self> {
        let root = export_directory(out, library)?;
        let limit = (if cfg!(windows) { 240usize } else { 1009usize }).saturating_sub(
            root.to_string_lossy()
                .trim_start_matches(r"\\?\")
                .chars()
                .count(),
        );
        if limit < 5 {
            return Err("Export directory path is too long".into());
        }
        let mut parts = components(m, id, opts, limit, stored)?;
        let stem = parts.pop().unwrap();
        let mut directory = root;
        for part in parts {
            directory = crate::journal::path_inside(&directory, Path::new(&part))?;
            directory = export_directory(&directory, library)?;
        }
        Ok(Self { directory, stem })
    }
    pub fn format(&self, ext: &str, mut copy: impl FnMut(&Path) -> Result<()>) -> Result<()> {
        if !crate::metadata::is_format_name(ext) {
            return Err("Invalid export extension".into());
        }
        let ext = ext.to_lowercase();
        let path = crate::journal::path_inside(
            &self.directory,
            Path::new(&format!("{}.{ext}", self.stem)),
        )?;
        let temp = tempfile::Builder::new()
            .suffix(&format!(".{ext}"))
            .tempfile_in(&self.directory)?
            .into_temp_path();
        copy(&temp)?;
        temp.persist(path)?;
        Ok(())
    }
    fn companions(&self, cover: Option<&[u8]>, opf: Option<&[u8]>) -> Result<()> {
        if let Some(c) = cover {
            self.format("jpg", |p| Ok(fs::write(p, c)?))?
        }
        if let Some(xml) = opf {
            let name = cover.map(|_| format!("{}.jpg", self.stem));
            let text = crate::opf::export_cover(std::str::from_utf8(xml)?, name.as_deref())?;
            self.format("opf", |p| {
                Ok(fs::File::create(p)?.write_all(text.as_bytes())?)
            })?;
        }
        Ok(())
    }
}
impl Options {
    pub fn desktop() -> Self {
        let prefs = crate::preferences::read_json("save_to_disk.py.json");
        let mut opts = Self::default();
        for (key, dest) in [
            ("template", &mut opts.template),
            ("timefmt", &mut opts.timefmt),
            ("formats", &mut opts.formats),
        ] {
            if let Some(s) = prefs[key].as_str() {
                *dest = s.to_owned();
            }
        }
        for (key, dest) in [
            ("single_dir", &mut opts.single_dir),
            ("update_metadata", &mut opts.update),
            ("write_opf", &mut opts.opf),
            ("save_cover", &mut opts.cover),
            ("save_extra_files", &mut opts.extra_files),
            ("asciiize", &mut opts.asciiize),
            ("replace_whitespace", &mut opts.underscores),
            ("to_lowercase", &mut opts.lowercase),
        ] {
            if let Some(b) = prefs[key].as_bool() {
                *dest = b;
            }
        }
        opts
    }
    /// Update the desktop export defaults Bindery exposes, leaving device-send and
    /// other Calibre `save_to_disk.py.json` preferences intact. Clears `single_dir`
    /// when `self.single_dir` is false and an existing file had `single_dir: true`.
    pub fn save_desktop(&self) -> Result<()> {
        let dir = crate::preferences::config_dir().ok_or("No Bindery settings directory")?;
        crate::preferences::edit_config(
            &dir,
            "save_to_disk.py.json",
            ".bindery-save-to-disk.lock",
            |prefs| {
                prefs.insert("template".into(), self.template.clone().into());
                prefs.insert("formats".into(), self.formats.clone().into());
                prefs.insert("update_metadata".into(), self.update.into());
                prefs.insert("save_cover".into(), self.cover.into());
                if !self.single_dir && prefs.get("single_dir") == Some(&Value::Bool(true)) {
                    prefs.insert("single_dir".into(), false.into());
                }
                Ok(())
            },
        )?;
        Ok(())
    }
    pub fn includes(&self, f: &str) -> bool {
        self.formats.eq_ignore_ascii_case("all")
            || self
                .formats
                .split(',')
                .any(|s| s.trim().eq_ignore_ascii_case(f))
    }
    pub fn save_book(&self, root: &Path, book: &Book, out: &Path) -> Result<()> {
        self.save_one(root, book, out, &mut BTreeSet::new())
    }

    pub fn save_books(&self, root: &Path, books: &[Book], out: &Path) -> SaveReport {
        let mut report = SaveReport::default();
        let mut saved = BTreeSet::new();
        for book in books {
            match self.save_one(root, book, out, &mut saved) {
                Ok(()) => report.saved += 1,
                Err(e) => report
                    .errors
                    .push(format!("{} (#{}) — {e}", book.title, book.id)),
            }
        }
        report
    }

    fn save_one(
        &self,
        root: &Path,
        book: &Book,
        out: &Path,
        saved: &mut BTreeSet<PathBuf>,
    ) -> Result<()> {
        let formats: Vec<_> = book
            .formats
            .iter()
            .filter(|f| self.includes(&f.name))
            .collect();
        let library = root.canonicalize()?;
        let m = crate::metadata_with_definitions(root, book.id, true)?;
        let stored = crate::template::Stored::for_library(root)?;
        // Match Calibre 9.21.0 save_to_disk.do_save_book_to_disk: always create the
        // target directory and emit cover, OPF, and extra data/ files BEFORE checking
        // whether any requested formats matched.
        let output =
            Destination::with_stored(out, &m, book.id, self, Some(&stored), Some(&library))?;
        let cover = if self.cover || (self.update && !formats.is_empty()) {
            conversion::library_cover(root, &m)?
        } else {
            None
        };
        let opf = if self.opf {
            Some(crate::backup_opf(root, book.id)?)
        } else {
            None
        };
        // Take the library lock before the export lock, as in standalone data exports.
        let data = self
            .extra_files
            .then(|| BookData::open(root, book.id))
            .transpose()?;
        if (self.cover && cover.is_some()) || opf.is_some() || data.is_some() || !formats.is_empty()
        {
            let folder = transaction::Folder::open(&output.directory, &library)?;
            let stage = tempfile::tempdir_in(&output.directory)?;
            let dest = Destination {
                directory: stage.path().to_owned(),
                stem: output.stem,
            };
            dest.companions(
                if self.cover { cover.as_deref() } else { None },
                opf.as_deref(),
            )?;
            if let Some(data) = data {
                if self.single_dir {
                    data.stage(&dest.directory.join(&dest.stem))?;
                } else {
                    data.stage(&dest.directory)?;
                }
            }
            if !formats.is_empty() {
                let boards = if self.update {
                    crate::plugboard::for_library(root)?
                } else {
                    Value::Null
                };
                for f in &formats {
                    if (self.opf && f.name.eq_ignore_ascii_case("opf"))
                        || (self.cover && cover.is_some() && f.name.eq_ignore_ascii_case("jpg"))
                    {
                        return Err(format!(
                            "The {} format and a companion file have the same export name",
                            f.name
                        )
                        .into());
                    }
                    let src = book.file(root, f)?;
                    dest.format(&f.name, |p| {
                        fs::copy(&src, p)?;
                        if self.update && conversion::can_embed(p) {
                            let written = crate::plugboard::apply_with_stored(
                                &m,
                                &boards,
                                &f.name,
                                "save_to_disk",
                                Some(&stored),
                            )?;
                            conversion::embed_export(&written, p, cover.as_deref())?;
                        }
                        Ok(())
                    })?;
                }
            }
            folder.publish(stage, saved)?;
        }
        if formats.is_empty() {
            return Err(format!("No requested formats available for “{}”", book.title).into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn failed_copy_keeps_existing_export() {
        let tmp = tempfile::tempdir().unwrap();
        let options = Options {
            template: "{title}".into(),
            ..Default::default()
        };
        let dest =
            Destination::new(tmp.path(), &json!({"title":"Field Notes"}), 17, &options).unwrap();
        dest.format("txt", |out| Ok(fs::write(out, b"original")?))
            .unwrap();
        assert!(
            dest.format("txt", |out| {
                fs::write(out, b"partial")?;
                Err("interrupted".into())
            })
            .is_err()
        );
        assert_eq!(
            fs::read(tmp.path().join("Field Notes.txt")).unwrap(),
            b"original"
        );
    }

    #[cfg(unix)]
    #[test]
    fn directory_and_file_links_cannot_redirect_a_save() {
        let tmp = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let m = json!({"title":"Book","authors":["An Author"]});
        let opts = Options {
            template: "Shelf/{title}".into(),
            ..Default::default()
        };
        let folder = tmp.path().join("Shelf");
        std::os::unix::fs::symlink(other.path(), &folder).unwrap();
        assert!(Destination::new(tmp.path(), &m, 1, &opts).is_err());
        fs::remove_file(&folder).unwrap();
        let dest = Destination::new(tmp.path(), &m, 1, &opts).unwrap();
        let existing = other.path().join("private.txt");
        fs::write(&existing, "unrelated").unwrap();
        std::os::unix::fs::symlink(&existing, folder.join("Book.txt")).unwrap();
        assert!(
            dest.format("txt", |p| Ok(fs::write(p, "updated")?))
                .is_err()
        );
        assert_eq!(fs::read_to_string(existing).unwrap(), "unrelated");
    }

    #[test]
    fn desktop_options_single_dir_asciiize_default_and_save_template_sorting_tweak() {
        if !crate::run_with_isolated_config(
            "export::tests::desktop_options_single_dir_asciiize_default_and_save_template_sorting_tweak",
            "BINDERY_EXPORT_PARITY_CHILD",
        ) {
            return;
        }
        assert!(!Options::default().asciiize);
        let dir = crate::preferences::config_dir().unwrap();
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("save_to_disk.py.json"),
            r#"{"send_timefmt": "%Y", "single_dir": true, "write_opf": false}"#,
        )
        .unwrap();

        let opts = Options {
            template: "{title} - {authors}".into(),
            formats: "epub".into(),
            single_dir: true,
            update: true,
            cover: false,
            ..Default::default()
        };
        opts.save_desktop().unwrap();
        let loaded = Options::desktop();
        assert_eq!(loaded.template, "{title} - {authors}");
        assert_eq!(loaded.formats, "epub");
        assert!(loaded.update);
        assert!(!loaded.cover);
        // Untouched Calibre keys in save_to_disk.py.json are preserved verbatim when single_dir is kept.
        assert!(loaded.single_dir);
        assert!(!loaded.opf);
        assert!(!loaded.asciiize);
        assert_eq!(
            crate::preferences::read_json("save_to_disk.py.json")["send_timefmt"],
            "%Y"
        );

        // Clearing single_dir when saving a nested template updates save_to_disk.py.json cleanly.
        let nested = Options {
            template: "{author_sort}/{title}/{title} - {authors}".into(),
            single_dir: false,
            ..opts
        };
        nested.save_desktop().unwrap();
        assert!(!Options::desktop().single_dir);

        let book = json!({"title": "The Lighthouse", "title_sort": "Lighthouse, The", "series": "The Coast"});
        assert_eq!(
            filename_field(&book, "title", 1, "%Y").unwrap(),
            "Lighthouse, The"
        );
        assert_eq!(
            filename_field(&book, "series", 1, "%Y").unwrap(),
            "Coast, The"
        );

        // Switching save_template_title_series_sorting via legacy tweaks.py uses raw title/series.
        fs::write(
            dir.join("tweaks.py"),
            "save_template_title_series_sorting = 'strictly_alphabetic'\n",
        )
        .unwrap();
        assert_eq!(
            filename_field(&book, "title", 1, "%Y").unwrap(),
            "The Lighthouse"
        );
        assert_eq!(
            filename_field(&book, "series", 1, "%Y").unwrap(),
            "The Coast"
        );
    }

    #[test]
    fn export_directory_rejects_relative_path_inside_library_without_creating_it() {
        let child = "BINDERY_EXPORT_REL_CHILD";
        if let Some(root) = std::env::var_os(child) {
            let root = PathBuf::from(root).canonicalize().unwrap();
            let rel = Path::new("nested_export/sub");
            assert!(export_directory(rel, Some(&root)).is_err());
            assert!(!root.join("nested_export").exists());
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        fs::create_dir_all(&root).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "export::tests::export_directory_rejects_relative_path_inside_library_without_creating_it",
                "--nocapture",
            ])
            .current_dir(&root)
            .env(child, &root)
            .status()
            .unwrap();
        assert!(status.success());
        assert!(!root.join("nested_export").exists());
    }

    #[test]
    fn single_dir_save_books_stages_extra_files_per_book_stem_without_collision() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        fs::write(&src, b"body").unwrap();
        let id1 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "FirstBook".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let id2 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "SecondBook".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
        )
        .unwrap();
        BookData::open(&root, id1)
            .unwrap()
            .add("notes.txt", std::io::Cursor::new(b"first-notes"), false)
            .unwrap();
        BookData::open(&root, id2)
            .unwrap()
            .add("notes.txt", std::io::Cursor::new(b"second-notes"), false)
            .unwrap();

        let lib = crate::library::Library::open(&root).unwrap();
        let out = dir.path().join("out");
        let opts = Options {
            single_dir: true,
            template: "{title}".into(),
            ..Default::default()
        };
        let report = opts.save_books(&root, &lib.books, &out);
        assert_eq!(report.saved, 2);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(
            fs::read(out.join("FirstBook/data/notes.txt")).unwrap(),
            b"first-notes"
        );
        assert_eq!(
            fs::read(out.join("SecondBook/data/notes.txt")).unwrap(),
            b"second-notes"
        );
        assert!(!out.join("data/notes.txt").exists());
    }

    #[test]
    fn single_dir_reexport_with_numeric_id_stem_and_extra_files_succeeds() {
        if !crate::run_with_isolated_config(
            "export::tests::single_dir_reexport_with_numeric_id_stem_and_extra_files_succeeds",
            "BINDERY_SINGLE_DIR_ID_REEXPORT_CHILD",
        ) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        fs::write(&src, b"v1").unwrap();
        let id = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "NumericStem".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(id, 1);
        BookData::open(&root, id)
            .unwrap()
            .add("notes.txt", std::io::Cursor::new(b"notes-v1"), false)
            .unwrap();

        let out = dir.path().join("out");
        let opts = Options {
            single_dir: true,
            template: "{id}".into(),
            ..Default::default()
        };
        let lib = crate::library::Library::open(&root).unwrap();
        opts.save_book(&root, &lib.books[0], &out).unwrap();
        assert_eq!(fs::read(out.join("1.txt")).unwrap(), b"v1");
        assert_eq!(fs::read(out.join("1/data/notes.txt")).unwrap(), b"notes-v1");

        // Update both format and extra file, then re-export into the same folder.
        // Previously, backup file `staging/1` collided with directory `staging/1/data/...` (EISDIR).
        fs::write(&src, b"v2").unwrap();
        crate::attach_format(&root, id, &src, true).unwrap();
        BookData::open(&root, id)
            .unwrap()
            .add("notes.txt", std::io::Cursor::new(b"notes-v2"), true)
            .unwrap();
        let lib2 = crate::library::Library::open(&root).unwrap();
        opts.save_book(&root, &lib2.books[0], &out).unwrap();
        assert_eq!(fs::read(out.join("1.txt")).unwrap(), b"v2");
        assert_eq!(fs::read(out.join("1/data/notes.txt")).unwrap(), b"notes-v2");
    }

    #[test]
    fn save_to_disk_zero_matching_formats_still_emits_dir_cover_opf_and_extra_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.epub");
        fs::write(&src, b"dummy epub").unwrap();
        let id1 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Alpha Book".into(),
                authors: vec!["Ada North".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let id2 = crate::add_checked(
            &root,
            None,
            &crate::Import {
                title: "Beta Empty".into(),
                authors: vec!["Grace Hopper".into()],
                ..Default::default()
            },
            true,
        )
        .unwrap()
        .unwrap();
        // Attach a valid 1x1 JPEG cover and an extra data/ file to book 1.
        let mut cover_buf = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(1, 1, image::Rgb([12, 34, 56]))
            .write_to(&mut cover_buf, image::ImageFormat::Jpeg)
            .unwrap();
        crate::edit(
            &root,
            id1,
            &Default::default(),
            Some(Some(&cover_buf.into_inner())),
        )
        .unwrap();
        BookData::open(&root, id1)
            .unwrap()
            .add("extra.txt", std::io::Cursor::new(b"extra-payload"), false)
            .unwrap();
        BookData::open(&root, id2)
            .unwrap()
            .add("notes.txt", std::io::Cursor::new(b"beta-notes"), false)
            .unwrap();

        let lib = crate::library::Library::open(&root).unwrap();
        let book1 = lib.books.iter().find(|b| b.id == id1).unwrap();
        let book2 = lib.books.iter().find(|b| b.id == id2).unwrap();

        // 1. Cover + OPF + extra_files ON, requesting unavailable format "mobi":
        let out1 = dir.path().join("out_on");
        let opts_on = Options {
            formats: "mobi".into(),
            cover: true,
            opf: true,
            extra_files: true,
            single_dir: false,
            ..Default::default()
        };
        assert!(opts_on.save_book(&root, book1, &out1).is_err());
        let book1_dir = out1.join("North, Ada/Alpha Book");
        assert!(book1_dir.join("Alpha Book - Ada North.jpg").is_file());
        assert!(book1_dir.join("Alpha Book - Ada North.opf").is_file());
        assert_eq!(
            fs::read(book1_dir.join("data/extra.txt")).unwrap(),
            b"extra-payload"
        );
        assert!(!book1_dir.join("Alpha Book - Ada North.epub").exists());

        // 2. Cover + OPF + extra_files OFF, single_dir OFF: target directory is still created.
        let out2 = dir.path().join("out_off");
        let opts_off = Options {
            formats: "mobi".into(),
            cover: false,
            opf: false,
            extra_files: false,
            single_dir: false,
            ..Default::default()
        };
        assert!(opts_off.save_book(&root, book1, &out2).is_err());
        assert!(out2.join("North, Ada/Alpha Book").is_dir());

        // 3. single_dir ON with missing format writes sidecars directly into out dir.
        let out3 = dir.path().join("out_single");
        let opts_single = Options {
            formats: "mobi".into(),
            cover: true,
            opf: true,
            extra_files: true,
            single_dir: true,
            ..Default::default()
        };
        assert!(opts_single.save_book(&root, book1, &out3).is_err());
        assert!(out3.join("Alpha Book - Ada North.jpg").is_file());
        assert!(out3.join("Alpha Book - Ada North.opf").is_file());
        assert_eq!(
            fs::read(out3.join("Alpha Book - Ada North/data/extra.txt")).unwrap(),
            b"extra-payload"
        );

        // 4. Book with zero formats requesting "all" emits dir + OPF + extra files and reports error in save_books.
        let out4 = dir.path().join("out_empty_book");
        let report = Options::default().save_books(&root, std::slice::from_ref(book2), &out4);
        assert_eq!(report.saved, 0);
        assert_eq!(report.errors.len(), 1);
        let book2_dir = out4.join("Hopper, Grace/Beta Empty");
        assert!(book2_dir.join("Beta Empty - Grace Hopper.opf").is_file());
        assert_eq!(
            fs::read(book2_dir.join("data/notes.txt")).unwrap(),
            b"beta-notes"
        );
    }

    #[test]
    fn desktop_options_falls_back_to_legacy_save_to_disk_py() {
        if !crate::run_with_isolated_config(
            "export::tests::desktop_options_falls_back_to_legacy_save_to_disk_py",
            "BINDERY_SAVE_TO_DISK_PY_FALLBACK_CHILD",
        ) {
            return;
        }
        let dir = crate::preferences::config_dir().unwrap();
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("save_to_disk.py"),
            "template = u'{authors}/{title}'\nformats = u'epub, pdf'\nsingle_dir = True\nsave_cover = False\n",
        )
        .unwrap();
        let loaded = Options::desktop();
        assert_eq!(loaded.template, "{authors}/{title}");
        assert_eq!(loaded.formats, "epub, pdf");
        assert!(loaded.single_dir);
        assert!(!loaded.cover);
    }
}
