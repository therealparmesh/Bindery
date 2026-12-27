//! Generate a portable catalogue from one snapshot of the selected library records.
use crate::{Result, custom, read_metadata};
use chrono::{DateTime, Datelike, Local, Utc};
use rusqlite::params;
use serde_json::Value;
use std::{
    fmt::Write as _,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
};

const STANDARD: &[&str] = &[
    "author_sort",
    "authors",
    "comments",
    "cover",
    "formats",
    "id",
    "identifiers",
    "isbn",
    "languages",
    "library_name",
    "pubdate",
    "publisher",
    "rating",
    "series",
    "series_index",
    "size",
    "tags",
    "timestamp",
    "title",
    "title_sort",
    "uuid",
];

fn xml(s: &str) -> String {
    bindery_formats::escape_xml_text(s)
}

/// Escape XHTML text content without converting quotes/apostrophes to entities, avoiding
/// double-escaping by `ebook-rs`'s KEPUB text serializer.
fn xhtml_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if c >= ' ' && !matches!(c, '\u{fffe}' | '\u{ffff}') => out.push(c),
            _ => {}
        }
    }
    out
}

fn attr(s: &str) -> String {
    bindery_formats::escape_xml_text(s)
        .replace('\n', "&#10;")
        .replace('\r', "&#13;")
        .replace('\t', "&#9;")
}

fn parse_utc_datetime(raw: &str) -> Option<(DateTime<Utc>, bool)> {
    let trimmed = raw.trim();
    (!crate::is_undefined_datetime(trimmed))
        .then(|| crate::metadata::parse_utc_preserving_midnight(trimmed))
        .flatten()
        .filter(|(dt, _)| dt.year() > 101)
}

fn date(raw: &str) -> String {
    let trimmed = raw.trim();
    if crate::is_undefined_datetime(trimmed) {
        return String::new();
    }
    let Some((time, utc_midnight)) =
        crate::metadata::parse_utc_preserving_midnight(trimmed).filter(|(dt, _)| dt.year() > 101)
    else {
        return raw.to_owned();
    };
    if utc_midnight {
        return format!("{}+00:00", time.format("%Y-%m-%dT%H:%M:%S"));
    }
    let time = time.with_timezone(&Local);
    let offset = time.offset().local_minus_utc();
    let secs = offset.unsigned_abs();
    let mut s = format!(
        "{}{}{:02}:{:02}",
        time.format("%Y-%m-%dT%H:%M:%S"),
        if offset < 0 { '-' } else { '+' },
        secs / 3600,
        secs / 60 % 60
    );
    if !secs.is_multiple_of(60) {
        write!(s, ":{:02}", secs % 60).unwrap()
    }
    s
}

fn strings(v: &Value) -> impl Iterator<Item = &str> {
    v.as_array().into_iter().flatten().filter_map(Value::as_str)
}

fn scalar(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Array(_) => strings(v).collect::<Vec<_>>().join(", "),
        Value::Bool(v) => if *v { "True" } else { "False" }.into(),
        _ => v.to_string(),
    }
}

struct Entry {
    meta: Value,
    paths: Vec<PathBuf>,
    cover: Option<PathBuf>,
}

