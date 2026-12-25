use super::{Context, Result, collator, compare, compare_with, number, regex, truth};
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet};

pub(super) fn has_empty_argument(name: &str) -> bool {
    matches!(
        name,
        "first_non_empty" | "strcat" | "and" | "or" | "add" | "multiply"
    )
}
fn fmt_num(v: f64) -> String {
    if v == 0.0 { 0.0 } else { v }.to_string()
}

// Arithmetic functions return Python float text. JSON's shortest decimal
// conversion keeps .0 and rounds halfway values to even. Python switches to
// scientific notation below 1e-4 and pads the exponent to at least two digits.
fn float_text(value: f64) -> String {
    let Some(number) = serde_json::Number::from_f64(value) else {
        return value.to_string().to_ascii_lowercase();
    };
    if value != 0.0 && value.abs() < 1e-4 {
        let scientific = format!("{value:e}");
        if let Some((mantissa, exponent)) = scientific.split_once("e-") {
            return format!("{mantissa}e-{exponent:0>2}");
        }
    }
    number.to_string()
}

fn list_joiner(sep: &str) -> &str {
    if sep == "," { ", " } else { sep }
}
fn list_filter_by_set(a: &str, b: &str, sep: &str, keep_matches: bool) -> Result<String> {
    let b_set = list_set(b, sep)?;
    let mut seen = HashSet::new();
    Ok(list_items(a, sep)?
        .filter(|v| {
            // Membership ignores case, but only exact repeats are removed.
            (b_set.contains(&v.to_lowercase()) == keep_matches) && seen.insert(*v)
        })
        .collect::<Vec<_>>()
        .join(list_joiner(sep)))
}
fn match_identifier_in_list(val: &str, id_name: &str) -> Result<bool> {
    let (want_key, want_val) = match id_name.split_once(':') {
        Some((k, v)) => (k.trim(), Some(v.trim())),
        None => (id_name.trim(), None),
    };
    let want_re = match want_val {
        Some(v) if !v.is_empty() => Some(regex(v)?),
        _ => None,
    };
    for item in val.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if let Some((k, v)) = item.split_once(':')
            && k.trim().eq_ignore_ascii_case(want_key)
        {
            let val_ok = match &want_re {
                Some(re) => re.is_match(v.trim())?,
                None => !v.trim().is_empty(),
            };
            if val_ok {
                return Ok(true);
            }
        }
    }
    Ok(false)
}
fn eval_group_template(ctx: &Context<'_>, template: &str, value: &str) -> Result<String> {
    if template.is_empty() {
        return Ok(value.to_owned());
    }
    if let Some(prog) = template.trim_start().strip_prefix("program:") {
        return ctx.program(prog, value);
    }
    if template == "$" {
        return Ok(value.to_owned());
    }
    if template.contains('{') {
        let lookup = |k: &str| {
            if k == "$" || k.is_empty() {
                Ok(value.to_owned())
            } else {
                (ctx.field)(k)
            }
        };
        let sub = Context {
            metadata: ctx.metadata,
            stored: ctx.stored,
            field: &lookup,
        };
        return sub.render(template);
    }
    Ok(template.to_owned())
}
const MAX_SUBSTITUTION_LEN: usize = 1024 * 1024;

fn push_bounded(out: &mut String, text: &str) -> Result<()> {
    if out.len().saturating_add(text.len()) > MAX_SUBSTITUTION_LEN {
        return Err("Template substitution is too long".into());
    }
    out.push_str(text);
    Ok(())
}

fn push_char_bounded(out: &mut String, ch: char) -> Result<()> {
    if out.len().saturating_add(ch.len_utf8()) > MAX_SUBSTITUTION_LEN {
        return Err("Template substitution is too long".into());
    }
    out.push(ch);
    Ok(())
}

