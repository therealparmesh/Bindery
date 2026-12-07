use super::{Context, Result, compare, number, regex, truth};
use std::cmp::Ordering;

pub(super) fn has_empty_argument(name: &str) -> bool {
    matches!(
        name,
        "first_non_empty" | "strcat" | "and" | "or" | "add" | "multiply" | "min" | "max"
    )
}
fn fmt_num(v: f64) -> String {
    if v == 0.0 { 0.0 } else { v }.to_string()
}
fn list_joiner(sep: &str) -> &str {
    if sep == "," { ", " } else { sep }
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
        out.push_str(&val[end..whole.start()]);
        for idx in 1..cap.len() {
            if let Some(m) = cap.get(idx) {
                let gv = m.as_str();
                if let Some(tmpl) = templates.get(idx - 1)
                    && !tmpl.is_empty()
                {
                    out.push_str(&eval_group_template(ctx, tmpl, gv)?);
                } else {
                    out.push_str(gv);
                }
            }
        }
        end = whole.end();
        if out.len() > 1024 * 1024 {
            return Err("Template substitution is too long".into());
        }
    }
    out.push_str(&val[end..]);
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
        result.push_str(&value[end..whole.start()]);
        let mut chars = repl.chars().peekable();
        while let Some(c) = chars.next() {
            if c != '\\' {
                result.push(c);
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
                        result.push_str(m.as_str())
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
                        result.push_str(m.as_str())
                    }
                }
                '\\' => result.push('\\'),
                'n' => result.push('\n'),
                't' => result.push('\t'),
                'r' => result.push('\r'),
                c if !c.is_ascii_alphabetic() => {
                    result.push('\\');
                    result.push(c)
                }
                c => return Err(format!("Invalid regex replacement escape: {c}").into()),
            }
        }
        end = whole.end();
        if result.len() > 1024 * 1024 {
            return Err("Template substitution is too long".into());
        }
    }
    result.push_str(&value[end..]);
    Ok(result)
}
pub(super) fn apply(ctx: &Context<'_>, name: &str, args: &[String]) -> Result<String> {
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let value = match (name, args.as_slice()) {
        ("field_exists", [key]) => {
            let k = key.to_lowercase();
            truth(ctx.metadata.get(&k).is_some() || ctx.metadata["user_metadata"].get(&k).is_some())
        }
        ("book_count", [query, _]) => {
            let _guard = crate::search::TemplateSearchGuard::enter()
                .ok_or("Template search recursion limit exceeded")?;
            let stored = ctx.stored.ok_or("This template requires a library")?;
            let library = stored.library("book_count")?;
            let search = library.search_checked(query)?;
            library
                .books
                .iter()
                .filter(|b| search.matches(b))
                .count()
                .to_string()
        }
        ("book_values", [column, query, sep, _]) => {
            let _guard = crate::search::TemplateSearchGuard::enter()
                .ok_or("Template search recursion limit exceeded")?;
            let stored = ctx.stored.ok_or("This template requires a library")?;
            let library = stored.library("book_values")?;
            let search = library.search_checked(query)?;
            let mut result = std::collections::BTreeSet::new();
            for b in library.books.iter().filter(|b| search.matches(b)) {
                match *column {
                    "title" => {
                        result.insert(b.title.clone());
                    }
                    "id" => {
                        result.insert(b.id.to_string());
                    }
                    "authors" => result.extend(b.authors.iter().cloned()),
                    "tags" => result.extend(b.tags.iter().cloned()),
                    "series" => result.extend(b.series.iter().cloned()),
                    "formats" => result.extend(b.formats.iter().map(|f| f.name.clone())),
                    field => result.extend(b.extra.get(field).into_iter().flatten().cloned()),
                }
            }
            result.into_iter().collect::<Vec<_>>().join(sep)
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
        ("strcat", xs) => xs.concat(),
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
        ("switch" | "lookup", [s, rest @ ..]) if rest.len() % 2 == 1 => {
            let (mut selected, pairs) = (*rest.last().unwrap(), &rest[..rest.len() - 1]);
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
        ("swap_around_articles", [s, sep]) => items(s, sep)?
            .into_iter()
            .map(str::trim)
            .filter(|v| !v.is_empty())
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
        ("human_readable", [s]) => {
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
        ("list_union", [a, b, sep]) => {
            let joiner = if *sep == "," { ", " } else { sep };
            let mut out: Vec<String> = Vec::new();
            let mut seen: Vec<String> = Vec::new();
            for item in items(a, sep)?
                .into_iter()
                .chain(items(b, sep)?)
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                let key = item.to_lowercase();
                if let Some(pos) = seen.iter().position(|k| k == &key) {
                    out[pos] = item.to_owned();
                } else {
                    seen.push(key);
                    out.push(item.to_owned());
                }
            }
            out.join(joiner)
        }
        ("list_intersection", [a, b, sep]) => {
            let joiner = if *sep == "," { ", " } else { sep };
            let b_set: std::collections::HashSet<String> = items(b, sep)?
                .into_iter()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_lowercase)
                .collect();
            let mut seen = std::collections::HashSet::new();
            items(a, sep)?
                .into_iter()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .filter(|v| {
                    let low = v.to_lowercase();
                    b_set.contains(&low) && seen.insert(low)
                })
                .collect::<Vec<_>>()
                .join(joiner)
        }
        ("list_difference", [a, b, sep]) => {
            let joiner = if *sep == "," { ", " } else { sep };
            let b_set: std::collections::HashSet<String> = items(b, sep)?
                .into_iter()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_lowercase)
                .collect();
            let mut seen = std::collections::HashSet::new();
            items(a, sep)?
                .into_iter()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .filter(|v| {
                    let low = v.to_lowercase();
                    !b_set.contains(&low) && seen.insert(low)
                })
                .collect::<Vec<_>>()
                .join(joiner)
        }
        ("list_sort", [s, dir, sep]) => {
            let joiner = if *sep == "," { ", " } else { sep };
            let desc = number(dir).unwrap_or(0.0) != 0.0;
            let mut vals: Vec<&str> = items(s, sep)?
                .into_iter()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .collect();
            vals.sort_by(|x, y| {
                let ord = compare(x, y);
                if desc { ord.reverse() } else { ord }
            });
            vals.join(joiner)
        }
        ("substr", [s, start, end]) => {
            let chars: Vec<_> = s.chars().collect();
            let n = chars.len();
            let start = index(start.trim().parse()?, n);
            let end: isize = end.trim().parse()?;
            chars[start..(if end == 0 { n } else { index(end, n) }).max(start)]
                .iter()
                .collect()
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
            let n = a.len();
            let start = index(start.trim().parse()?, n);
            let end: isize = end.trim().parse()?;
            a[start..(if end == 0 { n } else { index(end, n) }).max(start)]
                .iter()
                .map(|v| v.trim())
                .collect::<Vec<_>>()
                .join(if *sep == "," { ", " } else { sep })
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
        ("format_date", [val, fmt]) => crate::composite::parse_calibre_datetime(val)
            .map(|(dt, off)| crate::composite::format_qt_datetime(dt, off, fmt))
            .unwrap_or_default(),
        ("format_date", [val]) => crate::composite::parse_calibre_datetime(val)
            .map(|(dt, off)| crate::composite::format_qt_datetime(dt, off, "dd MMM yyyy"))
            .unwrap_or_default(),
        ("format_date_field", [field_name, fmt]) => {
            let key = field_name.trim().to_lowercase();
            let key = if key == "date" {
                "timestamp"
            } else {
                key.as_str()
            };
            let raw = ctx.raw(key, Some(""));
            crate::composite::parse_calibre_datetime(&raw)
                .map(|(dt, off)| crate::composite::format_qt_datetime(dt, off, fmt))
                .unwrap_or_default()
        }
        ("days_between", [d1, d2]) => {
            match (
                crate::composite::parse_calibre_datetime(d1),
                crate::composite::parse_calibre_datetime(d2),
            ) {
                (Some((dt1, off1)), Some((dt2, off2))) => {
                    let delta = match (off1, off2) {
                        (Some(o1), Some(o2)) => {
                            let u1 =
                                dt1 - chrono::TimeDelta::seconds(i64::from(o1.local_minus_utc()));
                            let u2 =
                                dt2 - chrono::TimeDelta::seconds(i64::from(o2.local_minus_utc()));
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
        ("today", []) => chrono::Local::now().format("%Y-%m-%d").to_string(),
        // Book / metadata helpers
        ("series_sort", []) => {
            let existing = (ctx.field)("series_sort").unwrap_or_default();
            if !existing.is_empty() {
                existing
            } else {
                let series = (ctx.field)("series").unwrap_or_default();
                if series.is_empty() {
                    String::new()
                } else {
                    crate::title_sort(&series)
                }
            }
        }
        ("series_sort", [s]) => {
            if s.trim().is_empty() {
                String::new()
            } else {
                crate::title_sort(s)
            }
        }
        ("has_cover", []) => {
            let yes = match ctx.value("has_cover") {
                serde_json::Value::Bool(b) => *b,
                serde_json::Value::Number(n) => n.as_i64().is_some_and(|v| v != 0),
                serde_json::Value::String(s) => {
                    matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "yes" | "1")
                }
                _ => false,
            };
            if yes { "Yes" } else { "" }.into()
        }
        ("booksize", []) => match ctx.value("size") {
            serde_json::Value::Number(n) => {
                let v = n
                    .as_i64()
                    .or_else(|| n.as_f64().map(|f| f as i64))
                    .unwrap_or(0);
                if v > 0 { v.to_string() } else { String::new() }
            }
            serde_json::Value::String(s) => s
                .trim()
                .parse::<i64>()
                .ok()
                .filter(|&v| v > 0)
                .map(|v| v.to_string())
                .unwrap_or_default(),
            _ => String::new(),
        },
        ("rating_to_stars", [val]) | ("rating_to_stars", [val, _]) => {
            let use_half = args.get(1).is_some_and(|h| {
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
            let (want_key, want_val) = match id_name.split_once(':') {
                Some((k, v)) => (k.trim(), Some(v.trim())),
                None => (id_name.trim(), None),
            };
            let want_re = match want_val {
                Some(v) if !v.is_empty() => Some(regex(v)?),
                _ => None,
            };
            let mut matched = false;
            for item in val.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                if let Some((k, v)) = item.split_once(':')
                    && k.trim().eq_ignore_ascii_case(want_key)
                {
                    let val_ok = match &want_re {
                        Some(re) => re.is_match(v.trim())?,
                        None => !v.trim().is_empty(),
                    };
                    if val_ok {
                        matched = true;
                        break;
                    }
                }
            }
            if matched { found_val } else { not_found_val }.to_string()
        }
        ("identifier_in_list", [val, id_name]) => {
            let (want_key, want_val) = match id_name.split_once(':') {
                Some((k, v)) => (k.trim(), Some(v.trim())),
                None => (id_name.trim(), None),
            };
            let want_re = match want_val {
                Some(v) if !v.is_empty() => Some(regex(v)?),
                _ => None,
            };
            let mut matched = false;
            for item in val.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                if let Some((k, v)) = item.split_once(':')
                    && k.trim().eq_ignore_ascii_case(want_key)
                {
                    let val_ok = match &want_re {
                        Some(re) => re.is_match(v.trim())?,
                        None => !v.trim().is_empty(),
                    };
                    if val_ok {
                        matched = true;
                        break;
                    }
                }
            }
            truth(matched)
        }
        ("annotation_count", []) => {
            if let Some(n) = ctx
                .metadata
                .get("annotation_count")
                .and_then(|v| v.as_i64())
            {
                n.to_string()
            } else if let Some(arr) = ctx.metadata.get("annotations").and_then(|v| v.as_array()) {
                arr.len().to_string()
            } else if let Some(stored) = ctx.stored
                && let Ok(library) = stored.library("annotation_count")
                && let Some(book_id) = ctx.metadata.get("id").and_then(|v| v.as_i64())
                && let Some(book) = library.books.iter().find(|b| b.id == book_id)
            {
                book.extra
                    .get("annotations")
                    .map_or(0usize, Vec::len)
                    .to_string()
            } else {
                "0".to_owned()
            }
        }
        ("virtual_libraries", []) => {
            if let Some(v) = ctx.metadata.get("virtual_libraries") {
                match v {
                    serde_json::Value::Array(items) => items
                        .iter()
                        .filter_map(|x| x.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                    serde_json::Value::String(s) => s.clone(),
                    _ => String::new(),
                }
            } else if let Some(_guard) = crate::search::TemplateSearchGuard::enter()
                && let Some(stored) = ctx.stored
                && let Ok(library) = stored.library("virtual_libraries")
                && let Some(book_id) = ctx.metadata.get("id").and_then(|v| v.as_i64())
                && let Some(book) = library.books.iter().find(|b| b.id == book_id)
            {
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
            } else {
                String::new()
            }
        }
        // Lists
        ("in_list", [val, sep, rest @ ..]) if rest.len() >= 3 && rest.len() % 2 == 1 => {
            let (default_val, pairs) = (*rest.last().unwrap(), &rest[..rest.len() - 1]);
            let list_items: Vec<&str> = items(val, sep)?
                .into_iter()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .collect();
            let mut result = default_val;
            'outer: for pair in pairs.as_chunks::<2>().0 {
                let anchored = format!("^(?:{})$", pair[0]);
                let re = regex(&anchored)?;
                for item in &list_items {
                    if re.is_match(item)? {
                        result = pair[1];
                        break 'outer;
                    }
                }
            }
            result.to_string()
        }
        ("list_re", [src, sep, include_re, opt_replace]) => {
            let inc = regex(include_re)?;
            let mut out = Vec::new();
            for item in items(src, sep)?
                .into_iter()
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                if inc.is_match(item)? {
                    if opt_replace.is_empty() {
                        out.push(item.to_owned());
                    } else {
                        out.push(substitute(item, include_re, opt_replace)?);
                    }
                }
            }
            out.join(list_joiner(sep))
        }
        ("list_re_group", [src, sep, include_re, search_re, rest @ ..]) => {
            let inc = regex(include_re)?;
            let mut out = Vec::new();
            for item in items(src, sep)?
                .into_iter()
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                if inc.is_match(item)? {
                    out.push(apply_re_group(ctx, item, search_re, rest)?);
                }
            }
            out.join(list_joiner(sep))
        }
        ("list_equals", [list1, sep1, list2, sep2, yes_val, no_val]) => {
            let s1: std::collections::HashSet<String> = items(list1, sep1)?
                .into_iter()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_lowercase)
                .collect();
            let s2: std::collections::HashSet<String> = items(list2, sep2)?
                .into_iter()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_lowercase)
                .collect();
            if s1 == s2 { yes_val } else { no_val }.to_string()
        }
        ("list_remove_duplicates", [list, sep]) => {
            let mut seen = std::collections::HashSet::new();
            let mut out = Vec::new();
            for item in items(list, sep)?
                .into_iter()
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                if seen.insert(item.to_lowercase()) {
                    out.push(item);
                }
            }
            out.join(list_joiner(sep))
        }
        ("list_split", [list, sep, _]) => {
            if list.trim().is_empty() {
                "0".to_owned()
            } else {
                items(list, sep)?.len().to_string()
            }
        }
        ("subitems", [val, start, end]) => {
            let start_i: isize = start.trim().parse()?;
            let end_i: isize = end.trim().parse()?;
            let mut seen = std::collections::HashSet::new();
            let mut out = Vec::new();
            for item in val.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                let parts: Vec<&str> = item.split('.').collect();
                let n = parts.len();
                let s = index(start_i, n);
                let e = if end_i == 0 { n } else { index(end_i, n) }.max(s);
                let joined = parts[s..e].join(".");
                if !joined.is_empty() && seen.insert(joined.to_lowercase()) {
                    out.push(joined);
                }
            }
            out.join(", ")
        }
        ("re_group", [val, pattern, rest @ ..]) => apply_re_group(ctx, val, pattern, rest)?,
        // Math
        ("add", xs) if xs.len() >= 2 => {
            let mut sum = 0.0;
            for x in xs {
                sum += number(x)?;
            }
            fmt_num(sum)
        }
        ("subtract", [a, b]) => fmt_num(number(a)? - number(b)?),
        ("multiply", xs) if xs.len() >= 2 => {
            let mut prod = 1.0;
            for x in xs {
                prod *= number(x)?;
            }
            fmt_num(prod)
        }
        ("divide", [a, b]) => {
            let divisor = number(b)?;
            if divisor == 0.0 {
                return Err("Division by zero in template".into());
            }
            fmt_num(number(a)? / divisor)
        }
        ("floor", [x]) => fmt_num(number(x)?.floor()),
        ("ceiling", [x]) => fmt_num(number(x)?.ceil()),
        ("round", [x]) => fmt_num(number(x)?.round()),
        ("round", [x, digits]) => {
            let n = number(x)?;
            let d: i32 = digits.trim().parse()?;
            let factor = 10_f64.powi(d);
            fmt_num((n * factor).round() / factor)
        }
        ("mod", [a, b]) => {
            let divisor = number(b)?;
            if divisor == 0.0 {
                return Err("Modulo by zero in template".into());
            }
            let r = number(a)? % divisor;
            let py_mod = if r != 0.0 && (r < 0.0) != (divisor < 0.0) {
                r + divisor
            } else {
                r
            };
            fmt_num(py_mod)
        }
        ("min", xs) if !xs.is_empty() => {
            let mut best = number(xs[0])?;
            for x in &xs[1..] {
                let v = number(x)?;
                if v < best {
                    best = v;
                }
            }
            fmt_num(best)
        }
        ("max", xs) if !xs.is_empty() => {
            let mut best = number(xs[0])?;
            for x in &xs[1..] {
                let v = number(x)?;
                if v > best {
                    best = v;
                }
            }
            fmt_num(best)
        }
        _ => return Err(format!("Unsupported template function or argument count: {name}").into()),
    };
    Ok(value)
}

fn format_number_template(s: &str, fmt: &str) -> String {
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed.parse::<f64>().is_err() {
        return String::new();
    }
    if let (Some(open), Some(close)) = (fmt.find('{'), fmt.find('}'))
        && close > open
    {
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
