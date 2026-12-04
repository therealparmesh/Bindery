//! Local calibredb list presentation and field selection.
use super::{Result, display, flag, pop_value};
use calibre_catalogue::library::Library;
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs, path::Path};
use unicode_width::UnicodeWidthStr;

const FIELDS: &[&str] = &[
    "author_sort",
    "authors",
    "comments",
    "cover",
    "formats",
    "id",
    "identifiers",
    "isbn",
    "languages",
    "last_modified",
    "pubdate",
    "publisher",
    "rating",
    "series",
    "series_index",
    "size",
    "tags",
    "template",
    "timestamp",
    "title",
    "uuid",
];

fn date(value: &Value) -> String {
    let Some(raw) = value.as_str() else {
        return "None".into();
    };
    let raw = raw.replacen(' ', "T", 1);
    if let Ok(stamp) = chrono::DateTime::parse_from_rfc3339(&raw) {
        return stamp
            .to_utc()
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d"] {
        if let Ok(v) = chrono::NaiveDateTime::parse_from_str(&raw, fmt) {
            return v
                .and_utc()
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
        }
    }
    raw
}

fn render_template(source: &str, row: &Value) -> Result<String> {
    let mut out = String::new();
    let mut rest = source;
    while let Some(start) = rest.find(['{', '}']) {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        if rest.starts_with("{{") || rest.starts_with("}}") {
            out.push(char::from(rest.as_bytes()[0]));
            rest = &rest[2..];
            continue;
        }
        if !rest.starts_with('{') {
            return Err("Unmatched closing brace in template".into());
        }
        let (expr, tail) = rest[1..]
            .split_once('}')
            .ok_or("Missing closing brace in template")?;
        rest = tail;
        let (name, spec) = expr.split_once(':').unwrap_or((expr, ""));
        let mut parts = spec.splitn(3, '|');
        let spec = parts.next().unwrap_or_default();
        let key = name.trim().replace('#', "*");
        let val = &row[&key];
        if val.is_null() {
            continue;
        }
        let v = match spec {
            "" => display(val),
            "uppercase()" => display(val).to_uppercase(),
            "lowercase()" => display(val).to_lowercase(),
            "titlecase()" => display(val)
                .split_whitespace()
                .map(|s| {
                    let mut cs = s.chars();
                    cs.next()
                        .map(|c| c.to_uppercase().to_string() + &cs.as_str().to_lowercase())
                        .unwrap_or_default()
                })
                .collect::<Vec<_>>()
                .join(" "),
            _ if spec.ends_with('f') && spec.starts_with('.') => {
                let p: usize = spec[1..spec.len() - 1].parse()?;
                if p > 64 {
                    return Err("Template precision exceeds 64".into());
                }
                format!(
                    "{:.p$}",
                    val.as_f64().ok_or("Expected numeric template field")?
                )
            }
            _ => return Err(format!("Unsupported template format {spec}").into()),
        };
        if !v.is_empty() {
            out.push_str(parts.next().unwrap_or_default());
            out.push_str(&v);
            out.push_str(parts.next().unwrap_or_default());
        }
    }
    out.push_str(rest);
    Ok(out)
}