fn apply_re_group(
    ctx: &Context<'_>,
    val: &str,
    pattern: &str,
    templates: &[&str],
) -> Result<String> {
    let re = regex(pattern)?;
    let mut out = String::new();
    let mut end = 0;
    for capture in re.captures_iter(val) {
        let cap = capture?;
        let whole = cap.get(0).ok_or("Missing regex match")?;
        push_bounded(&mut out, &val[end..whole.start()])?;
        for idx in 1..cap.len() {
            if let Some(m) = cap.get(idx) {
                let gv = m.as_str();
                if let Some(tmpl) = templates.get(idx - 1)
                    && !tmpl.is_empty()
                {
                    push_bounded(&mut out, &eval_group_template(ctx, tmpl, gv)?)?;
                } else {
                    push_bounded(&mut out, gv)?;
                }
            }
        }
        end = whole.end();
    }
    push_bounded(&mut out, &val[end..])?;
    Ok(out)
}
fn language_display_name(code: &str) -> String {
    let canonical = crate::languages::canonical(code).unwrap_or(code);
    let name = match canonical {
        "afr" => "Afrikaans",
        "ara" => "Arabic",
        "bel" => "Belarusian",
        "ben" => "Bengali",
        "bod" => "Tibetan",
        "bos" => "Bosnian",
        "bul" => "Bulgarian",
        "cat" => "Catalan",
        "ces" => "Czech",
        "cym" => "Welsh",
        "dan" => "Danish",
        "deu" => "German",
        "ell" => "Greek",
        "eng" => "English",
        "epo" => "Esperanto",
        "est" => "Estonian",
        "eus" => "Basque",
        "fas" => "Persian",
        "fil" => "Filipino",
        "fin" => "Finnish",
        "fra" => "French",
        "gla" => "Scottish Gaelic",
        "gle" => "Irish",
        "glg" => "Galician",
        "guj" => "Gujarati",
        "heb" => "Hebrew",
        "hin" => "Hindi",
        "hrv" => "Croatian",
        "hun" => "Hungarian",
        "hye" => "Armenian",
        "ind" => "Indonesian",
        "isl" => "Icelandic",
        "ita" => "Italian",
        "jpn" => "Japanese",
        "kan" => "Kannada",
        "kat" => "Georgian",
        "khm" => "Khmer",
        "kor" => "Korean",
        "lat" => "Latin",
        "lav" => "Latvian",
        "lit" => "Lithuanian",
        "mal" => "Malayalam",
        "mar" => "Marathi",
        "mkd" => "Macedonian",
        "mri" => "Maori",
        "msa" => "Malay",
        "mya" => "Burmese",
        "nld" => "Dutch",
        "nob" => "Norwegian Bokmål",
        "nno" => "Norwegian Nynorsk",
        "nor" => "Norwegian",
        "pan" => "Punjabi",
        "pol" => "Polish",
        "por" => "Portuguese",
        "ron" => "Romanian",
        "rus" => "Russian",
        "slk" => "Slovak",
        "slv" => "Slovenian",
        "spa" => "Spanish",
        "sqi" => "Albanian",
        "srp" => "Serbian",
        "swa" => "Swahili",
        "swe" => "Swedish",
        "tam" => "Tamil",
        "tel" => "Telugu",
        "tgl" => "Tagalog",
        "tha" => "Thai",
        "tur" => "Turkish",
        "ukr" => "Ukrainian",
        "und" => "Undetermined",
        "urd" => "Urdu",
        "vie" => "Vietnamese",
        "zho" => "Chinese",
        other => other,
    };
    name.to_owned()
}
fn index(i: isize, len: usize) -> usize {
    if i < 0 {
        len.saturating_sub(i.unsigned_abs())
    } else {
        (i as usize).min(len)
    }
}
// Template slices use negative offsets and treat an end of zero as the full length.
fn slice_range(start: isize, end: isize, len: usize) -> std::ops::Range<usize> {
    let start = index(start, len);
    let end = if end == 0 { len } else { index(end, len) };
    start..end.max(start)
}

