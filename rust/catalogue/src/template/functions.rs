use super::{Context, Result, compare, number, regex, truth};
use std::cmp::Ordering;

pub(super) fn has_empty_argument(name: &str) -> bool {
    matches!(name, "first_non_empty" | "strcat" | "and" | "or")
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
