//! calibre's Save to disk filenames and companion files.
use crate::{Result, conversion, data_files::BookData, library::Book};
use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, Utc};
use serde_json::Value;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub const DEFAULT_TEMPLATE: &str = "{author_sort}/{title}/{title} - {authors}";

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
            asciiize: true,
            lowercase: false,
            underscores: false,
            update: true,
            cover: true,
            opf: true,
            extra_files: true,
        }
    }
}

fn field(m: &Value, key: &str, id: i64, timefmt: &str) -> Result<String> {
    let key = match key {
        "author" => "authors",
        "tag" => "tags",
        other => other,
    };
    let v = &m[key];
    let text = v.as_str().unwrap_or_default();
    let value = match key {
        "title" => m["title_sort"]
            .as_str()
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| crate::title_sort(text)),
        "series" => crate::title_sort(text),
        "id" => id.to_string(),
        "authors" => v
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|a| a.replace('&', "&&"))
            .collect::<Vec<_>>()
            .join(" & "),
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
        "series_index" => v
            .as_f64()
            .map(|n| {
                format!("{n:.2}")
                    .trim_end_matches('0')
                    .trim_end_matches('.')
                    .to_string()
            })
            .unwrap_or_default(),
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
            if chrono::format::StrftimeItems::new(timefmt)
                .any(|item| matches!(item, chrono::format::Item::Error))
            {
                return Err(format!("Invalid date format: {timefmt}").into());
            }
            let t = text.replace(' ', "T");
            let date = DateTime::parse_from_rfc3339(&t)
                .ok()
                .map(|d| d.to_utc())
                .or_else(|| {
                    NaiveDateTime::parse_from_str(&t, "%Y-%m-%dT%H:%M:%S%.f")
                        .ok()
                        .map(|d| d.and_utc())
                })
                .or_else(|| {
                    NaiveDate::parse_from_str(&t, "%Y-%m-%d")
                        .ok()?
                        .and_hms_opt(0, 0, 0)
                        .map(|d| d.and_utc())
                });
            date.filter(|d: &DateTime<Utc>| d.year() > 101)
                .map(|d| {
                    if key == "last_modified" {
                        d.format(timefmt).to_string()
                    } else {
                        d.with_timezone(&chrono::Local).format(timefmt).to_string()
                    }
                })
                .unwrap_or_default()
        }
        _ => match v {
            Value::Array(items) => items
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(match key {
                    "authors" => " & ",
                    "tags" => ", ",
                    _ => ",",
                }),
            Value::Number(n) => n.as_f64().map(|v| v.to_string()).unwrap_or_default(),
            Value::Bool(b) => if *b { "yes" } else { "no" }.to_owned(),
            _ => text.to_owned(),
        },
    };
    Ok(value.replace(['/', '\\'], "_"))
}

// Calibre's single-field templates support a conditional prefix and suffix
// ({series_index:0>2s| [|]}), both of which disappear when the field is empty.
fn formatted(spec: &str, value: &str) -> Result<String> {
    let mut parts = spec.splitn(3, '|');
    let fmt = parts.next().unwrap_or_default();
    let prefix = parts.next().unwrap_or_default();
    let suffix = parts.next().unwrap_or_default();
    if value.is_empty() {
        return Ok(String::new());
    }
    let v = match fmt {
        "" | "s" => value.to_owned(),
        "uppercase()" => value.to_uppercase(),
        "lowercase()" => value.to_lowercase(),
        _ => {
            let width = |s: &str| -> Result<usize> {
                let w: usize = s.parse()?;
                if w > 1024 {
                    return Err("Template width exceeds 1024".into());
                }
                Ok(w)
            };
            if let Some(d) = fmt.strip_suffix('d') {
                let w = if d.is_empty() { 0 } else { width(d)? };
                let n: i64 = value.parse()?;
                if d.starts_with('0') {
                    format!("{n:0w$}")
                } else {
                    format!("{n:w$}")
                }
            } else if let Some(f) = fmt.strip_prefix('.').and_then(|v| v.strip_suffix('f')) {
                let p = width(f)?;
                let n: f64 = value.parse()?;
                format!("{n:.p$}")
            } else {
                let align = fmt.trim_end_matches('s');
                let (pad, direction, digits) = if let Some(d) = align.strip_prefix('>') {
                    (' ', '>', d)
                } else if let Some(d) = align.strip_prefix('<') {
                    (' ', '<', d)
                } else if let Some((p, w)) = align
                    .split_once('>')
                    .filter(|(p, _)| p.chars().count() == 1)
                {
                    (p.chars().next().unwrap(), '>', w)
                } else {
                    return Err(format!("Unsupported save template format: {fmt}").into());
                };
                let padding = pad
                    .to_string()
                    .repeat(width(digits)?.saturating_sub(value.chars().count()));
                if direction == '>' {
                    format!("{padding}{value}")
                } else {
                    format!("{value}{padding}")
                }
            }
        }
    };
    Ok(format!("{prefix}{v}{suffix}"))
}