fn items<'a>(value: &'a str, sep: &str) -> Result<Vec<&'a str>> {
    if sep.is_empty() {
        return Err("Empty template list separator".into());
    }
    Ok(value.split(sep).collect())
}
fn choose<'a>(ordering: Ordering, less: &'a str, equal: &'a str, greater: &'a str) -> &'a str {
    match ordering {
        Ordering::Less => less,
        Ordering::Equal => equal,
        Ordering::Greater => greater,
    }
}
// Python replacement strings refer to captured groups with \1 or \g<name>.
// Build the replacement from each match so a literal dollar stays a dollar.
fn substitute(value: &str, pattern: &str, repl: &str) -> Result<String> {
    let re = regex(pattern)?;
    let mut result = String::new();
    let mut end = 0;
    for capture in re.captures_iter(value) {
        let cap = capture?;
        let whole = cap.get(0).ok_or("Missing regex match")?;
        push_bounded(&mut result, &value[end..whole.start()])?;
        let mut chars = repl.chars().peekable();
        while let Some(c) = chars.next() {
            if c != '\\' {
                push_char_bounded(&mut result, c)?;
                continue;
            }
            match chars.next().ok_or("Trailing backslash in replacement")? {
                c @ '0'..='9' => {
                    let mut n = c.to_string();
                    while chars.peek().is_some_and(|c| c.is_ascii_digit()) {
                        n.push(chars.next().unwrap())
                    }
                    let n: usize = n.parse()?;
                    if n >= cap.len() {
                        return Err("Unknown capture group".into());
                    }
                    if let Some(m) = cap.get(n) {
                        push_bounded(&mut result, m.as_str())?;
                    }
                }
                'g' if chars.next() == Some('<') => {
                    let mut name = String::new();
                    loop {
                        match chars.next() {
                            Some('>') => break,
                            Some(c) => name.push(c),
                            None => return Err("Unclosed capture name".into()),
                        }
                    }
                    let m = match name.parse() {
                        Ok(n) => cap.get(n),
                        Err(_) => cap.name(&name),
                    };
                    if let Some(m) = m {
                        push_bounded(&mut result, m.as_str())?;
                    }
                }
                '\\' => push_char_bounded(&mut result, '\\')?,
                'n' => push_char_bounded(&mut result, '\n')?,
                't' => push_char_bounded(&mut result, '\t')?,
                'r' => push_char_bounded(&mut result, '\r')?,
                c if !c.is_ascii_alphabetic() => {
                    push_char_bounded(&mut result, '\\')?;
                    push_char_bounded(&mut result, c)?;
                }
                c => return Err(format!("Invalid regex replacement escape: {c}").into()),
            }
        }
        end = whole.end();
    }
    push_bounded(&mut result, &value[end..])?;
    Ok(result)
}

fn list_items<'a>(value: &'a str, sep: &str) -> Result<impl Iterator<Item = &'a str>> {
    Ok(items(value, sep)?
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty()))
}

fn list_set(value: &str, sep: &str) -> Result<HashSet<String>> {
    Ok(list_items(value, sep)?.map(str::to_lowercase).collect())
}

fn unique_items<'a>(items: impl Iterator<Item = &'a str>, sep: &str) -> String {
    let mut positions = HashMap::new();
    let mut out = Vec::new();
    // Keep the first position and the last spelling of each item.
    for item in items {
        let pos = *positions.entry(item.to_lowercase()).or_insert(out.len());
        if pos == out.len() {
            out.push(item);
        } else {
            out[pos] = item;
        }
    }
    out.join(list_joiner(sep))
}

fn map_matching_items(
    src: &str,
    sep: &str,
    pattern: &str,
    mut transform: impl FnMut(&str) -> Result<String>,
) -> Result<String> {
    let re = regex(pattern)?;
    let joiner = list_joiner(sep);
    let mut out = Vec::new();
    let mut total = 0usize;
    for item in list_items(src, sep)? {
        if re.is_match(item)? {
            let transformed = transform(item)?;
            let sep_len = if out.is_empty() { 0 } else { joiner.len() };
            total = total
                .saturating_add(sep_len)
                .saturating_add(transformed.len());
            if total > 1024 * 1024 {
                return Err("Template substitution is too long".into());
            }
            out.push(transformed);
        }
    }
    Ok(out.join(joiner))
}

fn hierarchy_parts(item: &str) -> Vec<&str> {
    // Only a single period between non-whitespace characters starts a new level.
    let adjacent = |c: char| c != '.' && !c.is_whitespace();
    let mut parts = Vec::new();
    let mut start = 0;
    for (dot, _) in item.match_indices('.') {
        if item[..dot].ends_with(adjacent) && item[dot + 1..].starts_with(adjacent) {
            parts.push(&item[start..dot]);
            start = dot + 1;
        }
    }
    parts.push(&item[start..]);
    parts
}