fn cell(value: &Value, key: &str) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(b) => {
            if *b {
                "True".into()
            } else {
                "False".into()
            }
        }
        Value::Object(o) => o
            .iter()
            .map(|(k, v)| format!("{k}:{}", display(v)))
            .collect::<Vec<_>>()
            .join(", "),
        Value::Array(_) if key == "formats" => format!("[{}]", display(value)),
        _ => display(value).replace('\n', " "),
    }
}
fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = vec![];
    let mut current = String::new();
    for word in text.split_whitespace() {
        if !current.is_empty() && current.width() + 1 + word.width() > width {
            lines.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        for c in word.chars() {
            if !current.is_empty()
                && current.width() + unicode_width::UnicodeWidthChar::width(c).unwrap_or(0) > width
            {
                lines.push(std::mem::take(&mut current));
            }
            current.push(c);
        }
    }
    if !current.is_empty() {
        lines.push(current)
    }
    lines
}
fn table(rows: &[Value], keys: &[String], heading: &str, sep: &str, screen: usize) {
    let cells: Vec<Vec<_>> = rows
        .iter()
        .map(|r| keys.iter().map(|k| cell(&r[k], k)).collect())
        .collect();
    let maxima: Vec<_> = (0..keys.len())
        .map(|i| cells.iter().map(|r| r[i].width()).max().unwrap_or(0))
        .collect();
    let mut widths: Vec<_> = maxima
        .iter()
        .map(|&w| (w + 1).min(screen / keys.len()))
        .collect();
    let mut slack = screen - widths.iter().sum::<usize>();
    for (w, &m) in widths.iter_mut().zip(&maxima) {
        let add = m.saturating_sub(*w).min(slack);
        *w += add;
        slack -= add;
    }
    for (k, &w) in keys.iter().zip(&widths) {
        let label = if k == "template" { heading } else { k };
        print!(
            "{label:<width$}{sep}",
            width = w.abs_diff(sep.chars().count())
        );
    }
    println!();
    for row in cells {
        let columns: Vec<_> = row
            .iter()
            .zip(&widths)
            .map(|(c, &w)| wrap(c, w.saturating_sub(1)))
            .collect();
        let count = columns.iter().map(Vec::len).max().unwrap_or(0);
        for i in 0..count {
            for (j, col) in columns.iter().enumerate() {
                let v = col.get(i).map_or("", String::as_str);
                print!("{v}");
                if j + 1 < keys.len() {
                    print!(
                        "{}{sep}",
                        " ".repeat(widths[j].saturating_sub(v.width() + 1))
                    );
                }
            }
            println!();
        }
    }
}
fn ascii_json(rows: &[Value]) -> Result<String> {
    use std::fmt::Write;
    let pretty = serde_json::to_string_pretty(rows)?;
    let mut out = String::with_capacity(pretty.len());
    for c in pretty.chars() {
        if c.is_ascii() {
            out.push(c)
        } else {
            for unit in c.encode_utf16(&mut [0; 2]) {
                write!(out, "\\u{unit:04x}")?;
            }
        }
    }
    Ok(out)
}