fn render(m: &Value, id: i64, opts: &Options) -> Result<String> {
    let mut rest = opts.template.as_str();
    let mut output = String::new();
    while let Some(i) = rest.find(['{', '}']) {
        output.push_str(&rest[..i]);
        rest = &rest[i..];
        if rest.starts_with("{{") || rest.starts_with("}}") {
            output.push(char::from(rest.as_bytes()[0]));
            rest = &rest[2..];
            continue;
        }
        if !rest.starts_with('{') {
            return Err("Unmatched } in save template".into());
        }
        let (field_spec, remaining) = rest[1..]
            .split_once('}')
            .ok_or("Unclosed field in save template")?;
        let (key, spec) = field_spec.split_once(':').unwrap_or((field_spec, ""));
        output.push_str(&formatted(
            spec,
            &field(m, &key.to_lowercase(), id, &opts.timefmt)?,
        )?);
        rest = remaining;
    }
    output.push_str(rest);
    Ok(output.split_whitespace().collect::<Vec<_>>().join(" "))
}

fn sanitize(raw: &str, opts: &Options) -> String {
    let mut s = if opts.asciiize {
        deunicode::deunicode(raw)
    } else {
        raw.into()
    };
    s = s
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
    s = s.replace("..", "_");
    if s.ends_with('.') {
        s.pop();
        s.push('_')
    }
    if s.starts_with('.') {
        s.replace_range(..1, "_")
    }
    if opts.lowercase {
        s = s.to_lowercase()
    }
    if opts.underscores {
        s = s.replace(' ', "_")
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
fn components(m: &Value, id: i64, opts: &Options, limit: usize) -> Result<Vec<String>> {
    let mut parts: Vec<String> = render(m, id, opts)?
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
        let len = |s: &str| {
            if cfg!(any(windows, target_os = "macos")) {
                2 + 2 * s.encode_utf16().count()
            } else {
                s.len()
            }
        };
        while len(p) > 254 {
            *p = shortened(p, 2.max((len(p) - 254) / 2));
        }
    }
    let full = parts.iter().map(|p| p.chars().count()).sum::<usize>() + parts.len() - 1;
    if full > limit {
        let originals = parts.clone();
        let mut excess = full - limit;
        loop {
            for (p, original) in parts.iter_mut().zip(&originals) {
                let delta = (original.chars().count() * excess).div_ceil(full);
                *p = shortened(original, delta).trim().to_owned();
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

pub struct Destination {
    pub directory: PathBuf,
    stem: String,
}
impl Destination {
    pub fn new(out: &Path, m: &Value, id: i64, opts: &Options) -> Result<Self> {
        fs::create_dir_all(out)?;
        let root = out.canonicalize()?;
        let limit = (if cfg!(windows) { 240usize } else { 1009usize }).saturating_sub(
            root.to_string_lossy()
                .trim_start_matches(r"\\?\")
                .chars()
                .count(),
        );
        if limit < 5 {
            return Err("Export directory path is too long".into());
        }
        let mut parts = components(m, id, opts, limit)?;
        let stem = parts.pop().unwrap();
        let mut directory = root;
        for part in parts {
            directory = crate::journal::path_inside(&directory, Path::new(&part))?;
            fs::create_dir_all(&directory)?;
        }
        Ok(Self { directory, stem })
    }
    pub fn format(&self, ext: &str, mut copy: impl FnMut(&Path) -> Result<()>) -> Result<()> {
        if ext.is_empty() || !ext.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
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
    pub fn companions(&self, cover: Option<&[u8]>, opf: Option<&[u8]>) -> Result<()> {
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
    pub fn includes(&self, f: &str) -> bool {
        self.formats.eq_ignore_ascii_case("all")
            || self
                .formats
                .split(',')
                .any(|s| s.trim().eq_ignore_ascii_case(f))
    }
    pub fn save_book(&self, root: &Path, book: &Book, out: &Path) -> Result<()> {
        fs::create_dir_all(out)?;
        if out.canonicalize()?.starts_with(root.canonicalize()?) {
            return Err("Choose an export directory outside the library".into());
        }
        let m = crate::metadata(root, book.id)?;
        let dest = Destination::new(out, &m, book.id, self)?;
        let cover = if self.cover {
            book.cover(root).map(fs::read).transpose()?
        } else {
            None
        };
        let opf = if self.opf {
            Some(crate::backup_opf(root, book.id)?)
        } else {
            None
        };
        dest.companions(cover.as_deref(), opf.as_deref())?;
        if self.extra_files {
            BookData::open(root, book.id)?.export(&dest.directory)?;
        }
        for f in book.formats.iter().filter(|f| self.includes(&f.name)) {
            let src = book.file(root, f)?;
            dest.format(&f.name, |p| {
                fs::copy(&src, p)?;
                if self.update && conversion::can_embed(p) {
                    conversion::embed_export(&m, p, cover.as_deref())?;
                }
                Ok(())
            })?;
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
}