fn subitems(val: &str, start: &str, end: &str) -> Result<String> {
    if val.is_empty() {
        return Ok(String::new());
    }
    let start = start.trim().parse()?;
    let end = end.trim().parse()?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in list_items(val, ",")? {
        let parts = hierarchy_parts(item);
        let joined = parts[slice_range(start, end, parts.len())].join(".");
        if !joined.is_empty() && seen.insert(joined.clone()) {
            out.push(joined);
        }
    }
    // Keep the input order for distinct spellings with equal collation keys.
    let col = collator();
    out.sort_by(|a, b| compare_with(col.as_deref(), a, b));
    Ok(out.join(", "))
}

fn in_list(val: &str, sep: &str, pairs: &[&str], default: &str) -> Result<String> {
    let values: Vec<_> = list_items(val, sep)?.collect();
    for [pattern, result] in pairs.as_chunks::<2>().0 {
        let re = regex(&format!("^(?:{pattern})$"))?;
        for item in &values {
            if re.is_match(item)? {
                return Ok((*result).to_owned());
            }
        }
    }
    Ok(default.to_owned())
}

fn search_library(ctx: &Context<'_>, query: &str, values: Option<(&str, &str)>) -> Result<String> {
    let _guard = crate::search::TemplateSearchGuard::enter()
        .ok_or("Template search recursion limit exceeded")?;
    let stored = ctx.stored.ok_or("This template requires a library")?;
    let library = stored.library(if values.is_some() {
        "book_values"
    } else {
        "book_count"
    })?;
    let search = library.search_checked(query)?;
    let books = library.books.iter().filter(|b| search.matches(b));
    let Some((column, sep)) = values else {
        return Ok(books.count().to_string());
    };
    let column = column.trim().to_lowercase();
    let mut result = BTreeSet::new();
    for b in books {
        match column.as_str() {
            "title" => {
                result.insert(b.title.clone());
            }
            "id" => {
                result.insert(b.id.to_string());
            }
            "authors" => result.extend(b.authors.iter().cloned()),
            "tags" => result.extend(b.tags.iter().cloned()),
            "series" => result.extend(b.series.iter().cloned()),
            "series_index" => {
                if b.series.as_deref().is_some_and(|s| !s.trim().is_empty()) {
                    result.extend(b.extra.get("series_index").into_iter().flatten().cloned());
                }
            }
            "formats" => result.extend(b.formats.iter().map(|f| f.name.clone())),
            "last_modified" => {
                result.insert(b.modified.clone());
            }
            "timestamp" => result.extend(b.extra.get("date").into_iter().flatten().cloned()),
            field => result.extend(b.extra.get(field).into_iter().flatten().cloned()),
        }
    }
    Ok(result.into_iter().collect::<Vec<_>>().join(sep))
}

fn current_book<'a>(
    ctx: &'a Context<'_>,
    name: &str,
) -> Option<(&'a crate::library::Library, &'a crate::library::Book)> {
    let library = ctx.stored?.library(name).ok()?;
    let id = ctx.metadata.get("id")?.as_i64()?;
    let book = library.books.iter().find(|b| b.id == id)?;
    Some((library, book))
}

fn annotation_count(ctx: &Context<'_>) -> i64 {
    if let Some(n) = ctx.metadata["annotation_count"].as_i64() {
        return n;
    }
    if let Some(items) = ctx.metadata["annotations"].as_array() {
        return items.len() as i64;
    }
    current_book(ctx, "annotation_count")
        .and_then(|(_, book)| book.extra.get("annotations"))
        .map_or(0, |items| items.len() as i64)
}