pub fn run(root: &Path, mut args: Vec<String>) -> Result<()> {
    let machine = flag(&mut args, &["--for-machine"]);
    let fields =
        pop_value(&mut args, &["--fields", "-f"])?.unwrap_or_else(|| "title,authors".into());
    let filter = pop_value(&mut args, &["--search", "-s"])?.unwrap_or_default();
    let limit = pop_value(&mut args, &["--limit"])?
        .map(|v| v.parse::<i64>())
        .transpose()?
        .unwrap_or(-1);
    let sort = pop_value(&mut args, &["--sort-by"])?;
    let ascending = flag(&mut args, &["--ascending"]) || sort.is_none();
    let sort = sort.unwrap_or_else(|| "id".into());
    let sep = pop_value(&mut args, &["--separator"])?.unwrap_or_else(|| " ".into());
    let width = pop_value(&mut args, &["--line-width", "-w"])?
        .map(|v| v.parse::<isize>())
        .transpose()?
        .unwrap_or(-1);
    let heading =
        pop_value(&mut args, &["--template_heading"])?.unwrap_or_else(|| "template".into());
    let mut template = pop_value(&mut args, &["--template"])?;
    let file = pop_value(&mut args, &["--template_file", "-t"])?;
    let prefix = pop_value(&mut args, &["--prefix"])?
        .map(std::path::PathBuf::from)
        .unwrap_or(std::path::absolute(root)?);
    if !args.is_empty() {
        return Err(format!("Unknown list argument {}", args[0]).into());
    }
    let columns = calibre_catalogue::custom::descriptions(root)?;
    let mut available: BTreeSet<String> = FIELDS.iter().map(|k| k.to_string()).collect();
    for c in &columns {
        if let Some(k) = c["label"].as_str() {
            available.insert(k.replace('#', "*"));
        }
    }
    let mut keys: Vec<_> = fields
        .split(',')
        .map(|k| k.trim().to_lowercase())
        .filter(|k| !k.is_empty())
        .collect();
    let has_template = keys.iter().any(|k| k == "template");
    if has_template {
        if let Some(path) = file {
            template = Some(fs::read_to_string(path)?);
        }
        if template.as_deref().unwrap_or_default().is_empty() {
            return Err("You must provide a template".into());
        }
    } else {
        template = None;
    }
    if keys.iter().any(|k| k == "all") {
        keys = available
            .iter()
            .filter(|k| k.as_str() != "template" || has_template)
            .cloned()
            .collect();
    }
    let sorts: Vec<_> = sort.split(',').map(str::trim).collect();
    for &key in &sorts {
        if !available.contains(key) {
            return Err(format!("Unknown sort field: {key}").into());
        }
    }
    for key in &keys {
        if !available.contains(key) {
            return Err(format!("Unknown fields: {key}").into());
        }
    }
    keys.retain(|k| k != "id");
    keys.insert(0, "id".into());
    let lib = Library::open(root)?;
    let display_path = |p: std::path::PathBuf| {
        prefix
            .join(
                p.strip_prefix(&lib.root)
                    .expect("verified book path inside library"),
            )
            .to_string_lossy()
            .replace('\\', "/")
    };
    let filter = lib.search_checked(&filter)?;
    let books: Vec<_> = lib.books.iter().filter(|b| filter.matches(b)).collect();
    let mut rows = calibre_catalogue::metadata_for_books(root, books.iter().map(|b| b.id))?;
    let need = |k: &str| keys.iter().any(|s| s == k) || sorts.contains(&k) || has_template;
    for (row, b) in rows.iter_mut().zip(books) {
        row["authors"] = b
            .authors
            .iter()
            .map(|s| s.replace('&', "&&"))
            .collect::<Vec<_>>()
            .join(" & ")
            .into();
        if need("cover") {
            row["cover"] = json!(b.cover(&lib.root).map(display_path))
        }
        if need("formats") {
            row["formats"] = json!(
                b.formats
                    .iter()
                    .filter_map(|f| b.file(&lib.root, f).ok())
                    .map(display_path)
                    .collect::<Vec<_>>()
            );
        }
        row["rating"] = if row["rating"].as_f64().unwrap_or_default() > 0. {
            json!((2. * row["rating"].as_f64().unwrap()).round() as i64)
        } else {
            Value::Null
        };
        row["isbn"] = row["identifiers"]["isbn"]
            .as_str()
            .unwrap_or_default()
            .into();
        for k in ["timestamp", "last_modified", "pubdate"] {
            row[k] = date(&row[k]).into();
        }
        for k in ["series", "publisher", "comments"] {
            if row[k] == "" {
                row[k] = Value::Null;
            }
        }
        for c in &columns {
            let key = c["label"].as_str().unwrap();
            let val = row[key].clone();
            row[key.replace('#', "*")] = if c["datatype"] == "datetime" {
                date(&val).into()
            } else {
                val
            };
        }
        if let Some(t) = &template {
            row["template"] = render_template(t, row)?.into();
        }
    }
    rows.sort_by(|a, b| {
        for &k in &sorts {
            let k = match k {
                "title" => "title_sort",
                "authors" => "author_sort",
                k => k,
            };
            let (x, y) = (&a[k], &b[k]);
            let order = match (x.as_f64(), y.as_f64()) {
                (Some(x), Some(y)) => x.total_cmp(&y),
                _ if x.is_null() || y.is_null() => x.is_null().cmp(&y.is_null()).reverse(),
                _ => display(x).to_lowercase().cmp(&display(y).to_lowercase()),
            };
            if !order.is_eq() {
                return if ascending { order } else { order.reverse() };
            }
        }
        std::cmp::Ordering::Equal
    });
    if limit >= 0 {
        rows.truncate(usize::try_from(limit)?);
    }
    if machine {
        for r in &mut rows {
            r.as_object_mut()
                .unwrap()
                .retain(|k, v| keys.contains(k) && !v.is_null());
        }
        print!("{}", ascii_json(&rows)?);
    } else {
        table(
            &rows,
            &keys,
            &heading,
            &sep,
            if width > 0 {
                usize::try_from(width)?
            } else {
                std::env::var("COLUMNS")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(80)
            },
        );
    }
    Ok(())
}