impl Entry {
    fn field(&self, key: &str, library: &str, custom_cols: &[custom::Column]) -> String {
        let m = &self.meta;
        if key.starts_with('#')
            && let Some(col) = custom_cols.iter().find(|c| c.key == key)
        {
            return match col.kind.as_str() {
                "rating" => m[key]
                    .as_f64()
                    .filter(|v| *v > 0.0)
                    .map(|v| (v / 2.0).to_string())
                    .unwrap_or_default(),
                "datetime" => date(m[key].as_str().unwrap_or_default()),
                _ if col.display["is_names"] == true && m[key].is_array() => {
                    strings(&m[key]).collect::<Vec<_>>().join(" & ")
                }
                _ => scalar(&m[key]),
            };
        }
        match key {
            "cover" => self
                .cover
                .as_deref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            "library_name" => library.to_owned(),
            "isbn" => m["identifiers"]["isbn"]
                .as_str()
                .unwrap_or_default()
                .chars()
                .filter(|c| c.is_ascii_digit() || matches!(c, 'x' | 'X' | '-'))
                .map(|c| c.to_ascii_uppercase())
                .collect(),
            "identifiers" => m["identifiers"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(k, v)| Some(format!("{k}:{}", v.as_str()?)))
                .collect::<Vec<_>>()
                .join(","),
            "formats" => strings(&m["formats"])
                .map(str::to_ascii_lowercase)
                .collect::<Vec<_>>()
                .join(", "),
            "authors" => strings(&m["authors"]).collect::<Vec<_>>().join(" & "),
            "languages" => strings(&m["languages"]).collect::<Vec<_>>().join(","),
            "rating" => m["rating"]
                .as_f64()
                .filter(|v| *v != 0.)
                .map(|v| v.to_string())
                .unwrap_or_default(),
            "series_index" if m["series"].as_str().unwrap_or_default().trim().is_empty() => {
                String::new()
            }
            "timestamp" | "pubdate" => date(m[key].as_str().unwrap_or_default()),
            _ => scalar(&m[key]),
        }
    }
}

fn render_html_element_md(el_ref: scraper::ElementRef<'_>, out: &mut String) {
    let push_children = |parent: scraper::ElementRef<'_>, buf: &mut String| {
        for child in parent.children() {
            match child.value() {
                scraper::Node::Text(text) => {
                    let mut prev_ws = buf.ends_with([' ', '\n', '\t']);
                    for ch in text.chars() {
                        if ch.is_whitespace() {
                            if !prev_ws {
                                buf.push(' ');
                                prev_ws = true;
                            }
                        } else {
                            buf.push(ch);
                            prev_ws = false;
                        }
                    }
                }
                scraper::Node::Element(_) => {
                    if let Some(child_el) = scraper::ElementRef::wrap(child) {
                        render_html_element_md(child_el, buf);
                    }
                }
                _ => {}
            }
        }
    };
    let el = el_ref.value();
    let tag = el.name().to_ascii_lowercase();
    if matches!(tag.as_str(), "script" | "style") {
        return;
    }
    match tag.as_str() {
        "br" => {
            while out.ends_with(' ') {
                out.pop();
            }
            out.push('\n');
        }
        "hr" => {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str("---\n");
        }
        "b" | "strong" => {
            let mut inner = String::new();
            push_children(el_ref, &mut inner);
            let t = inner.trim();
            if !t.is_empty() {
                out.push_str("**");
                out.push_str(t);
                out.push_str("**");
            }
        }
        "i" | "em" => {
            let mut inner = String::new();
            push_children(el_ref, &mut inner);
            let t = inner.trim();
            if !t.is_empty() {
                out.push('*');
                out.push_str(t);
                out.push('*');
            }
        }
        "a" => {
            let mut inner = String::new();
            push_children(el_ref, &mut inner);
            let t = inner.trim();
            let href = el.attr("href").map(str::trim).filter(|s| !s.is_empty());
            match (t.is_empty(), href) {
                (false, Some(h)) if h != t => {
                    let _ = write!(out, "[{t}]({h})");
                }
                (false, _) => out.push_str(t),
                (true, Some(h)) => out.push_str(h),
                (true, None) => {}
            }
        }
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let level = usize::from(tag.as_bytes()[1] - b'0');
            let mut inner = String::new();
            push_children(el_ref, &mut inner);
            let t = inner.trim();
            if !t.is_empty() {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                for _ in 0..level {
                    out.push('#');
                }
                out.push(' ');
                out.push_str(t);
                out.push_str("\n\n");
            }
        }
        "li" => {
            let mut inner = String::new();
            push_children(el_ref, &mut inner);
            let t = inner.trim();
            if !t.is_empty() {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str("- ");
                out.push_str(t);
                out.push('\n');
            }
        }
        "p" | "div" | "blockquote" => {
            let mut inner = String::new();
            push_children(el_ref, &mut inner);
            let t = inner.trim();
            if !t.is_empty() {
                if !out.is_empty() && !out.ends_with("\n\n") {
                    if !out.ends_with('\n') {
                        out.push('\n');
                    }
                    out.push('\n');
                }
                out.push_str(t);
                out.push_str("\n\n");
            }
        }
        _ => push_children(el_ref, out),
    }
}