fn virtual_libraries(ctx: &Context<'_>) -> String {
    if let Some(value) = ctx.metadata.get("virtual_libraries") {
        return match value {
            serde_json::Value::Array(items) => items
                .iter()
                .filter_map(|x| x.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            serde_json::Value::String(s) => s.clone(),
            _ => String::new(),
        };
    }
    let Some(_guard) = crate::search::TemplateSearchGuard::enter() else {
        return String::new();
    };
    let Some((library, book)) = current_book(ctx, "virtual_libraries") else {
        return String::new();
    };
    let mut names = Vec::new();
    for (name, query) in &library.virtual_libraries {
        if !query.trim().is_empty()
            && !query.to_ascii_lowercase().contains("virtual_libraries")
            && let Ok(search) = library.search_checked(query)
            && search.matches(book)
        {
            names.push(name.as_str());
        }
    }
    names.join(", ")
}

fn human_readable(s: &str) -> String {
    if let Ok(mut n) = s.trim().parse::<f64>()
        && n.is_finite()
    {
        let units = ["B", "KB", "MB", "GB", "TB", "PB"];
        let mut idx = 0usize;
        while n.abs() >= 1024.0 && idx + 1 < units.len() {
            n /= 1024.0;
            idx += 1;
        }
        if idx == 0 {
            format!("{} B", n.round() as i64)
        } else {
            let formatted = format!("{n:.1}");
            let clean = formatted.strip_suffix(".0").unwrap_or(&formatted);
            format!("{clean} {}", units[idx])
        }
    } else {
        String::new()
    }
}

fn format_date(value: &str, fmt: &str) -> String {
    crate::composite::parse_calibre_datetime(value)
        .map(|(dt, off)| crate::composite::format_qt_datetime(dt, off, fmt))
        .unwrap_or_default()
}

fn days_between(d1: &str, d2: &str) -> String {
    match (
        crate::composite::parse_calibre_datetime(d1),
        crate::composite::parse_calibre_datetime(d2),
    ) {
        (Some((dt1, off1)), Some((dt2, off2))) => {
            let delta = match (off1, off2) {
                (Some(o1), Some(o2)) => {
                    let u1 = dt1 - chrono::TimeDelta::seconds(i64::from(o1.local_minus_utc()));
                    let u2 = dt2 - chrono::TimeDelta::seconds(i64::from(o2.local_minus_utc()));
                    u1 - u2
                }
                _ => dt1 - dt2,
            };
            let days = delta.num_seconds() as f64 / 86_400.0;
            format!("{days:.1}")
        }
        _ => String::new(),
    }
}

fn rating_to_stars(val: &str, half: Option<&str>) -> String {
    let use_half = half.is_some_and(|h| {
        !h.trim().is_empty()
            && !matches!(h.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no")
    });
    match val.trim().parse::<f64>() {
        Ok(n) if n.is_finite() && n > 0.0 => {
            let clamped = n.clamp(0.0, 5.0);
            if use_half {
                let halves = (clamped * 2.0).round() as usize;
                let full = halves / 2;
                let half = halves % 2 == 1;
                let mut stars = "★".repeat(full);
                if half {
                    stars.push('⯨');
                }
                stars
            } else {
                "★".repeat(clamped.floor() as usize)
            }
        }
        _ => String::new(),
    }
}

fn series_sort(ctx: &Context<'_>) -> String {
    let existing = (ctx.field)("series_sort").unwrap_or_default();
    if !existing.is_empty() {
        return existing;
    }
    let series = (ctx.field)("series").unwrap_or_default();
    if series.is_empty() {
        return String::new();
    }
    crate::title_sort(&series)
}

fn has_cover(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Bool(b) => *b,
        serde_json::Value::Number(n) => n.as_i64().is_some_and(|v| v != 0),
        serde_json::Value::String(s) => {
            matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "yes" | "1")
        }
        _ => false,
    }
}

fn book_size(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        serde_json::Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
    .filter(|&v| v > 0)
    .map(|v| v.to_string())
    .unwrap_or_default()
}

fn modulo(a: &str, b: &str) -> Result<String> {
    let divisor = number(b)?;
    if divisor == 0.0 {
        return Err("Modulo by zero in template".into());
    }
    // Python's remainder follows the sign of the divisor.
    let r = number(a)? % divisor;
    Ok(fmt_num(if r != 0.0 && (r < 0.0) != (divisor < 0.0) {
        r + divisor
    } else {
        r
    }))
}

pub(super) fn apply(ctx: &Context<'_>, name: &str, args: &[String]) -> Result<String> {
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let value = match (name, args.as_slice()) {
        ("field_exists", [key]) => {
            let k = super::normalize_field_key(key);
            truth(
                !k.is_empty()
                    && (ctx.metadata.get(&k).is_some()
                        || ctx.metadata["user_metadata"].get(&k).is_some()),
            )
        }
        ("book_count", [query, _]) => search_library(ctx, query, None)?,
        ("book_values", [column, query, sep, _]) => {
            search_library(ctx, query, Some((column, sep)))?
        }
        ("field", [k]) => (ctx.field)(k)?,
        ("raw_field", [k]) => ctx.raw(k, None),
        ("raw_field", [k, alt]) => ctx.raw(k, Some(alt)),
        ("raw_list", [key, sep]) => ctx
            .value(key)
            .as_array()
            .map(|v| {
                v.iter()
                    .filter_map(|x| x.as_str())
                    .collect::<Vec<_>>()
                    .join(sep)
            })
            .unwrap_or_else(|| format!("{key} is not a list")),
        ("uppercase", [s]) => s.to_uppercase(),
        ("lowercase", [s]) => s.to_lowercase(),
        ("capitalize", [s]) => {
            let mut chars = s.chars();
            chars
                .next()
                .map(|c| c.to_uppercase().to_string() + &chars.as_str().to_lowercase())
                .unwrap_or_default()
        }
        ("titlecase", [s]) => crate::bulk::format_title_case(s, crate::bulk::TitleCase::Title),
        ("strlen", [s]) => s.chars().count().to_string(),
        ("strcat", xs) => {
            if xs.iter().copied().map(str::len).sum::<usize>() > 1024 * 1024 {
                return Err("Template result is too long".into());
            }
            xs.concat()
        }
        ("first_non_empty", xs) => xs
            .iter()
            .copied()
            .find(|s| !s.is_empty())
            .unwrap_or("")
            .into(),
        ("ifempty", [s, alt]) => if s.is_empty() { alt } else { s }.to_string(),
        ("test", [s, yes, no]) => if s.is_empty() { no } else { yes }.to_string(),
        ("not", [s]) => truth(s.is_empty()),
        ("and", xs) => truth(xs.iter().all(|x| !x.is_empty())),
        ("or", xs) => truth(xs.iter().any(|x| !x.is_empty())),
        ("contains", [s, pat, yes, no]) => {
            if regex(pat)?.is_match(s)? { yes } else { no }.to_string()
        }
        ("lookup", [s, a, b]) => (ctx.field)(if s.is_empty() { b.trim() } else { a.trim() })?,
        ("switch" | "lookup", [s, pairs @ .., default]) if pairs.len().is_multiple_of(2) => {
            let mut selected = *default;
            for p in pairs.as_chunks::<2>().0 {
                if regex(p[0])?.is_match(s)? {
                    selected = p[1];
                    break;
                }
            }
            if name == "lookup" {
                (ctx.field)(selected.trim())?
            } else {
                selected.into()
            }
        }
        ("strcmp", [a, b, l, e, g]) => choose(compare(a, b), l, e, g).into(),
        ("cmp", [a, b, l, e, g]) => choose(
            number(a)?
                .partial_cmp(&number(b)?)
                .ok_or("Cannot compare NaN")?,
            l,
            e,
            g,
        )
        .into(),
        ("re", [value, pattern, repl]) => substitute(value, pattern, repl)?,
        ("transliterate", [s]) => deunicode::deunicode(s),
        ("swap_around_comma", [s]) => s
            .split_once(',')
            .map(|(a, b)| format!("{} {}", b.trim(), a.trim()))
            .unwrap_or_else(|| s.to_string()),
        ("swap_around_articles", [s, sep]) => list_items(s, sep)?
            .map(|v| {
                let sorted = crate::title_sort(v);
                if sorted != v
                    && let Some((head, tail)) = sorted.rsplit_once(", ")
                {
                    format!("{head}; {tail}")
                } else {
                    sorted
                }
            })
            .collect::<Vec<_>>()
            .join(sep),
        ("human_readable", [s]) => human_readable(s),
        ("list_union" | "merge_lists", [a, b, sep]) => {
            // calibre seeds positions from the second list and prefers spelling from the first.
            unique_items(list_items(b, sep)?.chain(list_items(a, sep)?), sep)
        }
        ("list_remove_duplicates", [list, sep]) => unique_items(list_items(list, sep)?, sep),
        ("list_intersection", [a, b, sep]) => list_filter_by_set(a, b, sep, true)?,
        ("list_difference", [a, b, sep]) => list_filter_by_set(a, b, sep, false)?,
        ("list_sort", [s, dir, sep]) => {
            let joiner = list_joiner(sep);
            let desc = number(dir).unwrap_or(0.0) != 0.0;
            let mut vals: Vec<&str> = list_items(s, sep)?.collect();
            let col = collator();
            vals.sort_by(|x, y| {
                let ord = compare_with(col.as_deref(), x, y);
                if desc { ord.reverse() } else { ord }
            });
            vals.join(joiner)
        }
        ("substr", [s, start, end]) => {
            let chars: Vec<_> = s.chars().collect();
            let range = slice_range(start.trim().parse()?, end.trim().parse()?, chars.len());
            chars[range].iter().collect()
        }
        ("shorten", [s, l, m, r]) => {
            let l = l.trim().parse::<isize>()?.max(0) as usize;
            let r = r.trim().parse::<isize>()?.max(0) as usize;
            let c: Vec<_> = s.chars().collect();
            if c.len() > l.saturating_add(m.chars().count()).saturating_add(r) {
                c[..l].iter().collect::<String>() + m + &c[c.len() - r..].iter().collect::<String>()
            } else {
                s.to_string()
            }
        }
        ("select", [s, key]) => s
            .split(',')
            .filter_map(|v| v.trim().split_once(':'))
            .find(|(k, _)| k == key)
            .map_or("", |(_, v)| v)
            .into(),
        ("count" | "list_count", [s, sep]) => items(s, sep)?
            .into_iter()
            .filter(|v| !v.is_empty())
            .count()
            .to_string(),
        ("list_item", [s, i, sep]) => {
            let a = items(s, sep)?;
            let i: isize = i.trim().parse()?;
            let index = if i < 0 {
                a.len().checked_sub(i.unsigned_abs())
            } else {
                Some(i as usize)
            };
            index.and_then(|i| a.get(i)).map_or("", |s| s.trim()).into()
        }
        ("sublist", [s, start, end, sep]) => {
            let a = items(s, sep)?;
            let range = slice_range(start.trim().parse()?, end.trim().parse()?, a.len());
            a[range]
                .iter()
                .map(|v| v.trim())
                .collect::<Vec<_>>()
                .join(list_joiner(sep))
        }
        ("finish_formatting", [s, fmt, prefix, suffix]) => {
            if s.is_empty() {
                String::new()
            } else {
                format!("{prefix}{}{suffix}", crate::export::display(fmt, s)?)
            }
        }
        ("format_number", [s, fmt]) => format_number_template(s, fmt),
        ("character", [s]) => match *s {
            "newline" => "\n",
            "return" => "\r",
            "tab" => "\t",
            "backslash" => "\\",
            _ => return Err("Unknown template character name".into()),
        }
        .into(),
        ("to_hex", [s]) => s.bytes().map(|b| format!("{b:02x}")).collect(),
        // Dates
        ("format_date", [val, fmt]) => format_date(val, fmt),
        ("format_date", [val]) => format_date(val, "dd MMM yyyy"),
        ("format_date_field", [field_name, fmt]) => {
            format_date(&ctx.raw(field_name, Some("")), fmt)
        }
        ("days_between", [d1, d2]) => days_between(d1, d2),
        ("today", []) => chrono::Local::now().format("%Y-%m-%d").to_string(),
        // Book / metadata helpers
        ("series_sort", []) => series_sort(ctx),
        ("series_sort", [s]) if s.trim().is_empty() => String::new(),
        ("series_sort", [s]) => crate::title_sort(s),
        ("has_cover", []) => if has_cover(ctx.value("has_cover")) {
            "Yes"
        } else {
            ""
        }
        .into(),
        ("booksize", []) => book_size(ctx.value("size")),
        ("rating_to_stars", [val]) | ("rating_to_stars", [val, _]) => {
            rating_to_stars(val, args.get(1).copied())
        }
        ("language_codes", [s]) => s
            .split(',')
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .filter_map(crate::languages::canonical)
            .collect::<Vec<_>>()
            .join(", "),
        ("language_strings", [s]) | ("language_strings", [s, _]) => s
            .split(',')
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(language_display_name)
            .collect::<Vec<_>>()
            .join(", "),
        ("identifier_in_list", [val, id_name, found_val, not_found_val]) => {
            if match_identifier_in_list(val, id_name)? {
                found_val
            } else {
                not_found_val
            }
            .to_string()
        }
        ("identifier_in_list", [val, id_name]) => truth(match_identifier_in_list(val, id_name)?),
        ("annotation_count", []) => annotation_count(ctx).to_string(),
        ("virtual_libraries", []) => virtual_libraries(ctx),
        // Lists
        ("in_list", [val, sep, pairs @ .., default])
            if pairs.len() >= 2 && pairs.len().is_multiple_of(2) =>
        {
            in_list(val, sep, pairs, default)?
        }
        ("list_re", [src, sep, pattern, replacement]) => {
            map_matching_items(src, sep, pattern, |item| {
                if replacement.is_empty() {
                    Ok(item.to_owned())
                } else {
                    substitute(item, pattern, replacement)
                }
            })?
        }
        ("list_re_group", [src, sep, include, search, rest @ ..]) => {
            map_matching_items(src, sep, include, |item| {
                apply_re_group(ctx, item, search, rest)
            })?
        }
        ("list_equals", [a, sep_a, b, sep_b, yes, no]) => {
            if list_set(a, sep_a)? == list_set(b, sep_b)? {
                yes
            } else {
                no
            }
            .to_string()
        }
        ("list_split", [list, sep, _]) => {
            if list.trim().is_empty() {
                "0".to_owned()
            } else {
                items(list, sep)?.len().to_string()
            }
        }
        ("subitems", [val, start, end]) => subitems(val, start, end)?,
        ("re_group", [val, pattern, rest @ ..]) => apply_re_group(ctx, val, pattern, rest)?,
        // Math
        ("add", []) => "0".into(),
        ("multiply", []) => "1".into(),
        ("add", xs) => float_text(
            xs.iter()
                .try_fold(0.0, |sum, x| number(x).map(|v| sum + v))?,
        ),
        ("subtract", [a, b]) => float_text(number(a)? - number(b)?),
        ("multiply", xs) => float_text(xs.iter().map(|x| number(x)).product::<Result<f64>>()?),
        ("divide", [a, b]) => {
            let divisor = number(b)?;
            if divisor == 0.0 {
                return Err("Division by zero in template".into());
            }
            float_text(number(a)? / divisor)
        }
        ("floor", [x]) => fmt_num(number(x)?.floor()),
        ("ceiling", [x]) => fmt_num(number(x)?.ceil()),
        ("round", [x]) => fmt_num(number(x)?.round()),
        ("round", [x, digits]) => {
            let n = number(x)?;
            if !n.is_finite() {
                return Ok(fmt_num(n));
            }
            let d: i32 = digits.trim().parse()?;
            let factor = 10_f64.powi(d);
            let rounded = (n * factor).round() / factor;
            fmt_num(if rounded.is_finite() {
                rounded
            } else if d > 0 {
                n
            } else {
                0.0
            })
        }
        ("mod", [a, b]) => modulo(a, b)?,
        _ => return Err(format!("Unsupported template function or argument count: {name}").into()),
    };
    Ok(value)
}

pub(crate) fn format_number_template(s: &str, fmt: &str) -> String {
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed.parse::<f64>().is_err() {
        return String::new();
    }
    if let Some(open) = fmt.find('{')
        && let Some(rel_close) = fmt[open + 1..].find('}')
    {
        let close = open + 1 + rel_close;
        let inside = &fmt[open + 1..close];
        let spec = inside.split_once(':').map_or("", |(_, sp)| sp);
        match crate::export::display(spec, trimmed) {
            Ok(formatted) => format!("{}{formatted}{}", &fmt[..open], &fmt[close + 1..]),
            Err(_) => String::new(),
        }
    } else {
        crate::export::display(fmt, trimmed).unwrap_or_default()
    }
}