fn html_to_markdown(value: &str) -> String {
    let doc = scraper::Html::parse_fragment(value);
    let mut out = String::new();
    render_html_element_md(doc.root_element(), &mut out);
    let mut cleaned = String::with_capacity(out.len());
    let mut blank_run = 0usize;
    for line in out.lines() {
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            blank_run += 1;
            if blank_run == 1 && !cleaned.is_empty() {
                cleaned.push('\n');
            }
        } else {
            blank_run = 0;
            if !cleaned.is_empty() {
                cleaned.push('\n');
            }
            cleaned.push_str(trimmed);
        }
    }
    cleaned.trim().to_owned()
}

fn csv_text(value: &str, is_comments: bool) -> String {
    let value = value.trim_end_matches('\r');
    let trimmed = value.trim();
    let looks_html = trimmed.starts_with('<') && trimmed.ends_with('>')
        || (is_comments && trimmed.contains('<') && trimmed.contains('>'));
    let plain = if looks_html {
        html_to_markdown(trimmed)
    } else {
        value.replace("\r\n", "\n")
    };
    format!("\"{}\"", plain.replace('"', "\"\""))
}
fn html_to_text(value: &str) -> String {
    let doc = scraper::Html::parse_fragment(value);
    doc.root_element()
        .text()
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ")
}

fn xml_record(
    out: &mut String,
    b: &Entry,
    fields: &[String],
    library: &str,
    custom_cols: &[custom::Column],
) {
    let has = |k: &str| fields.iter().any(|f| f == k);
    let field = |k: &str| xml(&b.field(k, library, custom_cols));
    let m = &b.meta;
    out.push_str("  <record>\n");
    for key in fields.iter().filter(|s| s.starts_with('#')) {
        let tag = key.replace('#', "_");
        let v = &m[key.as_str()];
        let text = if v.is_null() {
            "None".into()
        } else if let Some(a) = v.as_array() {
            format!(
                "[{}]",
                a.iter()
                    .map(|x| format!("'{}'", scalar(x).replace('\\', "\\\\").replace('\'', "\\'")))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        } else {
            scalar(v)
        };
        writeln!(out, "    <{tag}>{}</{tag}>", xml(&text)).unwrap();
    }
    for k in [
        "id",
        "uuid",
        "publisher",
        "rating",
        "size",
        "isbn",
        "identifiers",
    ] {
        if has(k) {
            let v = field(k);
            if !v.is_empty() && !(k == "size" && v == "0") {
                writeln!(out, "    <{k}>{v}</{k}>").unwrap();
            }
        }
    }
    if has("title") {
        writeln!(
            out,
            "    <title sort=\"{}\">{}</title>",
            attr(&b.field("title_sort", library, custom_cols)),
            field("title")
        )
        .unwrap();
    }
    if has("authors") {
        writeln!(
            out,
            "    <authors sort=\"{}\">",
            attr(&b.field("author_sort", library, custom_cols))
        )
        .unwrap();
        for a in strings(&m["authors"]) {
            writeln!(out, "      <author>{}</author>", xml(a)).unwrap();
        }
        out.push_str("    </authors>\n");
    }
    for k in ["timestamp", "pubdate"] {
        if has(k) {
            let v = field(k);
            if !v.is_empty() {
                writeln!(out, "    <{k}>{v}</{k}>").unwrap();
            }
        }
    }
    if has("tags") && strings(&m["tags"]).next().is_some() {
        out.push_str("    <tags>\n");
        for tag in strings(&m["tags"]) {
            writeln!(out, "      <tag>{}</tag>", xml(tag)).unwrap();
        }
        out.push_str("    </tags>\n");
    }
    if has("comments") {
        let v = field("comments");
        if !v.is_empty() {
            writeln!(out, "    <comments>{v}</comments>").unwrap();
        }
    }
    if has("series") {
        let v = field("series");
        if !v.is_empty() {
            writeln!(
                out,
                "    <series index=\"{}\">{v}</series>",
                attr(&b.field("series_index", library, custom_cols)),
            )
            .unwrap();
        }
    }
    for k in ["languages", "cover"] {
        if has(k) {
            let v = field(k);
            if !v.is_empty() {
                writeln!(out, "    <{k}>{v}</{k}>").unwrap();
            }
        }
    }
    if has("formats") && !b.paths.is_empty() {
        out.push_str("    <formats>\n");
        for p in &b.paths {
            writeln!(
                out,
                "      <format>{}</format>",
                xml(&p.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/"))
            )
            .unwrap();
        }
        out.push_str("    </formats>\n");
    }
    if has("library_name") {
        writeln!(out, "    <library_name>{}</library_name>", xml(library)).unwrap();
    }
    out.push_str("  </record>\n");
}

fn bibtex_escape(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let text = text.replace("&mdash;", "{---}").replace("&ndash;", "{--}");
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("{\"}"),
            '~' => out.push_str("{\\char`\\~}"),
            '#' | '&' | '%' | '_' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

fn bibtex_validate_key(text: &str) -> String {
    text.chars()
        .filter(|c| {
            !matches!(
                c,
                ' ' | '"' | '@' | '\'' | ',' | '#' | '}' | '{' | '~' | '%' | '&' | '$' | '^'
            )
        })
        .collect()
}

fn bibtex_strip_unmatched(text: &str, open: char, close: char) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut stack = Vec::new();
    let mut remove = vec![false; chars.len()];
    for (i, &c) in chars.iter().enumerate() {
        if c == open {
            stack.push(i);
        } else if c == close && stack.pop().is_none() {
            remove[i] = true;
        }
    }
    for i in stack {
        remove[i] = true;
    }
    chars
        .into_iter()
        .enumerate()
        .filter_map(|(i, c)| (!remove[i]).then_some(c))
        .collect()
}

fn bibtex_record(
    out: &mut String,
    b: &Entry,
    fields: &[String],
    library: &str,
    custom_cols: &[custom::Column],
) {
    let m = &b.meta;
    let has_title = m["title"].as_str().is_some_and(|s| !s.is_empty());
    let has_authors = strings(&m["authors"]).next().is_some();
    let has_publisher = m["publisher"].as_str().is_some_and(|s| !s.is_empty());
    let pubdate = m["pubdate"].as_str().and_then(parse_utc_datetime);
    let kind = if has_title && has_authors && has_publisher && pubdate.is_some() {
        "@book{"
    } else {
        "@misc{"
    };
    let first_author = strings(&m["authors"]).next().unwrap_or_default();
    let raw_key = format!(
        "{}{}",
        deunicode::deunicode(first_author),
        m["id"].as_i64().unwrap_or_default()
    );
    let citation = bibtex_escape(&bibtex_validate_key(&raw_key));
    let mut parts = vec![format!("{kind} {citation}")];

    for key in fields {
        match key.as_str() {
            "authors" => {
                let list: Vec<_> = strings(&m["authors"]).collect();
                if !list.is_empty() {
                    parts.push(format!(
                        "author = \"{}\"",
                        bibtex_escape(&list.join(" and "))
                    ));
                }
            }
            "languages" => {
                let v = b.field("languages", library, custom_cols);
                if !v.is_empty() {
                    parts.push(format!("language = \"{v}\""));
                }
            }
            "id" => {
                if let Some(id) = m["id"].as_i64() {
                    parts.push(format!("calibreid = \"{id}\""));
                }
            }
            "rating" => {
                if let Some(r) = m["rating"].as_f64().filter(|v| *v != 0.) {
                    parts.push(format!("rating = \"{}\"", (r * 2.0).round() as i64));
                }
            }
            "size" => {
                if let Some(sz) = m["size"].as_i64() {
                    parts.push(format!("size = \"{sz} octets\""));
                }
            }
            "tags" => {
                let list: Vec<_> = strings(&m["tags"]).collect();
                if !list.is_empty() {
                    parts.push(format!("tags = \"{}\"", bibtex_escape(&list.join(", "))));
                }
            }
            "comments" => {
                let v = b.field("comments", library, custom_cols);
                if !v.is_empty() {
                    let v = v.replace("\r\n", " ").replace('\n', " ");
                    let v = if v.contains('<') && v.contains('>') {
                        html_to_text(&v).trim().to_owned()
                    } else {
                        v
                    };
                    let v = bibtex_strip_unmatched(&v, '{', '}');
                    parts.push(format!("note = \"{}\"", bibtex_escape(&v)));
                }
            }
            "isbn" => {
                let v = b.field("isbn", library, custom_cols);
                if !v.is_empty() {
                    parts.push(format!("isbn = \"{}\"", format_isbn_bibtex(&v)));
                }
            }
            "identifiers" => {
                let v = b.field("identifiers", library, custom_cols);
                if !v.is_empty() {
                    parts.push(format!("identifiers = \"{}\"", bibtex_escape(&v)));
                }
            }
            "formats" => {
                if !b.paths.is_empty() {
                    let fmts: Vec<_> = b
                        .paths
                        .iter()
                        .filter_map(|p| p.extension().and_then(|e| e.to_str()))
                        .map(str::to_ascii_lowercase)
                        .collect();
                    parts.push(format!("formats = \"{}\"", fmts.join(", ")));
                    let files: Vec<_> = b
                        .paths
                        .iter()
                        .map(|p| {
                            let ext = p
                                .extension()
                                .and_then(|e| e.to_str())
                                .unwrap_or_default()
                                .to_ascii_uppercase();
                            format!(":{}:{ext}", p.display())
                        })
                        .collect();
                    parts.push(format!("file = \"{}\"", files.join(", ")));
                }
            }
            "series_index" => {
                if m["series"].as_str().is_some_and(|s| !s.trim().is_empty())
                    && let Some(idx) = m["series_index"].as_f64()
                {
                    parts.push(format!("volume = \"{}\"", idx as i64));
                }
            }
            "timestamp" => {
                if let Some((dt, _)) = m["timestamp"].as_str().and_then(parse_utc_datetime) {
                    parts.push(format!("timestamp = \"{}\"", dt.format("%Y-%m-%d")));
                }
            }
            "pubdate" => {
                if let Some((dt, utc_midnight)) = pubdate {
                    if utc_midnight {
                        parts.push(format!("year = \"{}\"", dt.year()));
                        parts.push(format!(
                            "month = \"{}\"",
                            bibtex_escape(&dt.format("%b").to_string())
                        ));
                    } else {
                        let local = dt.with_timezone(&Local);
                        parts.push(format!("year = \"{}\"", local.year()));
                        parts.push(format!(
                            "month = \"{}\"",
                            bibtex_escape(&local.format("%b").to_string())
                        ));
                    }
                }
            }
            k if k.starts_with('#') => {
                let mut s = b.field(k, library, custom_cols);
                if !s.is_empty() {
                    if custom_cols
                        .iter()
                        .find(|c| c.key == k)
                        .is_some_and(|c| c.kind == "comments")
                    {
                        s = s.replace("\r\n", " ").replace('\n', " ");
                        if s.contains('<') && s.contains('>') {
                            s = html_to_text(&s).trim().to_owned();
                        }
                        s = bibtex_strip_unmatched(&s, '{', '}');
                    }
                    parts.push(format!("custom_{} = \"{}\"", &k[1..], bibtex_escape(&s)));
                }
            }
            k => {
                let v = b.field(k, library, custom_cols);
                if !v.is_empty() {
                    parts.push(format!("{k} = \"{}\"", bibtex_escape(&v)));
                }
            }
        }
    }
    out.push_str(&parts.join(",\n    "));
    out.push_str(" }\n\n");
}

fn format_isbn_bibtex(raw: &str) -> String {
    let digits: String = raw
        .chars()
        .filter(|c| c.is_ascii_digit() || matches!(c, 'x' | 'X'))
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if digits.len() == 10 {
        format!(
            "{}-{}-{}-{}",
            &digits[..2],
            &digits[2..6],
            &digits[6..9],
            &digits[9..10]
        )
    } else if digits.len() == 13 {
        format!(
            "{}-{}-{}-{}-{}",
            &digits[..3],
            &digits[3..5],
            &digits[5..9],
            &digits[9..12],
            &digits[12..13]
        )
    } else {
        raw.to_owned()
    }
}

pub fn generate(
    root: &Path,
    ids: &[i64],
    path: &Path,
    title: &str,
    columns: &str,
    sort: &str,
) -> Result<()> {
    let parent = crate::destination_parent(path).canonicalize()?;
    let root = root.canonicalize()?;
    if parent.starts_with(&root) {
        return Err("Save the catalogue outside the managed library".into());
    }
    crate::journal::recover(&root)?;
    let ext = bindery_formats::format(path).unwrap_or_default();
    if !matches!(
        ext.as_str(),
        "csv" | "xml" | "bib" | "epub" | "kepub" | "azw3" | "mobi" | "pdf"
    ) {
        return Err("Choose CSV, XML, BIB, EPUB, KEPUB, AZW3, MOBI or PDF".into());
    }
    if !matches!(
        sort,
        "id" | "title_sort" | "author_sort" | "rating" | "size" | "timestamp"
    ) {
        return Err(format!("Unknown catalogue sort field: {sort}").into());
    }
    let mut db = crate::connect_read(&root)?;
    let tx = db.transaction()?;
    let custom_cols = custom::columns(&tx)?;
    let mut available = STANDARD.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let mut custom_fields = Vec::new();
    for col in &custom_cols {
        if col.kind == "series" {
            custom_fields.push(format!("{}_index", col.key));
        }
        custom_fields.push(col.key.clone());
    }
    custom_fields.sort();
    available.extend(custom_fields);
    let fields = if columns.trim() == "all" {
        available.clone()
    } else {
        columns.split(',').map(|s| s.trim().to_string()).collect()
    };
    if let Some(key) = fields.iter().find(|s| !available.contains(s)) {
        return Err(format!("Unknown catalogue field: {key}").into());
    }
    let mut books = Vec::with_capacity(ids.len());
    let mut files =
        tx.prepare("SELECT name, lower(format) FROM data WHERE book=? ORDER BY format")?;
    for &id in ids {
        let m = read_metadata(&tx, id)?;
        let dir = crate::journal::path_inside(
            &root,
            Path::new(m["path"].as_str().ok_or("Missing book folder")?),
        )?;
        let raw_files: Vec<(String, String)> = files
            .query_map(params![id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut paths = Vec::with_capacity(raw_files.len());
        for (name, ext_name) in raw_files {
            if let Ok(p) =
                crate::journal::path_inside(&dir, Path::new(&format!("{name}.{ext_name}")))
            {
                paths.push(p);
            }
        }
        let cover = dir.join("cover.jpg");
        books.push(Entry {
            meta: m,
            paths,
            cover: cover.is_file().then_some(cover),
        });
    }
    drop(files);
    tx.commit()?;
    books.sort_by(|a, b| {
        let x = &a.meta[sort];
        let y = &b.meta[sort];
        if x.is_number() || y.is_number() {
            x.as_f64()
                .unwrap_or(0.)
                .total_cmp(&y.as_f64().unwrap_or(0.))
        } else {
            scalar(x).to_lowercase().cmp(&scalar(y).to_lowercase())
        }
        .then_with(|| a.meta["id"].as_i64().cmp(&b.meta["id"].as_i64()))
    });
    let lib = root
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let mut out = String::new();
    let mut tmp = tempfile::Builder::new()
        .suffix(&format!(".{ext}"))
        .tempfile_in(parent)?;
    match ext.as_str() {
        "csv" => {
            out.push('\u{feff}');
            writeln!(out, "{}", fields.join(",")).unwrap();
            for b in &books {
                writeln!(
                    out,
                    "{}",
                    fields
                        .iter()
                        .map(|k| {
                            let is_comments = k == "comments"
                                || custom_cols
                                    .iter()
                                    .find(|c| c.key == *k)
                                    .is_some_and(|c| c.kind == "comments");
                            csv_text(&b.field(k, lib, &custom_cols), is_comments)
                        })
                        .collect::<Vec<_>>()
                        .join(",")
                )
                .unwrap();
            }
        }
        "xml" => {
            out.push_str("<?xml version='1.0' encoding='utf-8'?>\n");
            let attribute = if title.is_empty() {
                String::new()
            } else {
                format!(" title=\"{}\"", attr(title))
            };
            writeln!(out, "<calibredb{attribute}>").unwrap();
            for b in &books {
                xml_record(&mut out, b, &fields, lib, &custom_cols)
            }
            out.push_str("</calibredb>\n");
        }
        "bib" => {
            let now = Local::now().format("%A, %d. %B %Y %H:%M");
            writeln!(
                out,
                "@preamble{{\"This catalog of {} entries was generated by calibre on {now}\"}}\n",
                books.len()
            )
            .unwrap();
            for b in &books {
                bibtex_record(&mut out, b, &fields, lib, &custom_cols);
            }
        }
        _ => {
            if books.is_empty() {
                return Err("No books match the catalogue selection".into());
            }
            let title = xhtml_text(title);
            write!(out,"<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><meta charset=\"utf-8\"/><title>{title}</title></head><body><h1>{title}</h1>").unwrap();
            for b in &books {
                writeln!(
                    out,
                    "<h2>{}</h2><dl>",
                    xhtml_text(&b.field("title", lib, &custom_cols))
                )
                .unwrap();
                for k in fields.iter().filter(|s| s.as_str() != "title") {
                    let mut v = b.field(k, lib, &custom_cols);
                    if v.is_empty() {
                        continue;
                    }
                    let is_comments = k == "comments"
                        || custom_cols
                            .iter()
                            .find(|c| c.key == *k)
                            .is_some_and(|c| c.kind == "comments");
                    if is_comments {
                        v = html_to_text(&v);
                    }
                    writeln!(out, "<dt>{}</dt><dd>{}</dd>", xhtml_text(k), xhtml_text(&v)).unwrap();
                }
                out.push_str("</dl>");
            }
            out.push_str("</body></html>");
            let work = tempfile::tempdir()?;
            let source = work.path().join("catalogue.html");
            fs::write(&source, &out)?;
            let output = work.path().join(format!("catalogue.{ext}"));
            bindery_formats::convert(&source, &output)?;
            std::io::copy(&mut fs::File::open(output)?, tmp.as_file_mut())?;
            out.clear();
        }
    }
    tmp.write_all(out.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_midnight_pubdate_does_not_shift_day_or_year_in_western_timezones() {
        if !crate::run_in_subprocess(
            "catalog::tests::utc_midnight_pubdate_does_not_shift_day_or_year_in_western_timezones",
            "BINDERY_CATALOG_TZ_CHILD",
            |cmd| {
                cmd.env("TZ", "PST8PDT");
            },
        ) {
            return;
        }

        assert_eq!(
            date("2024-01-01 00:00:00+00:00"),
            "2024-01-01T00:00:00+00:00"
        );
        let entry = Entry {
            meta: serde_json::json!({
                "id": 1,
                "title": "New Year Book",
                "authors": ["Jane Doe"],
                "publisher": "Press",
                "pubdate": "2024-01-01 00:00:00+00:00",
            }),
            paths: vec![],
            cover: None,
        };
        let mut out = String::new();
        bibtex_record(
            &mut out,
            &entry,
            &["title".into(), "authors".into(), "pubdate".into()],
            "Lib",
            &[],
        );
        assert!(out.contains("year = \"2024\""), "{out}");
        assert!(out.contains("month = \"Jan\""), "{out}");
    }

    #[test]
    fn undefined_date_sentinels_are_suppressed_in_catalog_output() {
        for sentinel in [
            "",
            "None",
            "0101",
            "0100-12-31",
            "0100-12-31 18:00",
            "0100-12-31 18:00:00-0600",
            "0100-12-31T18:00:00-06:00",
        ] {
            assert_eq!(date(sentinel), "", "date({sentinel:?})");
            assert_eq!(
                parse_utc_datetime(sentinel),
                None,
                "parse_utc_datetime({sentinel:?})"
            );
        }
    }

    #[test]
    fn kepub_catalog_generates_valid_xhtml_with_kobo_spans() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        crate::create(&lib).unwrap();
        let src = dir.path().join("sample.txt");
        fs::write(&src, "Catalogue body.").unwrap();
        let id = crate::add(
            &lib,
            &src,
            &crate::Import {
                title: "Ender's Game".into(),
                authors: vec!["Orson Scott Card".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let out = dir.path().join("Catalogue.kepub.epub");
        generate(&lib, &[id], &out, "My Catalogue", "title,authors", "id").unwrap();
        let archive = bindery_formats::ebook_rs::EpubArchive::open(&out).unwrap();
        let chap = archive
            .list_files()
            .into_iter()
            .find(|n| n.ends_with(".xhtml") && !n.ends_with("nav.xhtml"))
            .expect("missing catalog chapter");
        let xml = archive.read_string(&chap).unwrap();
        let doc = bindery_formats::parse_xml_dtd(&xml).expect("catalog KEPUB must be valid XHTML");
        assert!(xml.contains("koboSpan"), "expected KEPUB markup: {xml}");
        assert!(
            doc.descendants()
                .filter_map(|n| n.text())
                .any(|t| t == "Ender's Game")
                && !xml.contains("&amp;apos;"),
            "apostrophe must not be double-escaped: {xml}"
        );
    }

    #[test]
    fn entry_field_suppresses_series_index_without_series_and_preserves_lowercase_x_isbn() {
        let without_series = Entry {
            meta: serde_json::json!({
                "id": 1,
                "title": "Standalone",
                "authors": ["Author"],
                "series": "",
                "series_index": 1.0,
                "identifiers": { "isbn": "0-201-61622-x" },
            }),
            paths: vec![],
            cover: None,
        };
        assert_eq!(without_series.field("series_index", "Lib", &[]), "");
        assert_eq!(without_series.field("isbn", "Lib", &[]), "0-201-61622-X");

        let mut bib = String::new();
        bibtex_record(
            &mut bib,
            &without_series,
            &["title".into(), "isbn".into(), "series_index".into()],
            "Lib",
            &[],
        );
        assert!(bib.contains("isbn = \"02-0161-622-X\""), "{bib}");
        assert!(!bib.contains("volume ="), "{bib}");

        let with_series = Entry {
            meta: serde_json::json!({
                "id": 2,
                "title": "Sequel",
                "series": "Saga",
                "series_index": 2.5,
                "identifiers": { "isbn": "020161622x" },
            }),
            paths: vec![],
            cover: None,
        };
        assert_eq!(with_series.field("series_index", "Lib", &[]), "2.5");
        assert_eq!(with_series.field("isbn", "Lib", &[]), "020161622X");
    }
}
